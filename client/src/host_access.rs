//! Local Windows inbound grants. Never import a controller's outbound bindings.
use super::access::dpapi;
use anyhow::{ensure, Context, Result};
use mini_core::access::{valid_key, Keys, PasswordFile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Write, net::Ipv4Addr, path::PathBuf, time::Instant};

#[derive(Serialize, Deserialize)]
struct Grant {
    name: String,
    paused: bool,
}
#[derive(Serialize, Deserialize)]
struct Store {
    keys: Keys,
    ip: Option<Ipv4Addr>,
    password: Option<PasswordFile>,
    confirm: bool,
    devices: BTreeMap<String, Grant>,
}
fn path() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("profile unavailable")?)
            .join("mini-remote")
            .join("host-access.bin"),
    )
}
fn fingerprint(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))[..16].to_owned()
}
impl Store {
    fn new() -> Result<Self> {
        Ok(Self {
            keys: Keys::new()?,
            ip: None,
            password: None,
            confirm: true,
            devices: BTreeMap::new(),
        })
    }
    fn load() -> Result<Self> {
        Self::read(&path()?)
    }
    fn read(source: &std::path::Path) -> Result<Self> {
        match fs::read(source) {
            Ok(data) => Ok(serde_json::from_slice(&dpapi(&data, false)?)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::new(),
            Err(e) => Err(e.into()),
        }
    }
    fn save(&self) -> Result<()> {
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
    fn snapshot(&self) -> Value {
        let devices: Vec<_> = self
            .devices
            .iter()
            .map(|(key, g)| json!({"name":g.name,"id":fingerprint(key),"suspended":g.paused}))
            .collect();
        json!({"ip":self.ip,"confirm":self.confirm,"password":self.password.is_some(),
    "enabled": self.ip.is_some()&&(self.password.is_some()||self.devices.values().any(|d|!d.paused)),
    "devices":devices})
    }
    fn update(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Save {
                ip,
                confirm,
                enabled,
                password,
            } => {
                ensure!(mini_core::desktop::local().addresses.contains(&ip));
                if !enabled {
                    self.password = None
                } else if !password.is_empty() {
                    self.password = Some(PasswordFile::register(&password)?)
                } else {
                    ensure!(self.password.is_some())
                }
                self.confirm = confirm;
                self.ip = Some(ip);
            }
            Change::Device { id, action } => {
                let matches: Vec<_> = self
                    .devices
                    .keys()
                    .filter(|k| fingerprint(k) == id)
                    .cloned()
                    .collect();
                ensure!(matches.len() == 1);
                let key = &matches[0];
                match action.as_str() {
                    "remove" => {
                        self.devices.remove(key);
                    }
                    "pause" | "resume" => {
                        self.devices.get_mut(key).unwrap().paused = action == "pause"
                    }
                    _ => anyhow::bail!("invalid action"),
                }
            }
            Change::Reset => *self = Self::new()?,
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Save {
        ip: Ipv4Addr,
        confirm: bool,
        enabled: bool,
        password: String,
    },
    Device {
        id: String,
        action: String,
    },
    Reset,
}
#[tauri::command]
pub fn access_status() -> Result<Value, String> {
    Store::load()
        .map(|s| s.snapshot())
        .map_err(|_| "无法读取本机访问设置，已停用长期访问".into())
}
#[tauri::command]
pub async fn access_change(change: Change) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = super::SESSION.try_lock().map_err(|_| "会话繁忙")?;
        if guard.host.is_some() {
            return Err("请先停止被控或配对".to_owned());
        }
        let mut s = Store::load().map_err(|_| "本机访问配置损坏，未覆盖原文件")?;
        s.update(change)
            .map_err(|_| "请确认网卡、设备和密码（6 至 128 个字符）")?;
        s.save().map_err(|_| "无法保存本机访问设置")?;
        Ok(s.snapshot())
    })
    .await
    .map_err(|_| "设置任务失败")?
}
pub fn policy(ip: Ipv4Addr, standby: bool) -> Result<Value> {
    let s = Store::load().context("无法读取被控配置")?;
    if standby {
        ensure!(s.ip == Some(ip), "网卡不匹配")
    }
    if !path()?.exists() {
        s.save()?;
    }
    let allowed: Vec<_> = s
        .devices
        .iter()
        .filter(|(_, g)| !g.paused && standby)
        .map(|(k, _)| k)
        .collect();
    ensure!(
        !standby || !allowed.is_empty() || s.password.is_some(),
        "未开启长期访问"
    );
    Ok(
        json!({"keys":s.keys,"allowed":allowed,"confirm":!standby||s.confirm,"password":if standby{s.password}else{None}}),
    )
}
pub fn pause(key: &str) -> Result<()> {
    let mut s = Store::load()?;
    if let Some(g) = s.devices.get_mut(key) {
        g.paused = true;
        s.save()?
    }
    Ok(())
}
pub struct Pending {
    pub id: u64,
    pub ip: Ipv4Addr,
    at: Instant,
    key: String,
    name: String,
    legacy: bool,
}
impl Pending {
    pub fn parse(line: &str, ip: Ipv4Addr) -> Option<Self> {
        let a: Vec<_> = line.split_whitespace().collect();
        if a.len() != 6
            || !matches!(a[1], "bind" | "bind_code" | "bind_password")
            || !valid_key(a[3])
        {
            return None;
        }
        Some(Self {
            id: a[5].parse().ok()?,
            ip,
            at: Instant::now(),
            key: a[3].into(),
            name: a[4].into(),
            legacy: a[1] == "bind",
        })
    }
    pub fn approve(&self, trust: bool) -> Result<&'static str> {
        ensure!(self.at.elapsed().as_secs() < 44 && mini_host::desktop_available());
        if !trust {
            ensure!(!self.legacy);
            return Ok("YES");
        }
        let mut s = Store::load()?;
        s.devices.insert(
            self.key.clone(),
            Grant {
                name: self.name.clone(),
                paused: false,
            },
        );
        s.ip = Some(self.ip);
        s.save()?;
        Ok(if self.legacy { "YES" } else { "TRUST" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_storage_survives_restart_and_reset_invalidates_identity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("policy");
        let mut store = Store::read(&path)?;
        let initial = store.keys.public.clone();
        store.password = Some(PasswordFile::register("example-access-password")?);
        store.ip = Some(Ipv4Addr::LOCALHOST);
        store.write(&path)?;
        let bytes = fs::read(&path)?;
        assert!(!String::from_utf8_lossy(&bytes).contains(&initial));
        let mut loaded = Store::read(&path)?;
        assert!(loaded.password.is_some());
        assert_eq!(loaded.keys.public, initial);
        assert!(!loaded.snapshot().to_string().contains("record"));
        loaded.update(Change::Reset)?;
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
        assert_eq!(store.snapshot()["enabled"], false);
        assert!(store.confirm);
        let key = Keys::new()?.public;
        store.ip = Some(Ipv4Addr::LOCALHOST);
        store.devices.insert(
            key.clone(),
            Grant {
                name: "test".into(),
                paused: false,
            },
        );
        assert!(!store.snapshot().to_string().contains(&key));
        for (action, enabled) in [("pause", false), ("resume", true), ("remove", false)] {
            store.update(Change::Device {
                id: fingerprint(&key),
                action: action.into(),
            })?;
            assert_eq!(store.snapshot()["enabled"], enabled);
        }
        assert!(store.devices.is_empty());
        Ok(())
    }
}
