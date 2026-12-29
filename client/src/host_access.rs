//! Local Windows inbound grants. Never import a controller's outbound bindings.
use super::{access::dpapi, policy_edit::Change};
use anyhow::{ensure, Context, Result};
#[cfg(test)]
use mini_core::host_policy::DeviceAction;
use mini_core::{
    access::{Keys, PasswordFile},
    host_policy::{fingerprint, Permissions},
    network::{adapters, Listen},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io::Write, net::Ipv4Addr, path::PathBuf};

#[derive(Serialize, Deserialize)]
struct Grant {
    name: String,
    paused: bool,
}
#[derive(Serialize, Deserialize)]
struct Store {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<mini_core::relay::Host>,
    keys: Keys,
    // Only present in legacy profiles. Explicit changes discard this rollback hint.
    ip: Option<Ipv4Addr>,
    #[serde(default)]
    listen: Option<Listen>,
    password: Option<PasswordFile>,
    // Preserve the old preference for rollback only. Never sent to the worker.
    confirm: bool,
    #[serde(default)]
    paused: bool,
    // Pre-existing Windows profiles implicitly enabled saved device grants.
    #[serde(default = "legacy_trust")]
    trust: bool,
    devices: BTreeMap<String, Grant>,
}
fn legacy_trust() -> bool {
    true
}

fn path() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("profile unavailable")?)
            .join("mini-remote")
            .join("host-access.bin"),
    )
}
impl Store {
    fn new() -> Result<Self> {
        Ok(Self {
            relay: None,
            keys: Keys::new()?,
            ip: None,
            listen: Some(Listen::All),
            password: None,
            confirm: true,
            paused: false,
            trust: false,
            devices: BTreeMap::new(),
        })
    }
    fn load() -> Result<Self> {
        static MIGRATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = MIGRATION.lock().unwrap();
        let file = path()?;
        let mut store = Self::read(&file)?;
        if store.listen.is_none() {
            // Only migrate once. A recycled old IP on another adapter must
            // not silently change an unresolved selection on a later load.
            store.migrate(&adapters());
            store.write(&file)?;
        }
        drop(lock);
        for (key, grant) in &mut store.devices {
            grant.paused |= crate::session_service::suspended(key);
        }
        Ok(store)
    }
    fn read(source: &std::path::Path) -> Result<Self> {
        match fs::read(source) {
            Ok(data) => {
                let store: Self = serde_json::from_slice(&dpapi(&data, false)?)?;
                store.permissions().validate()?;
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::new(),
            Err(e) => Err(e.into()),
        }
    }
    fn migrate(&mut self, rows: &[mini_core::network::Adapter]) {
        if self.listen.is_none() {
            self.listen = Some(match self.ip {
                Some(ip) => Listen::migrate(ip, rows),
                None if self.password.is_some() || !self.devices.is_empty() => Listen::Pending,
                None => Listen::All,
            });
        }
    }
    fn network(&self) -> Listen {
        self.listen.clone().unwrap_or(Listen::Pending)
    }
    fn save(&self) -> Result<()> {
        crate::session_service::sync_grants(
            &self.keys.public,
            self.network(),
            &self.permissions(),
            self.password.as_ref(),
        )?;
        self.write(&path()?)
    }
    fn write(&self, dest: &std::path::Path) -> Result<()> {
        let dir = dest.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&dpapi(&serde_json::to_vec(self)?, true)?)?;
        file.as_file().sync_all()?;
        file.persist(dest)?;
        Ok(())
    }
    fn permissions(&self) -> Permissions {
        Permissions {
            paused: self.paused,
            trust: self.trust,
            devices: self
                .devices
                .iter()
                .map(|(k, g)| (k.clone(), g.name.clone()))
                .collect(),
            blocked: self
                .devices
                .iter()
                .filter(|(_, g)| g.paused)
                .map(|(k, _)| k.clone())
                .collect(),
        }
    }

    fn apply(&mut self, rules: Permissions) {
        self.trust = rules.trust;
        self.devices = rules
            .devices
            .into_iter()
            .map(|(key, name)| {
                let paused = rules.blocked.contains(&key);
                (key, Grant { name, paused })
            })
            .collect();
    }

    fn snapshot(&self) -> Value {
        let relay = self.approved_relay().map(|host| host.address());
        let approved = crate::session_service::approved();
        let devices: Vec<_> = self
            .devices
            .iter()
            .map(|(key, g)| json!({"name":g.name,"id":fingerprint(key),"suspended":g.paused,"machine":approved.contains(&fingerprint(key))}))
            .collect();
        extern "C" {
            fn win_session_protocol() -> i32;
        }
        let protocol = unsafe { win_session_protocol() };
        let service = crate::session_service::status();
        let (machine_password, machine_ip) =
            crate::session_service::provisioned(self.password.as_ref());
        let listen = self.network();
        let rows = adapters();
        let ips = listen.addresses(&rows);
        let machine_listen = crate::session_service::approved_network();
        let bound = (service == "ready")
            .then(crate::session_service::listening)
            .flatten();
        json!({
            "listen":listen,"adapters":rows,"listen_ips":ips,"machine_listen":machine_listen,"bound_ips":bound,
            "session_protocol": protocol,
            "service": service,"restricted":crate::session_service::restricted(), "relay":relay,
            "machine_password":machine_password, "machine_ip":machine_ip,
            "ip":ips.first(),"password":self.password.is_some(),
            "paused":self.paused,"trust_enabled":self.trust,
            "enabled": !self.paused && listen != Listen::Pending &&
                (self.password.is_some() || !self.permissions().allowed().is_empty()),
            "devices":devices
        })
    }
    fn approved_relay(&self) -> Option<&mini_core::relay::Host> {
        crate::relay::approved(
            self.relay.as_ref(),
            crate::session_service::approved_relay().as_deref(),
        )
    }
    fn update(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Save {
                listen,
                enabled,
                trust,
                edits,
                password,
            } => {
                listen.validate_change(&self.network(), &adapters())?;
                self.apply(self.permissions().edited(edits)?);
                if !enabled {
                    self.password = None
                } else if !password.is_empty() {
                    self.password = Some(PasswordFile::register(&password)?)
                } else {
                    ensure!(self.password.is_some())
                }
                if let Some(trust) = trust {
                    self.trust = trust;
                }
                self.listen = Some(listen);
                self.ip = None;
            }
            Change::Device { id, action } => {
                let mut rules = self.permissions();
                rules.edit(&id, action)?;
                self.apply(rules);
            }
            Change::Reset => *self = Self::new()?,
        }
        Ok(())
    }
}

pub fn machine_profile(
    selected: &[String],
    password: bool,
    restricted: bool,
    relay: Option<&str>,
) -> Result<crate::session_service::Profile> {
    let store = Store::load()?;
    let relay = crate::relay::configure(store.approved_relay(), relay, restricted)?;
    let listen = store.network();
    listen.validate()?;
    let local = mini_core::desktop::local();
    ensure!(!listen.current().is_empty(), "请先连接选中的网卡");
    let rules = if selected.is_empty() && !password {
        ensure!(
            !store.paused
                && (store.password.is_some() || !store.permissions().allowed().is_empty()),
            "请先保存访问方式"
        );
        Permissions::default()
    } else {
        machine_permissions(&store, selected, password)?
    };
    let identity = mini_core::identity::service_snapshot(&store.keys.public, &rules.allowed())
        .context("无法准备设备身份，请检查本机身份和所选设备")?;
    Ok(crate::session_service::Profile {
        relay,
        scope: mini_core::signaling::direct::ControlScope::snapshot(restricted)?,
        ip: None,
        listen: Some(listen),
        name: local.name,
        keys: store.keys,
        grants: rules,
        identity,
        password: if password { store.password } else { None },
    })
}

pub fn relay_settings() -> Result<(mini_core::relay::Host, String)> {
    let store = Store::load()?;
    ensure!(!store.paused, "远程访问已暂停");
    let host = store.approved_relay().context("请先更新中继配置")?.clone();
    Ok((host, store.keys.public))
}

pub fn save_relay(relay: Option<mini_core::relay::Host>) -> Result<()> {
    let mut store = Store::load()?;
    if store.relay.is_some() || relay.is_some() {
        store.relay = relay;
        store.write(&path()?)?;
    }
    Ok(())
}

fn machine_permissions(store: &Store, selected: &[String], password: bool) -> Result<Permissions> {
    ensure!(!store.paused, "请先恢复远程访问");
    ensure!(
        !password || store.password.is_some(),
        "请先启用并保存长期密码"
    );
    store.permissions().machine_subset(selected, password)
}

#[tauri::command]
pub fn access_status() -> Result<Value, String> {
    Store::load()
        .map(|s| s.snapshot())
        .map_err(|_| "无法读取本机访问设置，已停用长期访问".into())
}
#[tauri::command]
pub async fn access_change(change: Change, edit_id: Option<u64>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = super::SESSION.try_lock().map_err(|_| "会话繁忙")?;
        let live = crate::host_session::check_edit(&guard, &change, edit_id)?;
        let s = if matches!(change, Change::Reset) {
            Store::new().map_err(|_| "无法重置访问配置")?
        } else {
            let mut s = Store::load().map_err(|_| "本机访问配置损坏，未覆盖原文件")?;
            s.update(change)
                .map_err(|_| "请确认网卡、设备和密码（6 至 128 个字符）")?;
            s
        };
        s.save().map_err(|_| "无法保存本机访问设置")?;
        crate::host_session::refresh(guard, live)?;
        Ok(s.snapshot())
    })
    .await
    .map_err(|_| "设置任务失败")?
}
pub fn same_network(listen: &Listen) -> bool {
    Store::load().is_ok_and(|s| s.network() == *listen)
}
pub fn use_service(ip: Ipv4Addr) -> Result<bool> {
    let listen = Store::load()?.network();
    ensure!(listen.current().contains(&ip), "当前网卡未启用远控监听");
    match crate::session_service::status() {
        "absent" | "residual" => Ok(false),
        "ready" => {
            ensure!(
                crate::session_service::approved_network().as_ref() == Some(&listen),
                "请先更新远控服务的监听网卡"
            );
            Ok(true)
        }
        _ => anyhow::bail!("请检查远控服务的状态、版本和管理账户"),
    }
}

pub fn check_enabled() -> Result<()> {
    ensure!(
        !Store::load().context("无法读取被控配置")?.paused,
        "远程访问已暂停"
    );
    Ok(())
}

pub fn desktop_update(serial: u64) -> Result<mini_core::host_policy::DesktopUpdate> {
    let s = Store::load()?;
    ensure!(!s.network().current().is_empty() && !s.paused);
    Ok(mini_core::host_policy::DesktopUpdate {
        serial,
        permissions: s.permissions(),
        host: s.keys.public,
        password: s.password,
        locked_methods: None,
    })
}
pub fn policy(ip: Ipv4Addr) -> Result<Value> {
    let s = Store::load().context("无法读取被控配置")?;
    ensure!(s.network().current().contains(&ip), "网卡不匹配");
    if !path()?.exists() {
        s.save()?;
    }
    ensure!(!s.paused, "远程访问已暂停");
    let permissions = s.permissions();
    ensure!(
        !permissions.allowed().is_empty() || s.password.is_some(),
        "未开启长期访问"
    );
    Ok(json!({
        "keys":s.keys,"permissions":permissions,
        "password":s.password
    }))
}

pub fn pause(key: &str) -> Result<()> {
    let mut s = Store::load()?;
    let mut rules = s.permissions();
    if rules.suspend(key) {
        s.apply(rules);
        s.save()?;
    }
    Ok(())
}

pub fn grant(key: &str, name: &str) -> Result<()> {
    ensure!(mini_host::desktop_available());
    let mut s = Store::load()?;
    let mut rules = s.permissions();
    rules.grant(key, name)?;
    s.apply(rules);
    ensure!(!s.network().current().is_empty());
    s.save()
}

pub fn save_pause(paused: bool) -> Result<()> {
    crate::host_session::clear_retry();
    let mut s = Store::load()?;
    if s.paused != paused {
        s.paused = paused;
        s.save()?;
    }
    Ok(())
}

#[tauri::command]
pub fn set_access_paused(paused: bool, edit_id: Option<u64>) -> Result<(), String> {
    crate::policy_edit::check(edit_id)?;
    let guard = super::SESSION.try_lock().map_err(|_| "会话繁忙")?;
    if guard.host.is_some() {
        return Err("请先结束当前被控会话".into());
    }
    save_pause(paused).map_err(|_| "无法保存暂停状态".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "opt-in upgrade rehearsal on a temporary profile copy"]
    fn upgrade_copied_profile() -> Result<()> {
        if std::env::var_os("MINI_REHEARSAL_CHILD").is_none() {
            let tmp = tempfile::tempdir()?;
            let dir = tmp.path().join("mini-remote");
            let src = mini_core::desktop::config_dir()?;
            fs::create_dir_all(dir.join("trusted"))?;
            let mut files = vec![
                "device-name".into(),
                "host-access.bin".into(),
                "viewer.json".into(),
                "main-window.json".into(),
            ];
            for f in fs::read_dir(src.join("trusted"))? {
                let f = f?;
                if f.file_type()?.is_file()
                    && mini_core::access::valid_key(&f.file_name().to_string_lossy())
                {
                    files.push(std::path::Path::new("trusted").join(f.file_name()));
                }
            }
            for f in &files {
                fs::copy(src.join(f), dir.join(f))?;
            }
            let status = std::process::Command::new(std::env::current_exe()?)
                .args(["--ignored", "upgrade_copied_profile"])
                .env("LOCALAPPDATA", tmp.path())
                .env("MINI_REHEARSAL_CHILD", "1")
                .status()?;
            ensure!(status.success() && dir.join("data/mini-remote.db").exists());
            for f in files {
                ensure!(fs::read(src.join(&f))? == fs::read(dir.join(f))?);
            }
            return Ok(());
        }
        let before = Store::load()?.snapshot();
        let mut owner = None;
        let bindings = super::super::access::rows(vec![]);
        ensure!(!bindings.is_empty());
        for _ in 0..2 {
            mini_core::storage::initialize()?;
            let current = mini_core::identity::current()?;
            ensure!(owner.get_or_insert(current.clone()) == &current);
            ensure!(Store::load()?.snapshot() == before);
            ensure!(super::super::access::rows(vec![]).len() == bindings.len());
        }
        Ok(())
    }
    #[test]
    fn existing_profiles_keep_explicit_consent_and_device_suspensions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profile");
        let key = Keys::new()?.public;
        let old = json!({
            "keys":Keys::new()?, "ip":"192.168.1.22","confirm":false,
            "password":null, "devices":{(key.clone()):{"name":"old","paused":true}}
        });
        fs::write(&path, dpapi(&serde_json::to_vec(&old)?, true)?)?;
        let mut store = Store::read(&path)?;
        let rows = [mini_core::network::Adapter {
            id: "nic-a".into(),
            name: "Ethernet".into(),
            addresses: std::collections::BTreeSet::from([store.ip.unwrap()]),
        }];
        let mut unmatched = Store::read(&path)?;
        unmatched.migrate(&[]);
        unmatched.migrate(&rows);
        assert_eq!(unmatched.network(), Listen::Pending);
        store.migrate(&rows);
        assert_eq!(store.network(), Listen::single("nic-a".into()));
        assert!(!store.confirm && store.trust && !store.paused);
        assert!(store.permissions().allowed().is_empty());
        store.update(Change::Device {
            id: fingerprint(&key),
            action: DeviceAction::Resume,
        })?;
        assert_eq!(store.permissions().allowed(), vec![key]);
        store.paused = true;
        store.write(&path)?;
        let restored = Store::read(&path)?;
        assert_eq!(restored.network(), Listen::single("nic-a".into()));
        assert!(
            restored.paused && !restored.confirm && restored.permissions().allowed().is_empty()
        );
        Ok(())
    }
    #[test]
    fn encrypted_storage_survives_restart_and_reset_invalidates_identity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("policy");
        let mut store = Store::read(&path)?;
        let initial = store.keys.public.clone();
        store.password = Some(PasswordFile::register("example-access-password")?);
        let relay = mini_core::relay::Host::generate("192.0.2.8:47324".parse()?)?;
        let registration = relay.code();
        let join = relay.join().code();
        store.relay = Some(relay);
        store.ip = Some(Ipv4Addr::LOCALHOST);
        store.write(&path)?;
        let bytes = fs::read(&path)?;
        assert!(!String::from_utf8_lossy(&bytes).contains(&initial));
        assert!(!String::from_utf8_lossy(&bytes).contains(&registration));
        let mut loaded = Store::read(&path)?;
        assert!(loaded.relay.as_ref().unwrap().code() == registration);
        let status = loaded.snapshot().to_string();
        assert!(!status.contains(&registration) && !status.contains(&join));
        assert!(loaded.password.is_some());
        assert_eq!(loaded.keys.public, initial);
        assert!(!loaded.snapshot().to_string().contains("record"));
        loaded.update(Change::Reset)?;
        assert!(loaded.relay.is_none());
        loaded.write(&path)?;
        let reset = Store::read(&path)?;
        assert_ne!(reset.keys.public, initial);
        assert_eq!(reset.snapshot()["enabled"], false);
        fs::write(&path, b"corrupt")?;
        assert!(Store::read(&path).is_err());
        Ok(())
    }
    #[test]
    fn default_off_and_grants_redacted() -> Result<()> {
        let mut store = Store::new()?;
        assert_eq!(store.network(), Listen::All);
        assert_eq!(store.snapshot()["enabled"], false);
        assert!(store.snapshot().get("confirm").is_none());
        let key = Keys::new()?.public;
        store.ip = Some(Ipv4Addr::LOCALHOST);
        let mut rules = store.permissions();
        rules.grant(&key, "test")?;
        store.apply(rules);
        assert!(!store.snapshot().to_string().contains(&key));
        for (action, enabled) in [
            (DeviceAction::Pause, false),
            (DeviceAction::Resume, true),
            (DeviceAction::Remove, false),
        ] {
            store.update(Change::Device {
                id: fingerprint(&key),
                action,
            })?;
            assert_eq!(store.snapshot()["enabled"], enabled);
        }
        assert!(store.devices.is_empty());
        Ok(())
    }

    #[test]
    fn machine_requires_an_explicit_enabled_method() -> Result<()> {
        let mut store = Store::new()?;
        assert!(machine_permissions(&store, &[], false).is_err());
        assert!(machine_permissions(&store, &[], true).is_err());
        store.password = Some(PasswordFile::register("example-password")?);
        assert!(machine_permissions(&store, &[], false).is_err());
        assert!(machine_permissions(&store, &[], true)?.allowed().is_empty());
        let key = Keys::new()?.public;
        let mut rules = store.permissions();
        rules.grant(&key, "Office")?;
        store.apply(rules);
        let selected = [fingerprint(&key)];
        for password in [false, true] {
            assert_eq!(
                machine_permissions(&store, &selected, password)?.allowed(),
                vec![key.clone()]
            );
        }
        assert!(machine_permissions(&store, &[], true)?.devices.is_empty());
        assert!(
            machine_permissions(&store, &[fingerprint(&key), fingerprint(&key)], true).is_err()
        );
        store.devices.get_mut(&key).unwrap().paused = true;
        assert!(machine_permissions(&store, &selected, true).is_err());
        store.paused = true;
        assert!(machine_permissions(&store, &[], true).is_err());
        Ok(())
    }
}
