//! Per-user device identity. No API accepts arbitrary data for signing.
//! Binding indexes enforce an identity floor, never confer desktop access.
use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[cfg(test)]
mod tests;

const DOMAIN: &[u8] = b"mini-remote/device-id/v1\0";
fn id(key: &[u8; 32]) -> String {
    format!(
        "mr1-{}",
        hex::encode(
            Sha256::new()
                .chain_update(DOMAIN)
                .chain_update(key)
                .finalize()
        )
    )
}
pub fn valid(s: &str) -> bool {
    s.strip_prefix("mr1-").is_some_and(crate::access::valid_key)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vault {
    version: u32,
    seed: [u8; 32],
    owner: String,
    verified: BTreeMap<String, String>,
    links: BTreeMap<String, Link>,
    #[serde(default)]
    rotate: bool,
    #[serde(default)]
    suspended: std::collections::BTreeSet<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Link {
    peer: String,
    committed: bool,
}
impl Vault {
    fn signing(&self) -> Result<SigningKey> {
        let key = SigningKey::from_bytes(&self.seed);
        ensure!(
            self.version == 1 && self.owner == id(key.verifying_key().as_bytes()),
            "身份自检失败"
        );
        ensure!(
            self.links.values().all(|v| valid(&v.peer)) && self.verified.keys().all(|v| valid(v))
        );
        Ok(key)
    }
    fn mark(&mut self, peer: &str, source: &str) -> Result<()> {
        ensure!(valid(peer) && peer != self.owner);
        if source == "code" {
            self.suspended.remove(peer);
        }
        ensure!(!self.suspended.contains(peer), "请先重新核验设备");
        self.verified.insert(peer.into(), source.into());
        Ok(())
    }
}
fn local() -> Result<PathBuf> {
    if SERVICE.get().is_some() {
        return Ok(PathBuf::new());
    }
    Ok(crate::desktop::config_dir()?.join("identity"))
}
// A service cannot open the interactive user's DPAPI vault before login.
// Only carry inbound identity pins approved at provisioning time. This
// in-memory snapshot is read-only and never used for outbound operations.
static SERVICE: std::sync::OnceLock<Vault> = std::sync::OnceLock::new();

pub fn service_snapshot(host: &str, grants: &[String]) -> Result<serde_json::Value> {
    let pins = grants
        .iter()
        .map(|key| relation(host, key, true))
        .collect::<Result<Vec<_>>>()?;
    with(&local()?, false, false, |v| {
        v.links.retain(|relation, _| pins.contains(relation));
        ensure!(
            v.links
                .values()
                .all(|link| !v.suspended.contains(&link.peer)),
            "请先重新核验设备"
        );
        v.verified
            .retain(|id, _| v.links.values().any(|l| l.committed && &l.peer == id));
        v.suspended.clear();
        // Password-only service profiles keep the host identity but no peer pins.
        ensure!(!v.rotate);
        Ok(serde_json::to_value(v)?)
    })
}

pub fn use_service_snapshot(value: serde_json::Value) -> Result<()> {
    let vault: Vault = serde_json::from_value(value)?;
    vault.signing()?;
    ensure!(!vault.rotate && vault.links.keys().all(|k| k.starts_with("in/")));
    ensure!(SERVICE.set(vault).is_ok());
    Ok(())
}
fn safe(path: &Path, dir: bool) -> Result<()> {
    let m = path.symlink_metadata()?;
    ensure!(if dir {
        m.is_dir()
    } else {
        m.is_file() && m.len() <= 4 * 1024 * 1024
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o077 == 0
                && (dir || m.nlink() == 1),
            "身份文件权限异常"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(m.file_attributes() & 0x400 == 0);
    }
    Ok(())
}
fn publish(path: &Path, data: &[u8], replace: bool) -> Result<()> {
    ensure!(data.len() <= 4 * 1024 * 1024);
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    #[cfg(unix)]
    fs::File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}
fn store(path: &Path, v: &Vault, replace: bool) -> Result<()> {
    let data = serde_json::to_vec(v)?;
    #[cfg(windows)]
    let data = crate::storage::crypto::dpapi(&data, true)?;
    #[cfg(target_os = "android")]
    let data = crate::storage::android::protect(b"identity", &data, true)?;
    publish(path, &data, replace)
}
fn with<T>(
    dir: &Path,
    create: bool,
    write: bool,
    f: impl FnOnce(&mut Vault) -> Result<T>,
) -> Result<T> {
    if let Some(snapshot) = SERVICE.get() {
        ensure!(!create && !write, "系统身份只读");
        let mut copy = snapshot.clone();
        return f(&mut copy);
    }
    if create {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(dir)?;
    }
    safe(dir, true)?;
    let lock = dir.join("lock");
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let guard = options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(&lock)?;
    crate::storage::lock_exclusive(&guard)?;
    let path = dir.join("device.bin");
    let anchor = dir.parent().context("身份目录")?.join("identity-id");
    if create && !path.try_exists()? {
        ensure!(!anchor.try_exists()?, "原有设备身份丢失");
        let seed = rand::random::<[u8; 32]>();
        let owner = id(SigningKey::from_bytes(&seed).verifying_key().as_bytes());
        store(
            &path,
            &Vault {
                version: 1,
                seed,
                owner,
                verified: BTreeMap::new(),
                links: BTreeMap::new(),
                rotate: false,
                suspended: Default::default(),
            },
            false,
        )?;
    }
    safe(&path, false)?;
    let data = fs::read(&path)?;
    #[cfg(windows)]
    let data = crate::storage::crypto::dpapi(&data, false)?;
    #[cfg(target_os = "android")]
    let data = crate::storage::android::protect(b"identity", &data, false)?;
    let mut v: Vault = serde_json::from_slice(&data)?;
    v.signing()?;
    if create && !anchor.try_exists()? {
        publish(&anchor, v.owner.as_bytes(), false)?;
    }
    safe(&anchor, false)?;
    let saved = fs::read_to_string(&anchor)?;
    if create && saved.lines().count() == 2 {
        // An interrupted, explicitly scheduled rotation left an old/new anchor.
        ensure!(saved.lines().any(|s| s == v.owner));
        publish(&anchor, v.owner.as_bytes(), true)?;
    } else {
        ensure!(saved == v.owner, "本机身份不匹配");
    }
    if create && v.rotate {
        let seed = rand::random::<[u8; 32]>();
        let owner = id(SigningKey::from_bytes(&seed).verifying_key().as_bytes());
        publish(&anchor, format!("{}\n{owner}", v.owner).as_bytes(), true)?;
        v.owner = owner;
        v.seed = seed;
        v.rotate = false;
        v.suspended.extend(v.links.values().map(|l| l.peer.clone()));
        v.verified.clear();
        store(&path, &v, true)?;
        publish(&anchor, v.owner.as_bytes(), true)?;
    }
    let result = f(&mut v)?;
    if write {
        store(&path, &v, true)?;
    }
    Ok(result)
}
pub fn initialize() -> Result<String> {
    with(&local()?, true, false, |v| Ok(v.owner.clone()))
}
pub fn current() -> Result<String> {
    with(&local()?, false, false, |v| Ok(v.owner.clone()))
}
pub(crate) fn schedule(owner: &str, rotate: bool) -> Result<()> {
    with(&local()?, false, true, |v| {
        ensure!(owner == v.owner);
        v.rotate = rotate;
        Ok(())
    })
}
pub(crate) fn unverify(peer: &str) -> Result<()> {
    with(&local()?, false, true, |v| {
        ensure!(v.verified.remove(peer).is_some());
        v.suspended.insert(peer.to_string());
        Ok(())
    })
}
/// Generated locally only on demand. No address or proof of access is encoded.
pub(crate) fn qr() -> Result<String> {
    let public = with(&local()?, false, false, |v| {
        Ok(hex::encode(v.signing()?.verifying_key().as_bytes()))
    })?;
    qr_png(&format!("mini-remote:identity:1:{public}"))
}

pub(crate) fn connect_qr(ip: std::net::Ipv4Addr) -> Result<String> {
    ensure!(
        crate::desktop::local().addresses.contains(&ip),
        "请选择本机地址"
    );
    qr_png(&format!("mini-remote:connect:1:{ip}:{}", current()?))
}

/// Only return a proposed destination. An independent identity check is still mandatory.
pub fn read_connection_code(value: &str) -> Result<(Option<std::net::Ipv4Addr>, String)> {
    if let Some(raw) = value.strip_prefix("mini-remote:identity:1:") {
        ensure!(crate::access::valid_key(raw));
        let bytes: [u8; 32] = hex::decode(raw)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("无效的公钥"))?;
        return Ok((None, id(&bytes)));
    }
    let (address, device) = value
        .strip_prefix("mini-remote:connect:1:")
        .and_then(|v| v.split_once(':'))
        .context("请扫描 mini-remote 连接码")?;
    let ip = address.parse()?;
    ensure!(
        crate::signaling::is_device_ipv4(ip) && valid(device),
        "设备地址或身份无效"
    );
    Ok((Some(ip), device.to_owned()))
}

pub(crate) fn qr_png(payload: &str) -> Result<String> {
    use base64::prelude::*;
    let code = qrcode::QrCode::new(payload)?;
    let side = code.width() + 8;
    let mut pixels =
        image::GrayImage::from_pixel((side * 6) as u32, (side * 6) as u32, image::Luma([255]));
    for (i, color) in code.to_colors().iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let left = (i % code.width() + 4) * 6;
            let top = (i / code.width() + 4) * 6;
            for x in left..left + 6 {
                for y in top..top + 6 {
                    pixels.put_pixel(x as u32, y as u32, image::Luma([0]));
                }
            }
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(BASE64_STANDARD.encode(out.into_inner()))
}
pub fn status() -> Result<serde_json::Value> {
    with(&local()?, false, false, |v| {
        Ok(
            serde_json::json!({"id":v.owner,"rotate":v.rotate,"public":hex::encode(v.signing()?.verifying_key().as_bytes()),"verified":v.verified}),
        )
    })
}
#[derive(Clone)]
pub(crate) struct Peer {
    pub id: String,
    pub owner: String,
    pub binding: [u8; 32],
    pub verified: bool,
}
impl Peer {
    pub fn verified_now(&self) -> bool {
        local()
            .and_then(|dir| {
                with(&dir, false, false, |v| {
                    Ok(v.owner == self.owner && v.verified.contains_key(&self.id))
                })
            })
            .unwrap_or(false)
    }
    pub fn mark(&mut self) -> Result<()> {
        with(&local()?, false, true, |v| {
            ensure!(v.owner == self.owner);
            v.mark(&self.id, "code")
        })?;
        self.verified = true;
        Ok(())
    }
}
pub fn relation(host: &str, client: &str, inbound: bool) -> Result<String> {
    ensure!(crate::access::valid_key(host) && crate::access::valid_key(client));
    Ok(format!(
        "{}/{host}/{client}",
        if inbound { "in" } else { "out" }
    ))
}
pub(crate) fn hints(devices: &mut [crate::signaling::Device]) -> Result<()> {
    with(&local()?, false, false, |v| {
        for d in devices {
            let Some(host) = d.id.as_ref() else { continue };
            let prefix = format!("out/{host}/");
            let mut peers = v
                .links
                .iter()
                .filter(|(key, l)| l.committed && key.starts_with(&prefix))
                .map(|(_, l)| &l.peer);
            if let Some(first) = peers.next() {
                if peers.all(|id| id == first) {
                    d.expected = Some(first.clone());
                }
            }
        }
        Ok(())
    })
}
pub fn pinned(relation: &str) -> Result<Option<String>> {
    if let Some(v) = SERVICE.get() {
        return Ok(v.links.get(relation).map(|l| l.peer.clone()));
    }
    let dir = local()?;
    if !dir.try_exists()? && !dir.parent().unwrap().join("identity-id").try_exists()? {
        return Ok(None);
    }
    with(&dir, false, false, |v| {
        let row = v.links.get(relation);
        ensure!(
            row.is_none_or(|l| !v.suspended.contains(&l.peer)),
            "请先重新核验设备"
        );
        Ok(row.map(|l| l.peer.clone()))
    })
}
pub(crate) fn link(peer: &Peer, relation: &str, commit: bool) -> Result<()> {
    record_link(&peer.owner, &peer.id, relation, commit)
}

// Only the interactive profile can persist the two stages of a reviewed inbound binding.
#[cfg(windows)]
pub fn link_inbound(owner: &str, peer: &str, host: &str, client: &str, commit: bool) -> Result<()> {
    ensure!(valid(peer) && peer != owner);
    record_link(owner, peer, &relation(host, client, true)?, commit)
}

fn record_link(owner: &str, peer: &str, relation: &str, commit: bool) -> Result<()> {
    with(&local()?, false, true, |v| {
        ensure!(v.owner == owner && !v.suspended.contains(peer));
        let row = v.links.entry(relation.into()).or_insert_with(|| Link {
            peer: peer.to_owned(),
            committed: false,
        });
        ensure!(row.peer == peer, "绑定的设备身份已变化");
        if commit {
            row.committed = true;
            v.mark(peer, "binding")?;
        }
        Ok(())
    })
}
fn proof(key: &SigningKey, role: u8, hash: &[u8; 32]) -> [u8; 64] {
    key.sign(&[b"mini-remote/proof/v1\0".as_slice(), &[role], hash].concat())
        .to_bytes()
}
fn check(key: &VerifyingKey, role: u8, hash: &[u8; 32], sig: &[u8]) -> Result<()> {
    ensure!(!key.is_weak());
    key.verify_strict(
        &[b"mini-remote/proof/v1\0".as_slice(), &[role], hash].concat(),
        &Signature::from_slice(sig)?,
    )?;
    Ok(())
}
#[derive(Debug)]
pub(crate) struct Mismatch {
    pub expected: String,
    pub actual: String,
}
impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "设备身份已变化，请核对设备 ID")
    }
}
impl std::error::Error for Mismatch {}
// All three exchanges travel inside the current authenticated record layer.
// The channel binding is calculated locally and never accepted from a peer.
pub(crate) fn authenticate(
    caller: bool,
    channel: &[u8; 32],
    context: &[u8],
    expected: &str,
    exchange: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Peer> {
    authenticate_at(&local()?, caller, channel, context, expected, exchange)
}
fn authenticate_at(
    dir: &Path,
    caller: bool,
    channel: &[u8; 32],
    context: &[u8],
    expected: &str,
    mut exchange: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<Peer> {
    let key = with(dir, false, false, |v| v.signing())?;
    let owner = id(key.verifying_key().as_bytes());
    let mut hello = [0u8; 64];
    hello[..32].copy_from_slice(key.verifying_key().as_bytes());
    hello[32..].copy_from_slice(&rand::random::<[u8; 32]>());
    let other = exchange(&hello)?;
    ensure!(other.len() == 64);
    let public = VerifyingKey::from_bytes(other[..32].try_into()?)?;
    let remote = id(public.as_bytes());
    ensure!(remote != owner && !public.is_weak(), "设备身份不匹配");
    let (a, b) = if caller {
        (hello.as_slice(), other.as_slice())
    } else {
        (other.as_slice(), hello.as_slice())
    };
    let hash: [u8; 32] = Sha256::new()
        .chain_update(b"mini-remote/identity/v1\0")
        .chain_update(u16::try_from(context.len())?.to_be_bytes())
        .chain_update(context)
        .chain_update(channel)
        .chain_update(a)
        .chain_update(b)
        .finalize()
        .into();
    let sig = exchange(&proof(&key, caller as u8, &hash))?;
    check(&public, (!caller) as u8, &hash, &sig)?;
    if !expected.is_empty() && remote != expected {
        return Err(Mismatch {
            expected: expected.into(),
            actual: remote,
        }
        .into());
    }
    let verified = with(dir, false, false, |v| {
        ensure!(v.owner == owner);
        Ok(v.verified.contains_key(&remote))
    })?;
    ensure!(exchange(b"ok")? == b"ok");
    Ok(Peer {
        id: remote,
        owner,
        binding: hash,
        verified,
    })
}
