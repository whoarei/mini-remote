//! Provision the independent LocalService listener. This process never handles
//! Windows logon credentials. The SCM entry runs before WebView initialization.
use anyhow::{ensure, Context, Result};
use mini_core::{
    access::{Keys, PasswordFile},
    host_policy::{fingerprint, Permissions},
    storage::crypto::dpapi,
};
use mini_host::system::{MachineAccess, PolicySource};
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

// Match the randomized OPAQUE registration, never the user's password.
// Registering even the same text again requires a new administrator approval.
fn password_version(password: &PasswordFile) -> String {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, password).expect("serialize password registration");
    format!("{:x}", hash.finalize())
}

// Publish only a comparison hint. It cannot be used as the current
// registration version in Allowed after the password has been changed.
fn password_hint(version: &str) -> String {
    format!("{:x}", Sha256::digest(version.as_bytes()))
}

// Read-only display hints. Only the protected Profile authorizes a connection.
pub fn provisioned(current: Option<&PasswordFile>) -> (&'static str, Option<String>) {
    let Ok(key) = HKLM.open_subkey_with_flags(RULES, KEY_QUERY_VALUE) else {
        return ("off", None);
    };
    let version: String = key.get_value("ApprovedPassword").unwrap_or_default();
    let state = if version.is_empty() {
        "off"
    } else if current.is_some_and(|p| password_hint(&password_version(p)) == version) {
        "current"
    } else {
        "stale"
    };
    (state, key.get_value("ApprovedIp").ok())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mask {
    host: String,
    ip: Option<Ipv4Addr>,
    allow: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}
impl Mask {
    fn new(
        host: &str,
        ip: Option<Ipv4Addr>,
        rules: &Permissions,
        password: Option<&PasswordFile>,
    ) -> Self {
        Self {
            host: host.to_owned(),
            ip,
            allow: rules.allowed().into_iter().collect(),
            password: password.filter(|_| !rules.paused).map(password_version),
        }
    }

    fn restrict(&self, gate: &Gate) -> MachineAccess {
        if self.host != gate.host || self.ip != Some(gate.ip) {
            return MachineAccess::default();
        }
        MachineAccess {
            devices: gate.approved.intersection(&self.allow).cloned().collect(),
            password: gate.password.is_some() && self.password == gate.password,
        }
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
pub fn sync_grants(
    host: &str,
    ip: Option<Ipv4Addr>,
    rules: &Permissions,
    password: Option<&PasswordFile>,
) -> Result<()> {
    let state = status();
    ensure!(state != "unknown", "无法确认无人值守服务状态");
    if matches!(state, "ready" | "stopped" | "outdated") {
        // Legacy listeners reject unknown fields and are trusted-device only.
        let password = password.filter(|_| {
            state != "outdated"
                || HKLM
                    .open_subkey_with_flags(RULES, KEY_QUERY_VALUE)
                    .and_then(|key| key.get_value::<String, _>("ApprovedPassword"))
                    .is_ok()
        });
        let mask = Mask::new(host, ip, rules, password);
        save_mask(&mask)?;
        let key = HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?;
        for peer in &mask.allow {
            let _ = key.delete_value(format!("Paused-{}", fingerprint(peer)));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub ip: Ipv4Addr,
    pub name: String,
    pub keys: Keys,
    pub grants: Permissions,
    pub identity: serde_json::Value,
    #[serde(default)]
    pub password: Option<PasswordFile>,
}
struct Gate {
    host: String,
    ip: Ipv4Addr,
    approved: BTreeSet<String>,
    password: Option<String>,
}
impl PolicySource for Gate {
    fn live(&self) -> bool {
        unsafe { win_network_live() }
    }
    fn yielding(&self) -> bool {
        unsafe { win_request_pending() }
    }
    fn permitted(&self) -> Result<MachineAccess> {
        let rules = HKLM.open_subkey_with_flags(RULES, KEY_QUERY_VALUE)?;
        let raw: String = rules.get_value("Allowed")?;
        // Pre-password installations used "*" until the first desktop save.
        let mut allowed = if raw == "*" && self.password.is_none() {
            MachineAccess {
                devices: self.approved.clone(),
                password: false,
            }
        } else {
            serde_json::from_str::<Mask>(&raw)?.restrict(self)
        };
        allowed.devices.retain(|key| !suspended(key));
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
        password: profile.password.as_ref().map(password_version),
    };
    let approved = gate
        .approved
        .iter()
        .map(|k| fingerprint(k))
        .collect::<Vec<_>>()
        .join(",");
    let rules = HKLM.open_subkey_with_flags(RULES, KEY_SET_VALUE)?;
    rules.set_value("Approved", &approved)?;
    let hint = gate
        .password
        .as_deref()
        .map(password_hint)
        .unwrap_or_default();
    rules.set_value("ApprovedPassword", &hint)?;
    rules.set_value("ApprovedIp", &profile.ip.to_string())?;
    mini_core::telemetry::init("service");
    ensure!(unsafe { win_network_ready() });
    mini_host::system::run(
        profile.ip,
        profile.keys,
        profile.grants,
        profile.password,
        &gate,
    )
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

// Local approval and interactive enrollment can borrow the normal control port. A crash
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
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAction {
    Install,
    Update,
    Remove,
}

fn setup(action: ServiceAction, profile: Option<&Profile>) -> Result<i32> {
    let dir = tempfile::Builder::new()
        .prefix("mini-remote-setup-")
        .tempdir()?;
    let path = dir.path().join("MiniRemoteSession.exe");
    let mut guards = vec![stage(&path, SERVICE)?];
    let args = if let Some(profile) = profile {
        let encrypted = dpapi(&serde_json::to_vec(profile)?, true)?;
        guards.push(stage(&dir.path().join("policy.bin"), &encrypted)?);
        let verb = if action == ServiceAction::Install {
            let exe = std::env::current_exe()?;
            let dll = exe.with_file_name("datachannel.dll");
            guards.push(stage(&dir.path().join("access.bin"), &fs::read(&exe)?)?);
            guards.push(stage(
                &dir.path().join("channel.bin"),
                &fs::read(dll).context("缺少 datachannel.dll")?,
            )?);
            "--install"
        } else {
            "--configure"
        };
        format!("{verb} {} {:x}", digest()?, Sha256::digest(&encrypted))
    } else {
        "--remove".into()
    };
    Ok(unsafe { win_service_setup(wide(&path).as_ptr(), wide(args).as_ptr()) })
}
pub fn remove_for_uninstall() -> bool {
    match status() {
        "ready" | "stopped" | "outdated" => matches!(setup(ServiceAction::Remove, None), Ok(0)),
        "absent" | "other_user" => true,
        _ => false,
    }
}
#[tauri::command]
pub async fn windows_service_manage(
    action: ServiceAction,
    devices: Vec<String>,
    password: bool,
) -> Result<&'static str, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = crate::SESSION.try_lock().map_err(|_| "请稍后重试")?;
        if !guard.idle() || !mini_host::desktop_available() {
            return Err("请先解锁本机并结束远控会话".to_owned());
        }
        let state = status();
        match (action, state) {
            (ServiceAction::Install, "absent")
            | (ServiceAction::Update, "ready" | "stopped")
            | (ServiceAction::Remove, "ready" | "stopped" | "outdated") => {}
            _ => return Err("服务状态或版本已变化，请刷新本机页后重试".into()),
        }
        let profile = (action != ServiceAction::Remove)
            .then(|| crate::host_access::machine_profile(&devices, password))
            .transpose()
            .map_err(|e| e.to_string())?;
        match setup(action, profile.as_ref()).map_err(|e| e.to_string())? {
            0 => {
                if let Some(profile) = profile {
                    let mask = Mask::new(
                        &profile.keys.public,
                        Some(profile.ip),
                        &profile.grants,
                        profile.password.as_ref(),
                    );
                    save_mask(&mask).map_err(|_| "配置已写入，未能启用访问，请重新更新服务配置")?;
                }
                Ok(status())
            }
            12 => Err("无法停止访问服务，原配置未更改，请稍后重试".into()),
            13 => Err("无法写入服务配置，原配置未更改，请检查服务状态".into()),
            14 => Err("配置已写入，访问服务启动失败，请检查 Windows 服务并重试".into()),
            6 => Err("服务版本、路径或管理账户不匹配，请检查安装状态".into()),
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
        let mut gate = Gate {
            host: "host".into(),
            ip,
            approved: BTreeSet::from(["first".into(), "removed".into()]),
            password: None,
        };
        let mut mask = Mask {
            host: "host".into(),
            ip: Some(ip),
            allow: BTreeSet::from(["first".into(), "later".into()]),
            password: Some("ordinary".into()),
        };
        let active = mask.restrict(&gate);
        assert_eq!(active.devices, BTreeSet::from(["first".into()]));
        assert!(!active.password);
        gate.password = Some("ordinary".into());
        assert!(mask.restrict(&gate).password);
        mask.host = "other".into();
        assert!(!mask.restrict(&gate).password && mask.restrict(&gate).devices.is_empty());
        mask.host = "host".into();
        mask.ip = Some(Ipv4Addr::LOCALHOST);
        assert!(!mask.restrict(&gate).password && mask.restrict(&gate).devices.is_empty());
        mask.ip = Some(ip);
        mask.allow.clear();
        assert!(mask.restrict(&gate).password && mask.restrict(&gate).devices.is_empty());
        assert!(SERVICE.starts_with(b"MZ"));
        assert_eq!(digest().unwrap().len(), 64);
        assert!(matches!(
            status(),
            "absent" | "ready" | "stopped" | "other_user" | "outdated"
        ));
    }

    #[test]
    fn password_changes_disable_machine_access_until_approved() -> Result<()> {
        let original = PasswordFile::register("test-password")?;
        let saved: PasswordFile = serde_json::from_slice(&serde_json::to_vec(&original)?)?;
        let replacement = PasswordFile::register("test-password")?;
        let mut gate = Gate {
            host: "host".into(),
            ip: Ipv4Addr::LOCALHOST,
            approved: BTreeSet::new(),
            password: Some(password_version(&original)),
        };
        let check = |paused, password| {
            Mask::new(
                "host",
                Some(Ipv4Addr::LOCALHOST),
                &Permissions {
                    paused,
                    ..Default::default()
                },
                password,
            )
        };
        let active = check(false, Some(&saved));
        assert!(active.restrict(&gate).password);
        assert!(!check(true, Some(&saved)).restrict(&gate).password);
        assert!(!check(false, None).restrict(&gate).password);
        let next = check(false, Some(&replacement));
        assert!(!next.restrict(&gate).password);
        gate.password = Some(password_version(&replacement));
        assert!(next.restrict(&gate).password);
        assert!(!active.restrict(&gate).password);
        let mut stale = active;
        stale.password = gate.password.as_deref().map(password_hint);
        assert!(!stale.restrict(&gate).password);
        let public = serde_json::to_string(&next)?;
        for field in ["record", "setup", "test-password"] {
            assert!(!public.contains(field));
        }
        let legacy: Mask = serde_json::from_str(r#"{"host":"host","ip":"127.0.0.1","allow":[]}"#)?;
        assert!(!legacy.restrict(&gate).password);
        assert!(serde_json::from_str::<Mask>("*").is_err());
        Ok(())
    }

    #[test]
    fn legacy_profile_has_no_password() -> Result<()> {
        let profile: Profile = serde_json::from_value(serde_json::json!({
            "ip":"192.168.0.8","name":"Office","keys":Keys::new()?,
            "grants":Permissions::default(),"identity":{}
        }))?;
        assert!(profile.password.is_none());
        Ok(())
    }
}
