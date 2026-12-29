//! Optional self-hosted rendezvous for remote control only. No direct
//! discovery, IP-only requests, chat, pairing or screen-share tickets.
use crate::{access, identity, signaling::Signal, storage::binding::Binding};
use anyhow::{bail, ensure, Context, Result};
pub use mini_relay::{Host, Registration};
use sha2::{Digest, Sha256};
use std::{
    net::{Ipv4Addr, TcpStream},
    str::FromStr,
};

/// The service publishes only this comparison value. Neither the forwarding
/// key nor the registration code belongs in a status report.
pub fn fingerprint(host: &Host) -> String {
    hex::encode(Sha256::digest(host.code().as_bytes()))
}

pub fn invitation(host: &Host, binding: &str) -> Result<String> {
    ensure!(access::valid_key(binding), "没有可用的被控端凭据");
    Ok(format!(
        "{}:{}:{binding}",
        host.join().code(),
        identity::current()?
    ))
}

pub fn invitation_qr(host: &Host, binding: &str) -> Result<String> {
    identity::qr_png(&invitation(host, binding)?)
}

pub struct Invitation {
    join: mini_relay::Join,
    pub expected: String,
    pub binding: String,
}
impl FromStr for Invitation {
    type Err = anyhow::Error;

    fn from_str(input: &str) -> Result<Self> {
        let error = "请输入完整的中继连接码";
        ensure!(input.len() <= 256, error);
        let (prefix, binding) = input.rsplit_once(':').context(error)?;
        let (prefix, expected) = prefix.rsplit_once(':').context(error)?;
        ensure!(
            access::valid_key(binding) && identity::valid(expected),
            error
        );
        let join: mini_relay::Join = prefix.parse()?;
        ensure!(
            crate::signaling::is_device_ipv4(*join.address().ip()),
            "中继地址无效"
        );
        Ok(Self {
            join,
            expected: expected.into(),
            binding: binding.into(),
        })
    }
}

impl Invitation {
    /// Preview is local only. Keep the forwarding credential out of UI rows.
    pub fn preview(&self) -> serde_json::Value {
        let saved = Binding::load(&self.binding).is_ok_and(|b| !b.paused);
        serde_json::json!({"ip":self.ip(), "address":self.join.address(), "expected":self.expected, "id":self.binding, "saved":saved})
    }

    pub fn ip(&self) -> Ipv4Addr {
        *self.join.address().ip()
    }

    pub fn open(
        &self,
        mode: &str,
        secret: &str,
        retry: bool,
        track: impl FnOnce(&TcpStream) -> Result<()>,
    ) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
        ensure!(identity::current()? != self.expected, "不能连接本机");
        let binding = match mode {
            "password" => {
                ensure!(
                    !retry && access::valid_password(secret),
                    "请输入 6 至 128 个字符的长期密码"
                );
                None
            }
            "trusted" => {
                ensure!(secret.is_empty());
                let binding =
                    Binding::load(&self.binding).context("本机尚未绑定这台电脑，请输入长期密码")?;
                ensure!(!binding.paused, "本机绑定已暂停，请输入长期密码");
                Some(binding)
            }
            _ => bail!("中继仅支持长期密码或已有可信绑定"),
        };
        let socket = self.join.connect(track)?;
        let expected = Some(self.expected.as_str());
        let login = if let Some(binding) = binding {
            binding.login_at(socket, retry, expected, None)
        } else {
            access::password_login_for(socket, secret, expected)
        };
        let signal = match login {
            Ok(link) => link.via_relay()?,
            Err(e) if e.is::<identity::Mismatch>() || e.is::<access::TrustDenied>() => {
                return Err(e)
            }
            Err(e) => return Err(e.context("中继已配对，远控验证失败，请核对设备、密码或可信授权")),
        };
        let local = signal.local_ipv4()?;
        Ok((signal, local, self.ip()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_code_requires_both_keys_and_a_distinct_role() -> Result<()> {
        let host = Host::generate("192.0.2.1:47324".parse()?)?;
        let id = format!("mr1-{}", "01".repeat(32));
        let binding = "02".repeat(32);
        let code = format!("{}:{id}:{binding}", host.join().code());
        let invite = code.parse::<Invitation>()?;
        assert_eq!(invite.expected, id);
        assert_eq!(invite.binding, binding);
        assert_eq!(invite.ip(), Ipv4Addr::new(192, 0, 2, 1));
        for bad in [
            host.code(),
            host.join().code(),
            code.replace(&host.join().code(), &host.code()),
            code.replace(&id, ""),
            code.replace(&binding, &"00".repeat(32)),
            code.replace("192.0.2.1", "127.0.0.1"),
            format!("{code}:extra"),
        ] {
            assert!(bad.parse::<Invitation>().is_err());
        }
        Ok(())
    }
}
