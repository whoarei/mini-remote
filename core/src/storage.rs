#[cfg(target_os = "android")]
pub mod android;
pub mod binding;
pub mod crypto;
pub mod history;
mod manage;
#[cfg(test)]
mod tests;
// One user database. Access grants and credential files are never imported.
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

// Android's std::fs::File::lock returns Unsupported. The kernel releases
// flock on close, including when an early return drops the guard.
pub(crate) fn lock_exclusive(file: &fs::File) -> std::io::Result<()> {
    #[cfg(not(target_os = "android"))]
    return file.lock();
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
#[cfg(all(unix, not(target_os = "android")))]
fn xdg(var: &str, fallback: &str) -> Result<PathBuf> {
    Ok(std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(fallback)))
        .filter(|p| p.is_absolute())
        .context("无用户目录")?
        .join("mini-remote"))
}
pub(crate) fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir());
    Ok(())
}
pub(crate) fn atomic(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("目录不存在")?)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    Ok(())
}

struct Paths {
    root: PathBuf,
    config: PathBuf,
    cache: PathBuf,
}
impl Paths {
    fn local() -> Result<Self> {
        let config = crate::desktop::config_dir()?;
        #[cfg(windows)]
        let (root, cache) = (config.clone(), config.join("cache"));
        #[cfg(target_os = "android")]
        let (root, cache) = (config.join("data-root"), config.join("cache"));
        #[cfg(all(unix, not(target_os = "android")))]
        let (root, cache) = (
            xdg("XDG_DATA_HOME", ".local/share")?,
            xdg("XDG_CACHE_HOME", ".cache")?,
        );
        Ok(Self {
            root,
            config,
            cache,
        })
    }
    fn db(&self) -> PathBuf {
        self.root.join("data/mini-remote.db")
    }
    fn open(&self) -> Result<Connection> {
        let path = self.db();
        private_dir(path.parent().unwrap())?;
        let mut db = Connection::open(&path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 3, "数据库版本较新，请升级应用");
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;",
        )?;
        if version < 3 {
            if version == 0 {
                db.execute_batch("PRAGMA journal_mode=WAL;")?;
            } else {
                manage::backup(self, &db)?;
            }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?;
            ensure!(current <= 3);
            if current == 0 {
                tx.execute_batch(include_str!("storage/schema.sql"))?;
            }
            if current < 2 {
                tx.execute_batch(include_str!("storage/history.sql"))?;
            }
            if current < 3 {
                tx.execute_batch("CREATE TABLE peer_profiles(
                    peer TEXT PRIMARY KEY, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
                    alias TEXT NOT NULL DEFAULT '', favorite INTEGER NOT NULL DEFAULT 0, group_name TEXT NOT NULL DEFAULT '');
                    PRAGMA user_version=3;")?;
            }
            ensure!(tx.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok");
            tx.commit()?;
        }
        Ok(db)
    }
    fn legacy(&self, key: &str) -> Option<PathBuf> {
        match key {
            "update-check.json" => Some(self.cache.join(key)),
            _ if FILES.contains(&key) => Some(self.config.join(key)),
            _ => None,
        }
    }
    fn snapshot(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let dir = self.root.join("backups/migration");
        private_dir(&dir)?;
        let file = dir.join(key);
        if !file.try_exists()? {
            atomic(&file, bytes, false)?;
        }
        Ok(())
    }
    fn migrate(&self, db: &mut Connection) -> Result<()> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for &key in FILES {
            let p = self.legacy(key).unwrap();
            if !p.try_exists()? {
                continue;
            }
            let read = || -> Result<(Vec<u8>, Value)> {
                let meta = p.symlink_metadata()?;
                ensure!(meta.is_file() && meta.len() < 1024 * 1024);
                let bytes = fs::read(&p)?;
                self.snapshot(key, &bytes)?;
                let v = decode(key, &bytes)?;
                Ok((bytes, v))
            };
            match read() {
                Ok((bytes, value)) => merge(&tx, key, &value, &bytes)?,
                Err(_) => {
                    tx.execute("INSERT INTO migration_history(source,status) VALUES(?,'invalid') ON CONFLICT(source) DO UPDATE SET status='invalid'",[key])?;
                }
            }
        }
        // Only file names are indexed. A row never proves a binding.
        if let Ok(entries) = fs::read_dir(self.config.join("trusted")) {
            for e in entries.flatten() {
                let id = e.file_name().to_string_lossy().into_owned();
                if crate::access::valid_key(&id) && e.file_type()?.is_file() {
                    tx.execute("INSERT OR IGNORE INTO devices(identity_id) VALUES(?)", [id])?;
                }
            }
        }
        tx.commit()?;
        history::expire(self, db, false)
    }
}
const FILES: &[&str] = &[
    "device-name",
    "main-window.json",
    "audio.json",
    #[cfg(windows)]
    "viewer.json",
    #[cfg(unix)]
    "appearance",
    #[cfg(unix)]
    "session-bar",
    #[cfg(unix)]
    "viewer-window.json",
    #[cfg(unix)]
    "update-check.json",
];
fn decode(key: &str, data: &[u8]) -> Result<Value> {
    if key.ends_with(".json") {
        let v: Value = serde_json::from_slice(data)?;
        ensure!(v.is_object());
        if key == "audio.json" {
            serde_json::from_value::<crate::audio::Config>(v.clone())?;
        }
        Ok(v)
    } else {
        let s = std::str::from_utf8(data)?;
        if key == "device-name" {
            ensure!(s.is_empty() || crate::device_name::valid(s));
        }
        Ok(json!(s))
    }
}
fn get(db: &Connection, key: &str) -> Result<Option<Value>> {
    let s: Option<String> = db
        .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(s.map(|s| serde_json::from_str(&s)).transpose()?)
}
fn set(db: &Connection, key: &str, value: &Value) -> Result<()> {
    db.execute("INSERT INTO settings(key,value,updated_at) VALUES(?,?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at WHERE settings.value<>excluded.value",
    params![key,value.to_string(),now()])?;
    if let Some(id) = key
        .strip_prefix("alias:")
        .filter(|id| crate::access::valid_key(id))
    {
        db.execute("INSERT INTO devices(identity_id,alias) VALUES(?,?) ON CONFLICT(identity_id) DO UPDATE SET alias=excluded.alias",params![id,value.as_str().unwrap_or("")])?;
    }
    Ok(())
}
// A digest distinguishes a rollback edit from an old mirror left behind by a crash.
fn merge(db: &Connection, key: &str, value: &Value, raw: &[u8]) -> Result<()> {
    let digest = hex::encode(Sha256::digest(raw));
    let prior: Option<(String, String)> = db
        .query_row(
            "SELECT digest,last_value FROM migration_history WHERE source=?",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let current = get(db, key)?;
    let mut status = "ok";
    if current.is_none()
        || current.as_ref() == Some(value)
        || prior.as_ref().is_some_and(|(old, last)| {
            old != &digest && Some(last) == current.as_ref().map(Value::to_string).as_ref()
        })
    {
        set(db, key, value)?;
    } else if prior.as_ref().is_none_or(|(old, _)| old != &digest) {
        status = "conflict";
    } else {
        return Ok(());
    }
    db.execute("INSERT INTO migration_history(source,status,digest,last_value) VALUES(?,?,?,?) ON CONFLICT(source) DO UPDATE SET status=excluded.status,digest=excluded.digest,last_value=excluded.last_value",
    params![key,status,digest,value.to_string()])?;
    Ok(())
}

#[cfg(windows)]
pub fn session_bar(pref: u32) -> Result<()> {
    let db = Paths::local()?.open()?;
    set(&db, "session-bar", &json!(pref))
}
/// Both platforms keep authorization material at its original location.
pub fn bindings_dir() -> Result<PathBuf> {
    Ok(crate::desktop::config_dir()?.join("trusted"))
}
pub(crate) fn inherit_profile(host: &str, peer: &str) -> Result<()> {
    ensure!(crate::identity::valid(peer) && crate::access::valid_key(host));
    let db = Paths::local()?.open()?;
    db.execute(
        "UPDATE peer_profiles SET (alias, favorite, group_name)=
        (SELECT alias,favorite,group_name FROM devices WHERE identity_id=?)
        WHERE peer=? AND alias='' AND favorite=0 AND group_name=''
        AND EXISTS (SELECT 1 FROM devices WHERE identity_id=?)",
        params![host, peer, host],
    )?;
    Ok(())
}
pub fn index_binding(id: &str) -> Result<()> {
    ensure!(crate::access::valid_key(id));
    Paths::local()?
        .open()?
        .execute("INSERT OR IGNORE INTO devices(identity_id) VALUES(?)", [id])?;
    Ok(())
}
pub fn initialize() -> Result<()> {
    let paths = Paths::local()?;
    let mut db = paths.open()?;
    paths.migrate(&mut db)?;
    init_identity(&paths, &db)
}
fn init_identity(p: &Paths, db: &Connection) -> Result<()> {
    if get(db, "identity_initialized")? == Some(json!(true)) {
        ensure!(
            p.config.join("identity/device.bin").try_exists()?,
            "设备身份文件丢失"
        );
    }
    crate::identity::initialize()?;
    set(db, "identity_initialized", &json!(true))
}
pub(crate) fn seen(peer: &str) -> Result<()> {
    ensure!(crate::identity::valid(peer));
    Paths::local()?.open()?.execute(
        "INSERT INTO peer_profiles(peer,first_seen,last_seen) VALUES(?1,?2,?2)
        ON CONFLICT(peer) DO UPDATE SET last_seen=excluded.last_seen",
        params![peer, now()],
    )?;
    Ok(())
}
pub fn value(key: &str) -> Option<Value> {
    get(&Paths::local().ok()?.open().ok()?, key).ok().flatten()
}
// No saved choice means the user follows the normal remote-control permission.
// Do not silently undo an explicit opt-out if the database cannot be read.
pub fn clipboard_sharing() -> bool {
    Paths::local()
        .and_then(|p| p.open())
        .and_then(|db| clipboard_setting(&db))
        .unwrap_or(false)
}
fn clipboard_setting(db: &Connection) -> Result<bool> {
    Ok(get(db, "clipboard_sharing")?.is_none_or(|v| v == true))
}
// The master switch remains backwards compatible. File permissions are
// local to this user and are deliberately excluded from settings export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardOptions {
    pub files: bool,
    pub auto_download: bool,
}
impl ClipboardOptions {
    pub fn wire(self, enabled: bool, viewer: bool) -> &'static str {
        match (enabled, self.files, viewer && self.auto_download) {
            (false, _, _) => "OFF",
            (_, false, _) => "TEXT",
            (_, _, true) => "AUTO",
            _ => "ON",
        }
    }
}
fn file_settings(db: &Connection) -> Result<ClipboardOptions> {
    match get(db, "clipboard_options")? {
        None => Ok(ClipboardOptions {
            files: true,
            auto_download: false,
        }),
        Some(value) => Ok(serde_json::from_value(value)?),
    }
}
pub fn clipboard_options() -> ClipboardOptions {
    Paths::local()
        .and_then(|p| p.open())
        .and_then(|db| file_settings(&db))
        .unwrap_or(ClipboardOptions {
            files: false,
            auto_download: false,
        })
}
pub fn save_clipboard_options(options: ClipboardOptions) -> Result<()> {
    set(
        &Paths::local()?.open()?,
        "clipboard_options",
        &json!(options),
    )
}

pub fn save_clipboard_sharing(enabled: bool) -> Result<()> {
    set(
        &Paths::local()?.open()?,
        "clipboard_sharing",
        &json!(enabled),
    )
}
pub fn mirror(path: &Path) -> Result<()> {
    let paths = Paths::local()?;
    let key = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("配置项无效")?;
    ensure!(paths.legacy(key).as_deref() == Some(path));
    let mut db = paths.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let data = fs::read(path)?;
    let v = decode(key, &data)?;
    set(&tx, key, &v)?;
    merge(&tx, key, &v, &data)?;
    tx.commit()?;
    Ok(())
}
pub fn read_file(path: &Path) -> Option<Value> {
    let paths = Paths::local().ok()?;
    let key = path.file_name()?.to_str()?;
    if paths.legacy(key).as_deref() != Some(path) {
        return None;
    }
    value(key)
}
fn webkey(k: &str) -> bool {
    matches!(
        k,
        "theme"
            | "accent"
            | "mainTab"
            | "mainZoom"
            | "collapseOffline"
            | "updateCheck"
            | "adaptiveBitrate"
    ) || k
        .strip_prefix("alias:")
        .is_some_and(crate::access::valid_key)
}
fn websync(paths: &Paths, db: &mut Connection, data: &Value, save: bool) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let keys = data.as_object().context("无效设置")?;
    let mut original = json!({});
    for (key, v) in keys {
        if webkey(key) && v.as_str().is_some_and(|s| s.len() <= 8192) {
            original[key] = v.clone();
        }
    }
    if !save && original != json!({}) {
        paths.snapshot("webview.json", original.to_string().as_bytes())?;
    }
    for (key, v) in original.as_object().unwrap() {
        if save {
            set(&tx, key, v)?;
        }
        merge(&tx, key, v, v.to_string().as_bytes())?;
    }
    let mut result = json!({});
    for row in tx
        .prepare("SELECT key,value FROM settings")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
    {
        let (k, v) = row?;
        if webkey(&k) {
            result[k] = serde_json::from_str(&v)?;
        }
    }
    tx.commit()?;
    Ok(result)
}
pub fn request(q: Value) -> Result<Value> {
    let p = Paths::local()?;
    let mut db = p.open()?;
    match q["op"].as_str().unwrap_or("") {
        "initialize" => {
            p.migrate(&mut db)?;
            init_identity(&p, &db)?;
            Ok(json!(true))
        }
        "identity" => crate::identity::status(),
        "identity_qr" => Ok(json!(crate::identity::qr()?)),
        "connect_qr" => Ok(json!(crate::identity::connect_qr(
            q["ip"].as_str().context("请选择本机地址")?.parse()?
        )?)),
        "identity_rotate" => {
            crate::identity::schedule(
                q["owner"].as_str().context("身份标识")?,
                q["rotate"].as_bool().context("确认重建")?,
            )?;
            Ok(json!(true))
        }
        "unverify" => {
            crate::identity::unverify(q["peer"].as_str().context("设备标识")?)?;
            Ok(json!(true))
        }
        "web" | "web_save" => websync(&p, &mut db, &q["data"], q["op"] == "web_save"),
        "read" => Ok(get(&db, q["key"].as_str().context("设置项")?)?.unwrap_or(Value::Null)),
        "mirror" => {
            mirror(
                &p.legacy(q["key"].as_str().unwrap_or(""))
                    .context("配置项")?,
            )?;
            Ok(json!(true))
        }
        op if op.starts_with("history") => history::action(&p, &mut db, &q),
        _ => manage::action(&p, &mut db, &q),
    }
}
