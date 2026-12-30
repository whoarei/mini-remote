//! Preserve the Linux per-user access.json. Interface names survive DHCP changes.
use crate::{policy_edit::Change, SESSION};
use anyhow::{ensure, Context, Result};
use mini_core::{
    access::{Keys, PasswordFile},
    desktop,
    host_policy::{fingerprint, Permissions},
    network::{adapters, Listen},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    net::Ipv4Addr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};

static STORE: Mutex<()> = Mutex::new(());
#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<mini_core::relay::Host>,
    interface: Option<String>,
    #[serde(default)]
    listen: Option<Listen>,
    keys: Option<Keys>,
    password: Option<PasswordFile>,
    #[serde(flatten)]
    rules: Permissions,
    #[serde(default)]
    confirm: bool,
}

fn network_of(meta: &Value) -> Option<Listen> {
    if let Some(listen) = meta.get("listen") {
        serde_json::from_value(listen.clone()).ok()
    } else {
        meta["interface"]
            .as_str()
            .map(|name| Listen::single(name.into()))
    }
}
fn path() -> Result<PathBuf> {
    Ok(desktop::config_dir()?.join("access.json"))
}
fn service_file(file: &str) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("MINI_REMOTE_TEST_SERVICE_DIR") {
        return PathBuf::from(dir).join(file);
    }
    let dir = if file == "desktop.sock" {
        "/run/mini-remote-login"
    } else {
        "/var/lib/mini-remote-access"
    };
    Path::new(dir).join(file)
}
fn metadata() -> Result<Option<Value>> {
    match fs::read(service_file("policy.json")) {
        Ok(raw) => Ok(Some(serde_json::from_slice(&raw)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn mine(meta: &Value) -> bool {
    meta["owner"].as_u64() == Some(unsafe { libc::geteuid() } as u64)
}
pub fn service_status() -> &'static str {
    match metadata() {
        Ok(Some(meta)) if !mine(&meta) => "other_user",
        Ok(Some(_)) if service_file("desktop.sock").exists() => "ready",
        Ok(Some(_)) => "stopped",
        Ok(None) if Path::new("/run/mini-remote-login").exists() => "legacy",
        Ok(None) => "absent",
        Err(_) => "unknown",
    }
}
fn version(password: &PasswordFile) -> String {
    // Hash the canonical registration, never the plaintext password.
    let sorted =
        std::collections::BTreeMap::<String, String>::deserialize(json!(password)).unwrap();
    format!("{:x}", Sha256::digest(serde_json::to_vec(&sorted).unwrap()))
}
impl Store {
    fn new() -> Self {
        Self {
            listen: Some(Listen::All),
            ..Self::default()
        }
    }
    fn network(&self) -> Listen {
        self.listen
            .clone()
            .or_else(|| self.interface.clone().map(Listen::single))
            .unwrap_or_default()
    }
    fn mask(&self, meta: &Value) -> Value {
        if self.rules.paused || Some(self.network()) != network_of(meta) {
            return json!({"devices":[],"password":null});
        }
        let devices: Vec<_> = self
            .rules
            .allowed()
            .iter()
            .map(|k| fingerprint(k))
            .collect();
        json!({"devices":devices,"password":self.password.as_ref().map(version)})
    }
    fn sync_mask(&self) -> Result<()> {
        if let Some(meta) = metadata()?.filter(mine) {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(service_file("allowed.json"))?;
            f.write_all(&serde_json::to_vec(&self.mask(&meta))?)?;
            f.sync_all()?;
        }
        Ok(())
    }
    fn authorized(&self, meta: &Value) -> (Vec<String>, bool) {
        let mask = self.mask(meta);
        let devices = meta["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| mask["devices"].as_array().is_some_and(|a| a.contains(v)))
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        (
            devices,
            mask["password"]
                .as_str()
                .is_some_and(|v| meta["password"] == format!("{:x}", Sha256::digest(v.as_bytes()))),
        )
    }

    fn read(file: &Path) -> Result<Self> {
        let f = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(file)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => return Err(e.into()),
        };
        ensure!(f.metadata()?.len() < 4 * 1024 * 1024);
        let mut s: Self = serde_json::from_reader(f)?;
        // Pre-multi-NIC profiles already carried an interface name.
        if s.listen.is_none()
            && s.interface.is_none()
            && (s.password.is_some() || !s.rules.devices.is_empty())
        {
            s.listen = Some(Listen::Pending);
        } else {
            s.listen = Some(s.network());
            if s.listen != Some(Listen::Pending) {
                s.network().validate()?;
            }
        }
        s.rules.validate()?;
        Ok(s)
    }
    fn save(&self, file: &Path) -> Result<()> {
        let parent = file.parent().context("配置目录不存在")?;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        tmp.write_all(&serde_json::to_vec(self)?)?;
        tmp.as_file().sync_all()?;
        if file == path()? {
            self.sync_mask()?;
        }
        tmp.persist(file)?;
        Ok(())
    }
    fn snapshot(&self) -> Value {
        let listen = self.network();
        let rows = adapters();
        let ips = listen.addresses(&rows);
        let meta = metadata().ok().flatten().filter(mine).unwrap_or_default();
        let relay = self.approved_relay(&meta).map(|host| host.address());
        let (_, password) = self.authorized(&meta);
        let devices = self.rules.devices.iter().map(|(key,name)| {
            json!({"id":fingerprint(key),"name":name,"suspended":self.rules.blocked.contains(key),"machine":meta["devices"].as_array().is_some_and(|a|a.contains(&json!(fingerprint(key))))})
        }).collect::<Vec<_>>();
        let desktop = super::desktop_state();
        json!({"devices":devices,"service":service_status(),"restricted":meta["restricted"],"relay":relay, "listen":listen,"adapters":rows,"listen_ips":ips,"machine_listen":network_of(&meta),
            "greeter":desktop.greeter, "x11":desktop.x11,
            "bound_ips":mini_core::network::routed_addresses(),
            "machine_password":if password {"current"} else if meta["password"].is_null() {"off"} else {"stale"},"ip":ips.first(),
            "trust_enabled":self.rules.trust,"paused":self.rules.paused,"password":self.password.is_some(),
            "enabled":!self.rules.paused && listen!=Listen::Pending && (self.password.is_some()||!self.rules.allowed().is_empty())})
    }
    fn approved_relay(&self, meta: &Value) -> Option<&mini_core::relay::Host> {
        crate::relay::approved(self.relay.as_ref(), meta["relay_hash"].as_str())
    }
    fn update(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Save {
                listen,
                enabled,
                trust,
                password,
                edits,
            } => {
                listen.validate_change(&self.network(), &adapters())?;
                self.interface = match &listen {
                    Listen::Selected { ids } if ids.len() == 1 => ids.first().cloned(),
                    _ => None,
                };
                self.listen = Some(listen);
                self.rules = self.rules.clone().edited(edits)?;
                if let Some(t) = trust {
                    self.rules.trust = t
                }
                if !enabled {
                    self.password = None
                } else if !password.is_empty() {
                    self.password = Some(PasswordFile::register(&password)?)
                } else {
                    ensure!(self.password.is_some(), "请设置长期密码")
                }
                if self.keys.is_none() && (enabled || self.rules.trust) {
                    self.keys = Some(Keys::new()?)
                }
            }
            Change::Device { id, action } => self.rules.edit(&id, action)?,
            Change::Reset => *self = Self::new(),
        }
        Ok(())
    }
}
fn modify(change: impl FnOnce(&mut Store) -> Result<()>) -> Result<()> {
    let _lock = STORE.lock().unwrap();
    let path = path()?;
    let mut s = Store::read(&path)?;
    change(&mut s)?;
    s.save(&path)
}
#[tauri::command]
pub fn access_status() -> Result<Value, String> {
    path()
        .and_then(|p| Store::read(&p))
        .map(|s| s.snapshot())
        .map_err(|_| "无法读取访问配置".into())
}
#[tauri::command]
pub async fn access_change(change: Change, edit_id: Option<u64>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = SESSION.try_lock().map_err(|_| "会话繁忙")?;
        let live = crate::host_session::check_edit(&guard, &change, edit_id)?;
        let _lock = STORE.lock().unwrap();
        let path = path().map_err(|_| "找不到配置目录")?;
        let mut s = if matches!(change, Change::Reset) {
            Store::new()
        } else {
            Store::read(&path).map_err(|_| "原配置损坏，未覆盖")?
        };
        s.update(change).map_err(|e| e.to_string())?;
        s.save(&path).map_err(|_| "无法保存权限设置")?;
        drop(_lock);
        crate::host_session::refresh(guard, live)?;
        Ok(s.snapshot())
    })
    .await
    .map_err(|_| "访问设置任务失败")?
}
pub fn check_request_source(request: &Value) -> Result<()> {
    if let Some(meta) = metadata()?.filter(mine) {
        let scope: mini_core::signaling::direct::ControlScope =
            serde_json::from_value(meta["scope"].clone())?;
        ensure!(
            scope.allows(serde_json::from_value(request["remote"].clone())?),
            "来源不在远控服务授权范围内"
        );
    }
    Ok(())
}

pub fn same_network(listen: &Listen) -> bool {
    path()
        .and_then(|p| Store::read(&p))
        .is_ok_and(|s| s.network() == *listen)
}
pub fn use_service(ip: Ipv4Addr) -> Result<bool> {
    let listen = Store::read(&path()?)?.network();
    ensure!(listen.current().contains(&ip), "当前网卡未启用远控监听");
    match service_status() {
        "absent" | "legacy" => Ok(false),
        "ready" => {
            ensure!(
                metadata()?.is_some_and(|m| network_of(&m) == Some(listen)),
                "请更新服务网卡"
            );
            Ok(true)
        }
        _ => anyhow::bail!("请检查服务状态和管理账户"),
    }
}
pub fn profile(
    selected: &[String],
    password: bool,
    restricted: bool,
    relay: Option<&str>,
) -> Result<Value> {
    let _lock = STORE.lock().unwrap();
    let s = Store::read(&path()?)?;
    let meta = metadata()?.filter(mine).unwrap_or_default();
    let relay = crate::relay::configure(s.approved_relay(&meta), relay, restricted)?;
    let listen = s.network();
    listen.validate()?;
    ensure!(!listen.current().is_empty(), "请先连接选中的网卡");
    let keys = s.keys.context("请先保存桌面访问设置")?;
    let permissions = if selected.is_empty() && !password {
        ensure!(
            !s.rules.paused && (s.password.is_some() || !s.rules.allowed().is_empty()),
            "请先保存访问方式"
        );
        Permissions::default()
    } else {
        s.rules.machine_subset(selected, password)?
    };
    ensure!(!password || s.password.is_some(), "请先设置长期密码");
    let identity = mini_core::identity::service_snapshot(&keys.public, &permissions.allowed())?;
    let scope = mini_core::signaling::direct::ControlScope::snapshot(restricted)?;
    Ok(json!({"action":"provision","listen":listen,"profile":{
        "permissions":permissions,"keys":keys,"identity":identity,
        "password":s.password.filter(|_|password),"scope":scope,"relay":relay
    }}))
}

pub fn relay_settings() -> Result<(mini_core::relay::Host, String)> {
    let s = Store::read(&path()?)?;
    let meta = metadata()?.filter(mine).context("请先安装远控服务")?;
    ensure!(!s.rules.paused, "远程访问已暂停");
    let host = s.approved_relay(&meta).context("请先更新中继配置")?.clone();
    Ok((host, s.keys.context("缺少本机密钥")?.public))
}

pub fn save_relay(relay: Option<mini_core::relay::Host>) -> Result<()> {
    let _lock = STORE.lock().unwrap();
    let file = path()?;
    let mut s = Store::read(&file)?;
    if s.relay.is_some() || relay.is_some() {
        s.relay = relay;
        s.save(&file)?;
    }
    Ok(())
}
pub fn check_enabled() -> Result<()> {
    ensure!(!Store::read(&path()?)?.rules.paused, "远控已暂停");
    Ok(())
}
pub fn policy(ip: Ipv4Addr) -> Result<Value> {
    let _lock = STORE.lock().unwrap();
    let path = path()?;
    let mut s = Store::read(&path)?;
    ensure!(s.network().current().contains(&ip) && !s.rules.paused);
    if s.keys.is_none() {
        s.keys = Some(Keys::new()?);
        s.save(&path)?;
    }
    let (scope, locked_methods) = effective_methods(&s)?;
    let meta = metadata()?.filter(mine).unwrap_or_default();
    let relay = s.approved_relay(&meta);
    Ok(
        json!({"listen":s.network(),"keys":s.keys,"permissions":s.rules,"password":s.password,"scope":scope,"locked_methods":locked_methods,"relay":relay}),
    )
}
pub fn desktop_update(serial: u64) -> Result<mini_core::host_policy::DesktopUpdate> {
    let _lock = STORE.lock().unwrap();
    let s = Store::read(&path()?)?;
    ensure!(!s.network().current().is_empty() && !s.rules.paused);
    let (_, locked_methods) = effective_methods(&s)?;
    Ok(mini_core::host_policy::DesktopUpdate {
        serial,
        permissions: s.rules,
        host: s.keys.context("缺少本机密钥")?.public,
        password: s.password,
        locked_methods: Some(locked_methods),
    })
}
fn effective_methods(
    s: &Store,
) -> Result<(mini_core::signaling::direct::ControlScope, Vec<String>)> {
    let mut scope = mini_core::signaling::direct::ControlScope::default();
    let mut locked_methods = Vec::new();
    if let Some(meta) = metadata()?.filter(mine) {
        scope = serde_json::from_value(meta["scope"].clone())?;
        scope.validate()?;
        let (selected, password) = s.authorized(&meta);
        if password {
            locked_methods.push("password".to_owned());
        }
        locked_methods.extend(
            s.rules
                .allowed()
                .into_iter()
                .filter(|key| selected.contains(&fingerprint(key))),
        );
    }
    Ok((scope, locked_methods))
}
pub fn pause(key: &str) -> Result<()> {
    modify(|s| {
        s.rules.suspend(key);
        Ok(())
    })
}
pub fn grant(key: &str, name: &str) -> Result<()> {
    ensure!(super::desktop_available());
    modify(|s| {
        ensure!(!s.network().current().is_empty());
        s.rules.grant(key, name)
    })
}
pub fn save_pause(paused: bool) -> Result<()> {
    crate::host_session::clear_retry();
    modify(|s| {
        s.rules.paused = paused;
        Ok(())
    })
}
#[tauri::command]
pub fn set_access_paused(paused: bool, edit_id: Option<u64>) -> Result<(), String> {
    crate::policy_edit::check(edit_id)?;
    let sessions = SESSION.try_lock().map_err(|_| "会话繁忙")?;
    if sessions.host.is_some() {
        return Err("请先结束被控会话".into());
    }
    save_pause(paused).map_err(|_| "保存访问设置失败".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_access_upgrade_keeps_credentials_private() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("access.json");
        let peer = Keys::new()?.public;
        let keys = Keys::new()?;
        let password = PasswordFile::register("test-only-password")?;
        let legacy = json!({"interface":"eth0","trust":true,"paused":false,"confirm":true,
            "devices":{(peer.clone()):"测试设备"},"blocked":[],"keys":keys,"password":password});
        fs::write(&file, legacy.to_string())?;
        let mut s = Store::read(&file)?;
        assert_eq!(s.network(), Listen::single("eth0".into()));
        assert_eq!(Store::default().network(), Listen::All);
        assert_eq!(network_of(&json!({"interface":"eth0"})), Some(s.network()));
        assert!(s.mask(&json!({"listen":{"mode":"all"}}))["devices"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(s.rules.allowed(), std::slice::from_ref(&peer));
        let host = mini_core::relay::Host::generate("192.0.2.8:47324".parse()?)?;
        let registration = host.code();
        let join = host.join().code();
        let meta = json!({"relay_hash": mini_core::relay::fingerprint(&host)});
        s.relay = Some(host);
        assert!(s.approved_relay(&meta).is_some());
        assert!(s.approved_relay(&json!({})).is_none());
        let status = s.snapshot();
        assert!(!status.to_string().contains(&registration));
        assert!(!status.to_string().contains(&join));
        assert_eq!(status["password"], true);
        assert!(status.get("keys").is_none());
        assert!(!status.to_string().contains(&peer));
        s.rules.suspend(&peer);
        s.save(&file)?;
        let saved: Value = serde_json::from_slice(&fs::read(&file)?)?;
        assert_eq!(saved["listen"], json!({"mode":"selected","ids":["eth0"]}));
        for field in ["keys", "password", "interface", "devices"] {
            assert_eq!(saved[field], legacy[field]);
        }
        let updated = Store::read(&file)?;
        assert!(updated.rules.allowed().is_empty());
        assert!(updated.approved_relay(&meta).unwrap().code() == registration);
        assert_eq!(fs::metadata(file)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }
}
