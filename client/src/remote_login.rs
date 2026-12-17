//! Use Windows Remote Desktop Services for sign-in. The per-user host never
//! runs as SYSTEM and no Windows credentials travel through the WebView.
use std::{
    ffi::OsString,
    net::Ipv4Addr,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    System::{Services::*, SystemInformation::GetSystemDirectoryW},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};
use winreg::HKLM;

fn running() -> Option<bool> {
    // SAFETY: both handles are local, query-only and closed on every path.
    unsafe {
        let manager = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return None;
        }
        let service = OpenServiceW(
            manager,
            windows_sys::w!("TermService"),
            SERVICE_QUERY_STATUS,
        );
        CloseServiceHandle(manager);
        if service.is_null() {
            return None;
        }
        let mut status = SERVICE_STATUS::default();
        let ok = QueryServiceStatus(service, &mut status);
        CloseServiceHandle(service);
        (ok != 0).then_some(status.dwCurrentState == SERVICE_RUNNING)
    }
}

fn setting(path: &str, name: &str) -> Option<u32> {
    HKLM.open_subkey(path).ok()?.get_value(name).ok()
}

#[tauri::command]
pub fn windows_login_status() -> &'static str {
    const SERVER: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
    const TCP: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp";
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services";
    let edition: String = HKLM
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_value("EditionID"))
        .unwrap_or_default();
    if edition.starts_with("Core") {
        return "Windows 家庭版不支持作为系统远程桌面被控端。";
    }
    let effective = |path, name| setting(POLICY, name).or_else(|| setting(path, name));
    match (
        effective(SERVER, "fDenyTSConnections"),
        effective(TCP, "UserAuthentication"),
        running(),
        setting(TCP, "PortNumber"),
    ) {
        (Some(1), ..) => "Windows 远程桌面已关闭。",
        (Some(0), Some(0), ..) => "请在系统设置中开启网络级别身份验证（NLA）。",
        (Some(0), _, Some(false), _) => "Windows 远程桌面服务未运行。",
        (Some(0), Some(1), Some(true), Some(3389)) => "Windows 远程桌面服务运行中，已启用 NLA。",
        (Some(0), Some(1), Some(true), Some(_)) => {
            "系统使用自定义端口，请用远程桌面客户端指定端口。"
        }
        _ => "无法确认状态，请检查系统远程桌面设置。",
    }
}

#[tauri::command]
pub fn windows_login_settings() -> Result<(), String> {
    // SAFETY: fixed OS settings URI, no WebView-provided arguments.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            windows_sys::w!("ms-settings:remotedesktop"),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err("请在 Windows 设置 → 系统 → 远程桌面中管理。".into());
    }
    Ok(())
}

fn client(ip: Ipv4Addr) -> Result<Command, String> {
    let mut dir = [0u16; 512];
    // SAFETY: the system API writes at most dir.len() wide characters.
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if n == 0 || n >= dir.len() {
        return Err("找不到系统目录".into());
    }
    let system = PathBuf::from(OsString::from_wide(&dir[..n]));
    let mut command = Command::new(system.join("mstsc.exe"));
    command
        .current_dir(system)
        .args(["/public", "/prompt"])
        .arg(format!("/v:{ip}"));
    Ok(command)
}

#[tauri::command]
pub fn windows_login(ip: String) -> Result<(), String> {
    let ip = ip
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| {
            ip.is_private()
                && mini_core::pairing::local_peer(*ip)
                && !mini_core::desktop::local().addresses.contains(ip)
        })
        .ok_or("请输入同一局域网内其他电脑的 IPv4 地址。")?;
    client(ip)?
        .spawn()
        .map_err(|_| "无法打开 Windows 远程桌面客户端。")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_sign_in_only_accepts_lan_ips_and_never_passes_credentials() {
        for bad in [
            "",
            "8.8.8.8",
            "127.0.0.1",
            "host",
            "10.0.0.5 /admin",
            "10.0.0.5:42",
        ] {
            assert!(windows_login(bad.into()).is_err());
        }
        let cmd = client(Ipv4Addr::new(192, 168, 1, 2)).unwrap();
        let path = std::path::Path::new(cmd.get_program());
        assert!(path.is_absolute() && path.ends_with("mstsc.exe"));
        assert!(cmd.get_args().eq(["/public", "/prompt", "/v:192.168.1.2"]));
        assert!(!windows_login_status().is_empty());
    }
}
