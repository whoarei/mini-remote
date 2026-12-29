//! Only the service configuration dialog may provision an inbound relay.
//! Access status contains the public address, never a reusable credential.
use anyhow::{ensure, Context, Result};
use mini_core::relay::{fingerprint, Host, Invitation};
use serde_json::Value;

pub fn approved<'a>(stored: Option<&'a Host>, hash: Option<&str>) -> Option<&'a Host> {
    stored.filter(|h| hash.is_some_and(|s| fingerprint(h) == s))
}

pub fn configure(
    previous: Option<&Host>,
    change: Option<&str>,
    restricted: bool,
) -> Result<Option<Host>> {
    let host = match change.map(str::trim) {
        None => previous.cloned(),
        Some("") => None,
        Some(code) => Some(code.parse::<Host>()?),
    };
    if let Some(h) = &host {
        ensure!(
            !restricted,
            "限制来源时无法核对中继后的控制端 IP，请先关闭中继或取消来源限制"
        );
        ensure!(
            mini_core::signaling::is_device_ipv4(*h.address().ip()),
            "中继地址无效"
        );
    }
    Ok(host)
}

#[tauri::command]
pub fn inspect_registration(code: String) -> Result<String, String> {
    configure(None, Some(&code), false)
        .and_then(|h| h.context("请粘贴中继注册码"))
        .map(|h| h.address().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn inspect_relay(code: String) -> Result<Value, String> {
    let invite = code.parse::<Invitation>().map_err(|e| e.to_string())?;
    Ok(invite.preview())
}

#[tauri::command]
pub fn relay_invitation(qr: bool) -> Result<String, String> {
    crate::policy_edit::check(None)?;
    let (host, id) = crate::host_access::relay_settings().map_err(|e| e.to_string())?;
    let result = if qr {
        mini_core::relay::invitation_qr(&host, &id)
    } else {
        mini_core::relay::invitation(&host, &id)
    };
    result.map_err(|_| "无法读取本机身份".into())
}

#[tauri::command]
pub async fn relay_status() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let (host, _) = crate::host_access::relay_settings().context("请先配置并启用中继")?;
        host.online()
    })
    .await
    .map_err(|_| "无法检测中继")?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_provisioned_registration_is_reused_and_restrictions_win() -> Result<()> {
        let host = Host::generate("192.0.2.1:47324".parse()?)?;
        let previous = approved(Some(&host), Some(&fingerprint(&host)));
        assert!(configure(previous, None, false)?.is_some());
        assert!(configure(previous, None, true).is_err());
        assert!(configure(previous, Some(""), true)?.is_none());
        assert!(configure(None, Some(&host.code()), true).is_err());
        assert!(configure(None, Some(&host.join().code()), false).is_err());
        assert!(approved(Some(&host), Some("different")).is_none());
        assert!(approved(Some(&host), None).is_none());
        Ok(())
    }
}
