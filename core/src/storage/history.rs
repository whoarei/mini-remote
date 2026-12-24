//! Read-only archive. Chat sessions use random IDs; an IP is a search hint only.
use super::*;
use base64::prelude::*;
use std::net::Ipv4Addr;

fn policy(db: &Connection) -> Result<Value> {
    Ok(get(db, "history")?
        .unwrap_or_else(|| json!({"chat":true,"connection":false,"transfer":false,"days":0})))
}
fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn key(p: &Paths, db: &Connection) -> Result<[u8; 32]> {
    let file = p.config.join("history.key");
    if !file.try_exists()? {
        ensure!(
            !db.query_row("SELECT EXISTS(SELECT 1 FROM history)", [], |r| r
                .get::<_, bool>(0))?,
            "历史密钥丢失"
        );
        private_dir(&p.config)?;
        let bytes = rand::random::<[u8; 32]>();
        #[cfg(windows)]
        let bytes = crypto::dpapi(&bytes, true)?;
        #[cfg(target_os = "android")]
        let bytes = android::protect(b"history", &bytes, true)?;
        if let Err(e) = atomic(&file, &bytes, false) {
            if !file.try_exists()? {
                return Err(e);
            }
        }
    }
    let meta = file.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= 4096);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(meta.permissions().mode() & 0o077 == 0);
    }
    let bytes = fs::read(file)?;
    #[cfg(windows)]
    let bytes = crypto::dpapi(&bytes, false)?;
    #[cfg(target_os = "android")]
    let bytes = android::protect(b"history", &bytes, false)?;
    let key: [u8; 32] = bytes.try_into().map_err(|_| anyhow::anyhow!("密钥无效"))?;
    if let Some(check) = get(db, "history_key_id")? {
        ensure!(check == hex::encode(Sha256::digest(key)), "密钥不匹配");
    }
    Ok(key)
}
fn image_path(p: &Paths, id: &str) -> Result<PathBuf> {
    ensure!(valid_id(id));
    Ok(p.root.join("media/images").join(format!("{id}.enc")))
}
fn insert(
    p: &Paths,
    db: &Connection,
    key: &[u8; 32],
    entry: &Value,
    image: Option<&[u8]>,
) -> Result<()> {
    let id = entry["id"].as_str().context("记录编号")?;
    let kind = entry["kind"].as_str().context("记录类型")?;
    let ts = entry["stamp"].as_i64().context("记录时间")?;
    ensure!(valid_id(id) && matches!(kind, "chat" | "transfer" | "connection"));
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM history WHERE id=?)",
        [id],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let raw = serde_json::to_vec(&entry["data"])?;
    ensure!(raw.len() <= 131072);
    let encrypted = crypto::seal(key, format!("{id}/{kind}/{ts}").as_bytes(), &raw)?;
    set(
        db,
        "history_key_id",
        &json!(hex::encode(Sha256::digest(key))),
    )?;
    if let Some(bytes) = image {
        ensure!(bytes.len() <= 16 * 1024 * 1024 && kind == "chat");
        let file = image_path(p, id)?;
        private_dir(file.parent().unwrap())?;
        atomic(&file, &crypto::seal(key, id.as_bytes(), bytes)?, true)?;
    }
    db.execute(
        "INSERT INTO history VALUES(?,?,?,?,?)",
        params![id, kind, ts, encrypted, image.is_some()],
    )?;
    Ok(())
}
pub(super) fn save(p: &Paths, kind: &str, data: Value, image: Option<&[u8]>) -> Result<()> {
    let mut db = p.open()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if policy(&tx)?[kind] != true {
        return Ok(());
    }
    let key = key(p, &tx)?;
    let row = json!({"id":format!("{:032x}",rand::random::<u128>()),"kind":kind,"stamp":now(),"data":data});
    insert(p, &tx, &key, &row, image)?;
    tx.commit()?;
    expire(p, &mut db, false)
}
pub(crate) fn record(kind: &str, data: Value, image: Option<&[u8]>) -> Result<()> {
    save(&Paths::local()?, kind, data, image)
}
pub struct ConnectionLog(Option<Value>);
impl ConnectionLog {
    pub fn start(ip: Ipv4Addr, out: bool, identity: Option<(String, bool)>) -> Self {
        let enabled = value("history").is_some_and(|v| v["connection"] == true);
        Self(enabled.then(|| {
            let mut v = json!({"ip":ip,"out":out,"start":now()});
            if let Some((peer, verified)) = identity {
                v["peer"] = json!(peer);
                v["verified"] = json!(verified);
                v["version"] = json!(2);
            }
            v
        }))
    }
}
impl Drop for ConnectionLog {
    fn drop(&mut self) {
        if let Some(mut data) = self.0.take() {
            data["end"] = json!(now());
            if record("connection", data, None).is_err() {
                crate::telemetry::log("history_failed", json!({}));
            }
        }
    }
}
fn remove(p: &Paths, db: &mut Connection, kind: &str, before: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ids = tx
        .prepare("SELECT id FROM history WHERE (kind=?1 OR ?1='all') AND stamp<?2 AND media=1")?
        .query_map(params![kind, before], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    tx.execute(
        "DELETE FROM history WHERE (kind=?1 OR ?1='all') AND stamp<?2",
        params![kind, before],
    )?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM history)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        tx.execute("DELETE FROM settings WHERE key='history_key_id'", [])?;
    }
    tx.commit()?;
    for id in ids {
        let path = image_path(p, &id)?;
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
pub(super) fn expire(p: &Paths, db: &mut Connection, force: bool) -> Result<()> {
    let days = policy(db)?["days"].as_i64().unwrap_or(0);
    if ![7, 30, 90, 365].contains(&days) {
        return Ok(());
    }
    let last = get(db, "last_expire")?
        .and_then(|v| v.as_i64())
        .unwrap_or_default();
    if force || now().saturating_sub(last) > 3600000 {
        remove(p, db, "all", now() - days * 86400000)?;
        set(db, "last_expire", &json!(now()))?;
    }
    Ok(())
}
fn read_media(p: &Paths, id: &str, key: &[u8; 32]) -> Result<Vec<u8>> {
    let file = image_path(p, id)?;
    let m = file.symlink_metadata()?;
    ensure!(m.is_file() && m.len() <= 16 * 1024 * 1024 + 40);
    crypto::unseal(key, id.as_bytes(), &fs::read(file)?)
}
fn query(p: &Paths, db: &Connection, q: &Value, export: bool) -> Result<Value> {
    let kind = q["kind"].as_str().unwrap_or("all");
    let needle = q["search"].as_str().unwrap_or("").to_lowercase();
    let session = q["session"].as_str().unwrap_or("");
    let peer = q["peer"].as_str().unwrap_or("");
    let skip = q["offset"].as_u64().unwrap_or(0);
    let mut output = Vec::new();
    let mut matched = 0;
    let mut budget = 0;
    let mut stmt=db.prepare("SELECT id,kind,stamp,sealed,media FROM history WHERE kind=?1 OR ?1='all' ORDER BY stamp DESC,rowid DESC")?;
    let mut rows = stmt.query([kind])?;
    let mut secret = None;
    while let Some(row) = rows.next()? {
        if secret.is_none() {
            secret = Some(key(p, db)?);
        }
        let key = secret.as_ref().unwrap();
        let id: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let ts: i64 = row.get(2)?;
        let sealed: Vec<u8> = row.get(3)?;
        let media: bool = row.get(4)?;
        let bytes = crypto::unseal(key, format!("{id}/{kind}/{ts}").as_bytes(), &sealed)?;
        let data: Value = serde_json::from_slice(&bytes)?;
        if !peer.is_empty() && data["peer"] != peer {
            continue;
        }
        if !session.is_empty() && data["session"] != session {
            continue;
        }
        if !needle.is_empty()
            && !["text", "ip", "name", "path", "peer"].iter().any(|k| {
                data[*k]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(&needle))
            })
        {
            continue;
        }
        matched += 1;
        if matched <= skip {
            continue;
        }
        let mut item = json!({"id":id,"kind":kind,"stamp":ts,"data":data,"media":media});
        if export {
            budget += bytes.len() + 256;
            if media {
                let raw = read_media(p, &id, key)?;
                budget += raw.len() * 4 / 3 + 8;
                ensure!(budget < 250 * 1024 * 1024);
                item["original"] = json!(BASE64_STANDARD.encode(raw));
            }
            ensure!(budget < 250 * 1024 * 1024);
        }
        output.push(item);
        if !export && output.len() >= 50 {
            break;
        }
    }
    Ok(Value::Array(output))
}
pub(super) fn archive(p: &Paths, db: &Connection) -> Result<Value> {
    query(p, db, &json!({}), true)
}
pub(super) fn import(p: &Paths, db: &Connection, items: &Value) -> Result<()> {
    if let Some(items) = items.as_array().filter(|i| !i.is_empty()) {
        let key = key(p, db)?;
        for row in items {
            let media = row["original"]
                .as_str()
                .map(|s| BASE64_STANDARD.decode(s))
                .transpose()?;
            ensure!(media.is_some() == row["media"].as_bool().unwrap_or(false));
            let mut item = row.clone();
            if item["data"]["peer"].is_string() {
                item["data"]["imported"] = json!(true);
            }
            insert(p, db, &key, &item, media.as_deref())?;
        }
    }
    Ok(())
}
pub(super) fn action(p: &Paths, db: &mut Connection, q: &Value) -> Result<Value> {
    match q["op"].as_str().unwrap_or("") {
        "history_policy" => policy(db),
        "history_set" => {
            let v = &q["policy"];
            ensure!(
                ["chat", "transfer", "connection"]
                    .iter()
                    .all(|k| v[*k].is_boolean())
                    && matches!(v["days"].as_i64(), Some(0 | 7 | 30 | 90 | 365))
            );
            set(db, "history", v)?;
            expire(p, db, true)?;
            Ok(json!(true))
        }
        "history_clear" => {
            let kind = q["kind"].as_str().context("请选择类型")?;
            ensure!(matches!(kind, "all" | "chat" | "connection" | "transfer"));
            remove(p, db, kind, i64::MAX)?;
            Ok(json!(true))
        }
        "history_image" | "history_save" => {
            let id = q["id"].as_str().context("无效图片")?;
            ensure!(
                db.query_row("SELECT media FROM history WHERE id=?", [id], |r| r
                    .get::<_, bool>(0))?
            );
            let secret = key(p, db)?;
            let raw = read_media(p, id, &secret)?;
            if q["op"] == "history_save" {
                let (stamp, sealed): (i64, Vec<u8>) = db.query_row(
                    "SELECT stamp,sealed FROM history WHERE id=? AND kind='chat'",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let data: Value = serde_json::from_slice(&crypto::unseal(
                    &secret,
                    format!("{id}/chat/{stamp}").as_bytes(),
                    &sealed,
                )?)?;
                let name = data["name"].as_str().context("图片名称")?;
                return Ok(
                    json!({"path":crate::chat::save_archived_picture(name,&raw,&q["dir"])?}),
                );
            }
            Ok(json!(crate::chat::photos::render(&raw, 1280)?))
        }
        "history_list" => {
            expire(p, db, false)?;
            query(p, db, q, false)
        }
        _ => anyhow::bail!("不支持的操作"),
    }
}
