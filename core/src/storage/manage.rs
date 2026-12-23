use super::*;
use std::collections::BTreeMap;

const MAGIC: &[u8] = b"MRBAK01\n";
fn bytes(dir: &Path) -> u64 {
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return 0;
    }
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| {
            if f.file_type().is_ok_and(|t| t.is_dir()) {
                bytes(&f.path())
            } else if f.file_type().is_ok_and(|t| t.is_file()) {
                f.metadata().map(|m| m.len()).unwrap_or(0)
            } else {
                0
            }
        })
        .sum()
}
fn logs() -> Result<PathBuf> {
    crate::telemetry::directory().context("找不到日志目录")
}
fn clean(p: &Paths, log: bool) -> Result<()> {
    if log {
        let dir = logs()?;
        for role in [
            "client",
            "host",
            "discovery",
            "conversation",
            "viewer",
            "upgrade",
        ] {
            for ext in ["jsonl", "prev"] {
                let file = dir.join(format!("{role}.{ext}"));
                if file.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    fs::OpenOptions::new().write(true).open(file)?.set_len(0)?;
                }
            }
        }
    } else {
        // Never recurse over user-controlled directories or WebView data.
        for dir in [
            p.root.join("taskbar-v1"),
            p.cache.join("thumbnails"),
            p.cache.join("icons"),
        ] {
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                continue;
            }
            for e in fs::read_dir(dir)? {
                let e = e?;
                if e.file_type()?.is_file()
                    && matches!(
                        e.path().extension().and_then(|s| s.to_str()),
                        Some("ico" | "png")
                    )
                {
                    fs::remove_file(e.path())?;
                }
            }
        }
    }
    Ok(())
}
fn devices(db: &Connection) -> Result<Vec<Value>> {
    let sql = if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))? >= 3 {
        "SELECT identity_id,alias,favorite,group_name FROM devices UNION ALL SELECT peer,alias,favorite,group_name FROM peer_profiles ORDER BY 3 DESC,4,2,1"
    } else {
        "SELECT identity_id,alias,favorite,group_name FROM devices"
    };
    let mut stmt = db.prepare(sql)?;
    let items=stmt.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"alias":r.get::<_,String>(1)?,"favorite":r.get::<_,bool>(2)?,"group":r.get::<_,String>(3)?})))?;
    Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
}
fn edit(db: &Connection, item: &Value) -> Result<()> {
    let id = item["id"].as_str().context("缺少设备编号")?;
    ensure!(crate::access::valid_key(id) || crate::identity::valid(id));
    let alias = item["alias"].as_str().context("备注")?;
    let group = item["group"].as_str().context("分组")?;
    ensure!(
        alias.chars().count() <= 128
            && group.chars().count() <= 64
            && !alias.chars().chain(group.chars()).any(char::is_control)
    );
    if crate::identity::valid(id) {
        db.execute("INSERT INTO peer_profiles(peer,first_seen,last_seen,alias,favorite,group_name) VALUES(?,0,0,?,?,?)
            ON CONFLICT(peer) DO UPDATE SET alias=excluded.alias,favorite=excluded.favorite,group_name=excluded.group_name",
            params![id,alias,item["favorite"].as_bool().unwrap_or(false),group])?;
        return Ok(());
    }
    set(db, &format!("alias:{id}"), &json!(alias))?;
    db.execute(
        "UPDATE devices SET favorite=?,group_name=? WHERE identity_id=?",
        params![item["favorite"].as_bool().unwrap_or(false), group, id],
    )?;
    Ok(())
}
fn options(db: &Connection) -> Result<BTreeMap<String, Value>> {
    let mut values = BTreeMap::new();
    for &k in FILES.iter().chain(
        [
            "theme",
            "accent",
            "mainTab",
            "mainZoom",
            "collapseOffline",
            "adaptiveBitrate",
            "session-bar",
        ]
        .iter(),
    ) {
        if !matches!(k, "audio.json" | "update-check.json") {
            if let Some(v) = get(db, k)? {
                values.insert(k.to_owned(), v);
            }
        }
    }
    Ok(values)
}
fn export(p: &Paths, db: &mut Connection, q: &Value) -> Result<Value> {
    let file = PathBuf::from(q["path"].as_str().context("请选择文件")?);
    ensure!(
        file.is_absolute()
            && file.extension().is_some_and(|v| v == "mrbak")
            && !file.try_exists()?
    );
    let salt = rand::random::<[u8; 16]>();
    let key = crypto::derive(q["password"].as_str().unwrap_or(""), &salt)?;
    let tx = db.transaction()?;
    let history = if q["full"] == true {
        history::archive(p, &tx)?
    } else {
        Value::Null
    };
    let package = json!({"format":1,"history":history,"time":now(),"platform":std::env::consts::OS,"settings":options(&tx)?,"devices":devices(&tx)?});
    tx.commit()?;
    let encrypted = crypto::seal(&key, MAGIC, &serde_json::to_vec(&package)?)?;
    let content = [MAGIC, &salt, &encrypted].concat();
    ensure!(content.len() <= 256 * 1024 * 1024);
    atomic(&file, &content, false)?;
    Ok(json!({"path":file}))
}
// Use SQLite's online backup API so committed WAL frames are included.
pub(super) fn backup(p: &Paths, db: &Connection) -> Result<PathBuf> {
    let dir = p.root.join("backups/automatic");
    private_dir(&dir)?;
    let tmp = tempfile::NamedTempFile::new_in(&dir)?;
    db.backup("main", tmp.path(), None)?;
    // Keep each snapshot self-contained, even after a read-only restore.
    Connection::open(tmp.path())?.execute_batch("PRAGMA journal_mode=DELETE;")?;
    let path = dir.join(format!(
        "snapshot-{}-{:08x}.db",
        now(),
        rand::random::<u32>()
    ));
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(&path)?;
    for old in snapshots(p)?.into_iter().skip(3) {
        fs::remove_file(old)?;
    }
    Ok(path)
}
fn snapshots(p: &Paths) -> Result<Vec<PathBuf>> {
    let dir = p.root.join("backups/automatic");
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    ensure!(dir.symlink_metadata()?.is_dir());
    let mut paths: Vec<_> = fs::read_dir(&dir)?
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && e.file_name().to_str().is_some_and(|s| {
                    s.strip_prefix("snapshot-")
                        .and_then(|s| s.strip_suffix(".db"))
                        .and_then(|s| s.split_once('-'))
                        .is_some_and(|(ts, nonce)| {
                            ts.parse::<u64>().is_ok()
                                && nonce.len() == 8
                                && nonce.bytes().all(|c| c.is_ascii_hexdigit())
                        })
                })
                && e.path().extension().is_some_and(|e| e == "db")
        })
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths.reverse();
    Ok(paths)
}
fn restore(p: &Paths, db: &mut Connection, q: &Value) -> Result<Value> {
    let file = PathBuf::from(q["path"].as_str().context("请选择备份")?);
    ensure!(
        file.is_absolute()
            && file.symlink_metadata()?.is_file()
            && file.metadata()?.len() <= 256 * 1024 * 1024
    );
    let data = fs::read(file)?;
    ensure!(data.len() > 24 && data.starts_with(MAGIC));
    let key = crypto::derive(q["password"].as_str().unwrap_or(""), &data[8..24])?;
    let mut package: Value = serde_json::from_slice(&crypto::unseal(&key, MAGIC, &data[24..])?)?;
    if q["full"] != true {
        package["history"] = Value::Null;
    }
    apply(p, db, package)
}
fn restore_snapshot(p: &Paths, db: &mut Connection, q: &Value) -> Result<Value> {
    let path = snapshots(p)?
        .into_iter()
        .find(|path| path.file_name().and_then(|s| s.to_str()) == q["name"].as_str())
        .context("快照不存在")?;
    let saved = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    saved.execute_batch("PRAGMA trusted_schema=OFF;")?;
    ensure!(saved.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok");
    let package = json!({"format":1,"platform":std::env::consts::OS,"settings":options(&saved)?,"devices":devices(&saved)?});
    drop(saved);
    apply(p, db, package)
}
fn apply(p: &Paths, db: &mut Connection, package: Value) -> Result<Value> {
    ensure!(package["format"] == 1);
    let same = package["platform"] == std::env::consts::OS;
    let mut values = package["settings"].as_object().context("无效备份")?.clone();
    if !same {
        if cfg!(windows) {
            if let Some(a) = values.get("appearance").and_then(Value::as_str) {
                let (m, c) = a.split_once(' ').unwrap_or((a, "#225de9"));
                let (m, c) = (json!(m), json!(c));
                values.insert("theme".into(), m);
                values.insert("accent".into(), c);
            }
        } else if let Some(m) = values.get("theme").and_then(Value::as_str) {
            let color = values
                .get("accent")
                .and_then(Value::as_str)
                .unwrap_or("#225de9");
            values.insert("appearance".into(), json!(format!("{m} {color}")));
        }
    }
    backup(p, db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut mirrors = Vec::new();
    for (k, v) in values {
        if !same
            && !matches!(
                k.as_str(),
                "device-name" | "theme" | "accent" | "appearance"
            )
        {
            continue;
        }
        if matches!(
            k.as_str(),
            "theme" | "accent" | "mainTab" | "mainZoom" | "collapseOffline" | "adaptiveBitrate"
        ) {
            ensure!(v.as_str().is_some_and(|s| s.len() <= 64));
        } else if let Some(path) = p.legacy(&k) {
            ensure!(!matches!(k.as_str(), "audio.json" | "update-check.json"));
            let raw = if k.ends_with(".json") {
                serde_json::to_vec(&v)?
            } else {
                v.as_str().context("配置无效")?.as_bytes().to_vec()
            };
            ensure!(raw.len() < 1024 * 1024);
            decode(&k, &raw)?;
            mirrors.push((path, raw));
        } else {
            continue;
        }
        set(&tx, &k, &v)?;
    }
    for d in package["devices"].as_array().context("设备列表无效")? {
        edit(&tx, d)?;
    }
    history::import(p, &tx, &package["history"])?;
    tx.commit()?;
    history::expire(p, db, true)?;
    private_dir(&p.config)?;
    for (file, raw) in mirrors {
        atomic(&file, &raw, true)?;
    }
    Ok(json!(true))
}
pub(super) fn action(p: &Paths, db: &mut Connection, q: &Value) -> Result<Value> {
    match q["op"].as_str().unwrap_or("") {
        "status" => {
            let issues: i64 = db.query_row(
                "SELECT count(*) FROM migration_history WHERE status<>'ok'",
                [],
                |r| r.get(0),
            )?;
            Ok(
                json!({"identity":crate::identity::status().ok(),"root":p.root,"database":bytes(&p.root.join("data")),"media":bytes(&p.root.join("media")),
                "logs":bytes(&logs()?),"cache":bytes(&p.root.join("taskbar-v1"))+bytes(&p.cache.join("thumbnails"))+bytes(&p.cache.join("icons")),
                "backups":bytes(&p.root.join("backups")),"issues":issues,"devices":devices(db)?,
                "snapshots":snapshots(p)?.iter().filter_map(|s|s.file_name()?.to_str()).collect::<Vec<_>>(),
                "folder":get(db,"receive_directory")?}),
            )
        }
        "folder" => {
            let v = &q["path"];
            if !v.is_null() {
                let dir = Path::new(v.as_str().context("目录无效")?);
                ensure!(
                    dir.is_absolute()
                        && dir.is_dir()
                        && !dir.canonicalize()?.starts_with(p.root.canonicalize()?)
                );
            }
            set(db, "receive_directory", v)?;
            Ok(json!(true))
        }
        "organize" => {
            let tx = db.transaction()?;
            edit(&tx, &q["device"])?;
            tx.commit()?;
            Ok(json!(true))
        }
        "devices" => Ok(json!(devices(db)?)),
        "clean" => {
            ensure!(matches!(q["kind"].as_str(), Some("logs" | "cache")));
            clean(p, q["kind"] == "logs")?;
            Ok(json!(true))
        }
        "backup" => Ok(json!({"path":backup(p,db)?})),
        "export" => export(p, db, q),
        "restore_snapshot" => restore_snapshot(p, db, q),
        "purge_history" => {
            history::action(p, db, &json!({"op":"history_clear","kind":"all"}))?;
            for snapshot in snapshots(p)? {
                fs::remove_file(snapshot)?;
            }
            clean(p, true)?;
            clean(p, false)?;
            Ok(json!(true))
        }
        "restore" => restore(p, db, q),
        _ => anyhow::bail!("操作无效"),
    }
}
