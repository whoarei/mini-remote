//! Provision the independent LocalService listener. This process never handles
//! Windows logon credentials. The SCM entry runs before WebView initialization.
use anyhow::{ensure, Context, Result};
use mini_core::{
    access::Keys,
    host_policy::{fingerprint, Permissions},
    storage::crypto::dpapi,
};
use mini_host::system::PolicySource;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    io::Write,
    net::Ipv4Addr,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
    sync::OnceLock,
    time::Duration,
};
use winreg::{
    enums::{KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY},
    HKLM,
};

const SERVICE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/MiniRemoteSession.exe"));
const VAULT: &str = r"SYSTEM\CurrentControlSet\Services\MiniRemoteAccess\Vault";
const RULES: &str = r"SYSTEM\CurrentControlSet\Services\MiniRemoteAccess\Rules";
extern "C" {
    fn win_service_status(hash: *const u16) -> i32;
    fn win_service_setup(path: *const u16, args: *const u16) -> i32;
    fn win_network_dispatch(run: extern "C" fn() -> i32) -> i32;
    fn win_network_live() -> bool;
    fn win_network_ready() -> bool;
    fn win_request_pending() -> bool;
    fn win_reserve_request() -> *mut std::ffi::c_void;
    fn win_release_request(handle: *mut std::ffi::c_void);
}
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn digest() -> Result<&'static str> {
    static HASH: OnceLock<String> = OnceLock::new();
    if let Some(value) = HASH.get() {
        return Ok(value);
    }
    let mut file = fs::File::open(std::env::current_exe()?)?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(HASH.get_or_init(|| format!("{:x}", hash.finalize())))
}
pub fn status() -> &'static str {
    let Ok(hash) = digest() else { return "unknown" };
    match unsafe { win_service_status(wide(hash).as_ptr()) } {
        0 => "absent",
        1 => "ready",
        2 => "stopped",
        3 => "other_user",
        4 => "outdated",
        _ => "unknown",
    }
}
#[tauri::command]
pub async fn windows_service_status() -> Result<&'static str, String> {
    tauri::async_runtime::spawn_blocking(status)
        .await
        .map_err(|_| "无法读取无人值守服务".into())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mask {
    host: String,
    ip: Option<Ipv4Addr>,
    allow: BTreeSet<String>,
}
impl Mask {
    fn restrict(&self, host: &str, ip: Ipv4Addr, approved: &BTreeSet<String>) -> BTreeSet<String> {
        if self.host != host || self.ip != Some(ip) {
            return BTreeSet::new();
        }
        approved.intersection(&self.allow).cloned().collect()
    }
}
fn save_mask(mask: &Mask) -> Result<()> {
    HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?
        .set_value("Allowed", &serde_json::to_string(mask)?)?;
    Ok(())
}
pub fn approved() -> BTreeSet<String> {
    let Ok(key) = HKLM.open_subkey_with_flags(RULES, KEY_QUERY_VALUE) else {
        return BTreeSet::new();
    };
    let raw: String = key.get_value("Approved").unwrap_or_default();
    raw.split(',')
        .filter(|id| id.len() == 16)
        .map(str::to_owned)
        .collect()
}
pub fn suspended(peer: &str) -> bool {
    HKLM.open_subkey_with_flags(RULES, KEY_QUERY_VALUE)
        .and_then(|key| key.get_value::<u32, _>(format!("Paused-{}", fingerprint(peer))))
        .is_ok_and(|flag| flag == 1)
}
pub fn sync_grants(host: &str, ip: Option<Ipv4Addr>, rules: &Permissions) -> Result<()> {
    if matches!(status(), "ready" | "stopped" | "outdated") {
        let mask = Mask {
            host: host.to_string(),
            ip,
            allow: rules.allowed().into_iter().collect(),
        };
        save_mask(&mask)?;
        let key = HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?;
        for peer in &mask.allow {
            let _ = key.delete_value(format!("Paused-{}", fingerprint(peer)));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    ip: Ipv4Addr,
    name: String,
    keys: Keys,
    grants: Permissions,
    identity: serde_json::Value,
}
struct Gate {
    host: String,
    ip: Ipv4Addr,
    approved: BTreeSet<String>,
}
impl PolicySource for Gate {
    fn live(&self) -> bool {
        unsafe { win_network_live() }
    }
    fn yielding(&self) -> bool {
        unsafe { win_request_pending() }
    }
    fn permitted(&self) -> Result<BTreeSet<String>> {
        let raw: String = HKLM
            .open_subkey_with_flags(RULES, KEY_QUERY_VALUE)?
            .get_value("Allowed")?;
        let mut allowed = if raw == "*" {
            self.approved.clone()
        } else {
            let mask: Mask = serde_json::from_str(&raw)?;
            mask.restrict(&self.host, self.ip, &self.approved)
        };
        allowed.retain(|key| !suspended(key));
        Ok(allowed)
    }
    fn suspend(&self, key: &str) -> Result<()> {
        HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?
            .set_value(format!("Paused-{}", fingerprint(key)), &1u32)?;
        Ok(())
    }
}
fn serve() -> Result<()> {
    let data = HKLM
        .open_subkey_with_flags(VAULT, KEY_QUERY_VALUE)?
        .get_raw_value("Profile")?;
    ensure!(data.vtype == REG_BINARY && data.bytes.len() <= 2 * 1024 * 1024);
    let profile: Profile = serde_json::from_slice(&dpapi(&data.bytes, false)?)?;
    mini_core::identity::use_service_snapshot(profile.identity)?;
    mini_core::device_name::set_service_name(profile.name)?;
    let gate = Gate {
        ip: profile.ip,
        host: profile.keys.public.clone(),
        approved: profile.grants.allowed().into_iter().collect(),
    };
    let approved = gate
        .approved
        .iter()
        .map(|k| fingerprint(k))
        .collect::<Vec<_>>()
        .join(",");
    HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?
        .set_value("Approved", &approved)?;
    mini_core::telemetry::init("service");
    ensure!(unsafe { win_network_ready() });
    mini_host::system::run(profile.ip, profile.keys, profile.grants, &gate)
}
extern "C" fn network_main() -> i32 {
    match std::panic::catch_unwind(serve) {
        Ok(Ok(())) => 0,
        _ => 1,
    }
}
pub fn dispatch() -> i32 {
    unsafe { win_network_dispatch(network_main) }
}

// A locally approved control request can borrow the normal control port. A crash
// closes the kernel handle, returning ownership to the service automatically.
pub struct RequestLease(*mut std::ffi::c_void);
impl Drop for RequestLease {
    fn drop(&mut self) {
        unsafe { win_release_request(self.0) }
    }
}
pub fn reserve_request_port(ip: Ipv4Addr) -> Result<Option<RequestLease>> {
    if !matches!(status(), "ready" | "outdated") {
        return Ok(None);
    }
    let handle = unsafe { win_reserve_request() };
    ensure!(!handle.is_null(), "无法申请本次控制端口");
    let lease = RequestLease(handle);
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(60));
        if std::net::TcpListener::bind((ip, 47321)).is_ok() {
            return Ok(Some(lease));
        }
    }
    anyhow::bail!("无人值守连接中，请先断开控制")
}

fn stage(path: &Path, bytes: &[u8]) -> Result<fs::File> {
    let mut out = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?;
    out.write_all(bytes)?;
    out.sync_all()?;
    drop(out);
    let guard = fs::OpenOptions::new().read(true).share_mode(1).open(path)?;
    ensure!(guard.metadata()?.len() == bytes.len() as u64 && fs::read(path)? == bytes);
    Ok(guard)
}
fn setup(grants: Option<&[String]>) -> Result<i32> {
    let dir = tempfile::Builder::new()
        .prefix("mini-remote-setup-")
        .tempdir()?;
    let path = dir.path().join("MiniRemoteSession.exe");
    let mut guards = vec![stage(&path, SERVICE)?];
    let args = if let Some(grants) = grants {
        let profile = crate::host_access::machine_profile(grants)?;
        let encrypted = dpapi(&serde_json::to_vec(&profile)?, true)?;
        let exe = std::env::current_exe()?;
        let dll = exe.with_file_name("datachannel.dll");
        guards.push(stage(&dir.path().join("policy.bin"), &encrypted)?);
        guards.push(stage(&dir.path().join("access.bin"), &fs::read(&exe)?)?);
        guards.push(stage(
            &dir.path().join("channel.bin"),
            &fs::read(dll).context("缺少 datachannel.dll")?,
        )?);
        format!("--install {} {:x}", digest()?, Sha256::digest(&encrypted))
    } else {
        "--remove".into()
    };
    Ok(unsafe { win_service_setup(wide(&path).as_ptr(), wide(args).as_ptr()) })
}
pub fn remove_for_uninstall() -> bool {
    match status() {
        "ready" | "stopped" | "outdated" => matches!(setup(None), Ok(0)),
        "absent" | "other_user" => true,
        _ => false,
    }
}
#[tauri::command]
pub async fn windows_service_manage(
    install: bool,
    devices: Vec<String>,
) -> Result<&'static str, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = crate::SESSION.try_lock().map_err(|_| "请稍后重试")?;
        if !guard.idle() || !mini_host::desktop_available() {
            return Err("请先解锁本机并结束远控会话".to_owned());
        }
        if install && status() != "absent" {
            return Err("请先卸载原有服务".into());
        }
        let args = install.then_some(devices.as_slice());
        match setup(args).map_err(|e| e.to_string())? {
            0 => Ok(status()),
            -2 => Err("已取消管理员授权".into()),
            3 => Err("无法创建服务目录，请检查是否已安装或有旧版残留".into()),
            4 => Err("安装文件校验失败，请使用同一安装包中的程序和组件".into()),
            9 => Err("请使用当前 Windows 账户确认管理员授权".into()),
            8 => Err("服务已移除，请检查 Program Files 下的 MiniRemoteSession 目录".into()),
            10 => Err("未能配置专用网络防火墙规则，已取消安装".into()),
            11 => Err("控制台进程未就绪，已取消安装。请检查本机显示器和 Windows 服务日志".into()),
            code => Err(format!(
                "无人值守服务操作失败（{code}），请检查管理员权限和系统事件日志"
            )),
        }
    })
    .await
    .map_err(|_| "服务管理任务失败")?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_settings_cannot_expand_machine_access() {
        let ip = Ipv4Addr::new(192, 168, 0, 8);
        let mut mask = Mask {
            host: "host".into(),
            ip: Some(ip),
            allow: BTreeSet::from(["first".into(), "later".into()]),
        };
        let approved = BTreeSet::from(["first".into(), "removed".into()]);
        assert_eq!(
            mask.restrict("host", ip, &approved),
            BTreeSet::from(["first".into()])
        );
        assert!(mask.restrict("other", ip, &approved).is_empty());
        assert!(mask
            .restrict("host", Ipv4Addr::LOCALHOST, &approved)
            .is_empty());
        mask.allow.clear();
        assert!(mask.restrict("host", ip, &approved).is_empty());
        assert!(SERVICE.starts_with(b"MZ"));
        assert_eq!(digest().unwrap().len(), 64);
        assert!(matches!(
            status(),
            "absent" | "ready" | "stopped" | "other_user" | "outdated"
        ));
    }
}
