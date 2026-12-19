use anyhow::{ensure, Context, Result};
pub use mini_core::storage::binding::forget;
use mini_core::storage::binding::Binding;
use mini_core::storage::bindings_dir as directory;
pub(crate) use mini_core::storage::crypto::dpapi;
use mini_core::{
    access::{temporary, valid_key, valid_password, Credential, Keys, TrustDenied},
    pairing::*,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};
#[derive(Serialize)]
pub struct Row {
    #[serde(flatten)]
    device: Device,
    saved: bool,
    offline: bool,
}
pub fn rows(devices: Vec<Device>) -> Vec<Row> {
    let mut entries = Vec::new();
    if let Ok(dir) = directory().and_then(|p| Ok(fs::read_dir(p)?)) {
        for file in dir.flatten() {
            if let Ok(binding) = Binding::load(&file.file_name().to_string_lossy()) {
                entries.push(binding);
            }
        }
    }
    let mut result = vec![];
    for mut device in devices {
        let binding = entries.iter().find(|e| Some(&e.id) == device.id.as_ref());
        if device.name.is_none() {
            device.name = binding.map(|b| b.name.clone());
        }
        device.trust_paused = binding.is_some_and(|b| b.paused);
        result.push(Row {
            device,
            saved: binding.is_some(),
            offline: false,
        });
    }
    for b in entries {
        if !result.iter().any(|r| r.device.id.as_ref() == Some(&b.id)) {
            result.push(Row {
                device: Device {
                    probe: false,
                    chat_reachable: None,
                    control_reachable: None,
                    identity: false,
                    expected: None,
                    idle: false,
                    ip: b.ip,
                    temporary_only: false,
                    enroll_v2: false,
                    utf8_name: false,
                    index: String::new(),
                    id: Some(b.id),
                    name: Some(b.name),
                    os: None,
                    trusted: true,
                    trust_status: false,
                    trust_paused: b.paused,
                    password: false,
                },
                saved: true,
                offline: true,
            });
        }
    }
    result.sort_by_key(|r| (r.offline, !r.saved));
    result
}

#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Request {
    // Local viewer label, independent of the remote device's binding id.
    pub client_id: String,
    pub ip: String,
    pub code: String,
    pub mode: String,
    pub id: String,
    pub name: String,
    pub utf8_name: bool,
    pub retry_ms: u64,
    pub identity: bool,
    pub expected: String,
    pub source: Option<mini_core::watch::Source>,
}
impl Request {
    pub fn resolve(&self) -> Result<(Ipv4Addr, bool)> {
        if self.ip.is_empty() && matches!(self.mode.as_str(), "code" | "enroll" | "enroll_code") {
            let found = discover_device(&self.code, 47321)?;
            Ok((found.ip, self.identity || found.identity))
        } else {
            Ok((
                self.ip.parse().context("请选择设备或输入 IPv4 地址")?,
                self.identity,
            ))
        }
    }

    pub fn open(&self) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
        if self.mode == "request" {
            ensure!(self.code.is_empty() && self.retry_ms == 0);
            return mini_core::chat::request::connect(self.ip.parse()?, &self.expected);
        }
        if self.mode == "watch" {
            return mini_core::watch::connect(self.ip.parse()?, &self.code, self.source.as_ref());
        }
        match self.mode.as_str() {
            "code" | "enroll" | "enroll_code" => ensure!(valid(&self.code), "配对码格式错误"),
            "password" | "enroll_password" => ensure!(
                valid_password(&self.code),
                "请输入 6 至 128 个字符的长期密码"
            ),
            "trusted" => ensure!(valid_key(&self.id), "请选择已绑定的设备"),
            _ => anyhow::bail!("未知连接方式"),
        }
        let (remote, identity) = self.resolve()?;
        ensure!(
            direct::allowed(remote),
            "请在「连接」页点「跨网段添加」，等对方确认后再连接"
        );
        ensure!(
            !mini_core::desktop::local().addresses.contains(&remote),
            "不能连接本机"
        );
        let sock = TcpStream::connect_timeout(
            &SocketAddr::from((remote, 47321)),
            Duration::from_secs(if self.retry_ms > 0 { 2 } else { 5 }),
        )
        .map_err(|e| anyhow::Error::new(e).context(Unavailable))?;
        let std::net::IpAddr::V4(local) = sock.local_addr()?.ip() else {
            anyhow::bail!("IPv4 required")
        };
        let target = (identity || !self.expected.is_empty()).then_some(self.expected.as_str());
        let link = match self.mode.as_str() {
            "password" => temporary(sock, &self.code, true, target)
                .context("长期密码验证失败，请核对密码或稍后重试")?,
            "trusted" => {
                let record = Binding::load(&self.id).context("无法读取设备凭据，请重新配对")?;
                record
                    .login(sock, self.retry_ms > 0, target)
                    .map_err(|e| login_error(e, self.retry_ms > 0))?
            }
            "enroll" | "enroll_code" | "enroll_password" => {
                let reapply = self.mode == "enroll_password" && !self.id.is_empty();
                let keys = if reapply {
                    Binding::load(&self.id)
                        .context("无法读取设备凭据，请刷新设备列表")?
                        .keys
                } else {
                    Keys::new()?
                };
                let label = mini_core::device_name::enrollment(self.utf8_name, "Windows");
                let (mut link, id) = match self.mode.as_str() {
                    "enroll" if target.is_none() => keys
                        .enroll(sock, &self.code, &label)
                        .map(|(link, id)| (link, Some(id))),
                    "enroll" | "enroll_code" => {
                        keys.request_device(sock, Credential::Code(&self.code), &label, target)
                    }
                    _ if reapply => keys.reapply(sock, &self.id, &self.code, &label, target),
                    _ => {
                        keys.request_device(sock, Credential::Password(&self.code), &label, target)
                    }
                }
                .context("未完成可信设备申请，请检查凭据、对方版本和本机授权")?;
                let Some(id) = id else {
                    println!("ACCESS_ONCE");
                    return Ok((link, local, remote));
                };
                let name = if self.name.is_empty() {
                    format!("电脑 · {}", &id[..8])
                } else {
                    self.name.chars().take(64).collect()
                };
                let record = Binding {
                    id,
                    keys,
                    paused: false,
                    name,
                    ip: remote,
                };
                record
                    .save()
                    .context("无法保存设备凭据，请在被控端移除后重新配对")?;
                link.bind_identity(&record.id, &record.keys.public, true)?;
                link
            }
            _ => temporary(sock, &self.code, false, target)
                .context("配对失败，请检查配对码和有效期")?,
        };
        Ok((link, local, remote))
    }
}
// An early retry may reach the old listener just before it exits. Only a
// transport close during a retry handshake is eligible for one extra attempt.
#[derive(Debug)]
pub struct RetryInterrupted;
impl std::fmt::Display for RetryInterrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "重连握手中断，请检查网络和设备授权")
    }
}
fn login_error(error: anyhow::Error, retry: bool) -> anyhow::Error {
    use std::io::{Error, ErrorKind};
    if error.is::<TrustDenied>() {
        return error;
    }
    if retry
        && error.downcast_ref::<Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
            )
        })
    {
        return error.context(RetryInterrupted);
    }
    error.context("设备身份验证失败，请核对授权，或用长期密码、配对码重新申请信任")
}

#[derive(Debug)]
pub struct Unavailable;
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "无法连接设备，请确认已开启远控")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_closed_retry_transports_get_a_second_chance() {
        use std::io::{Error, ErrorKind};
        for kind in [
            ErrorKind::ConnectionReset,
            ErrorKind::UnexpectedEof,
            ErrorKind::ConnectionAborted,
            ErrorKind::BrokenPipe,
        ] {
            assert!(login_error(Error::from(kind).into(), true).is::<RetryInterrupted>());
            assert!(!login_error(Error::from(kind).into(), false).is::<RetryInterrupted>());
        }
        assert!(
            !login_error(Error::from(ErrorKind::InvalidData).into(), true).is::<RetryInterrupted>()
        );
        assert!(!login_error(anyhow::anyhow!("wrong peer key"), true).is::<RetryInterrupted>());
    }
    #[test]
    fn dpapi_round_trip() {
        let mut blob = dpapi(b"test-only", true).unwrap();
        assert_eq!(dpapi(&blob, false).unwrap(), b"test-only");
        blob[0] ^= 1;
        assert!(dpapi(&blob, false).is_err());
    }
}
