use anyhow::{ensure, Context, Result};
use mini_core::{
    access::{password_login, valid_key, valid_password, Credential, Keys},
    pairing::*,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf,
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

pub(crate) fn dpapi(data: &[u8], protect: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // Per-user DPAPI, never machine scope. Both APIs allocate with LocalAlloc.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(
            ok != 0 && !out.pbData.is_null(),
            "无法访问 Windows 受保护凭据"
        );
        let value = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(value)
    }
}
fn directory() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("找不到用户配置目录")?)
            .join("mini-remote")
            .join("trusted"),
    )
}
#[derive(Serialize, Deserialize)]
struct Binding {
    id: String,
    name: String,
    ip: Ipv4Addr,
    keys: Keys,
}
impl Binding {
    fn load(id: &str) -> Result<Self> {
        ensure!(valid_key(id));
        let data = fs::read(directory()?.join(id))?;
        let entry: Self = serde_json::from_slice(&dpapi(&data, false)?)?;
        ensure!(entry.id == id);
        Ok(entry)
    }
    fn save(&self) -> Result<()> {
        ensure!(valid_key(&self.id));
        let dir = directory()?;
        let blob = dpapi(&serde_json::to_vec(self)?, true)?;
        fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!("{}.tmp", self.keys.public));
        fs::write(&tmp, blob)?;
        fs::rename(tmp, dir.join(&self.id))?;
        Ok(())
    }
}
pub fn forget(id: &str) -> Result<()> {
    ensure!(valid_key(id));
    fs::remove_file(directory()?.join(id))?;
    Ok(())
}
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
        if let Some(b) = binding {
            device.name = Some(b.name.clone());
        }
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
                    idle: false,
                    ip: b.ip,
                    temporary_only: false,
                    enroll_v2: false,
                    index: String::new(),
                    id: Some(b.id),
                    name: Some(b.name),
                    os: None,
                    trusted: true,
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
    pub retry_ms: u64,
}
impl Request {
    pub fn open(&self) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
        if self.mode == "watch" {
            return mini_core::watch::connect(self.ip.parse()?, &self.code);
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
        let remote = if self.ip.is_empty()
            && matches!(self.mode.as_str(), "code" | "enroll" | "enroll_code")
        {
            discover(&self.code, 47321)?
        } else {
            self.ip
                .parse::<Ipv4Addr>()
                .context("请选择设备或输入 IPv4 地址")?
        };
        ensure!(local_peer(remote), "设备必须在同一局域网");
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
        let link = match self.mode.as_str() {
            "password" => password_login(sock, &self.code)
                .context("长期密码验证失败，请核对密码或稍后重试")?,
            "trusted" => {
                let mut record = Binding::load(&self.id).context("无法读取设备凭据，请重新配对")?;
                let link = record
                    .keys
                    .login(sock, &record.id, self.retry_ms > 0)
                    .map_err(|e| login_error(e, self.retry_ms > 0))?;
                if record.ip != remote {
                    record.ip = remote;
                    let _ = record.save();
                }
                link
            }
            "enroll" | "enroll_code" | "enroll_password" => {
                let keys = Keys::new()?;
                let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
                let label: String = computer
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
                    .take(64)
                    .collect();
                let label = if label.is_empty() { "Windows" } else { &label };
                let (link, id) = match self.mode.as_str() {
                    "enroll" => keys
                        .enroll(sock, &self.code, label)
                        .map(|(link, id)| (link, Some(id))),
                    "enroll_code" => keys.request_trust(sock, Credential::Code(&self.code), label),
                    _ => keys.request_trust(sock, Credential::Password(&self.code), label),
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
                Binding {
                    id,
                    keys,
                    name,
                    ip: remote,
                }
                .save()
                .context("无法保存设备凭据，请在被控端移除后重新配对")?;
                link
            }
            _ => Signal::pair(sock, &self.code, false).context("配对失败，请检查配对码和有效期")?,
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
    error.context("设备身份验证失败，请检查授权或重新配对")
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
