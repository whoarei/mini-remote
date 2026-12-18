//! Long-lived access methods. Each produces a fresh authenticated Signal.
//! Enrollment is explicit and separate from an ordinary code/password login.
use crate::pairing::{code_timeout, Proof, Signal};
use anyhow::{ensure, Result};
use opaque_ke::{
    argon2::Argon2, CipherSuite, ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    CredentialFinalization, CredentialRequest, CredentialResponse, ServerLogin,
    ServerLoginParameters, ServerRegistration, ServerSetup,
};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::TcpStream,
};

pub const ENROLL: u8 = b'E';
pub const PASSWORD: u8 = b'P';
pub const PASSWORD_ENROLL: u8 = b'Q';
const ENROLL_CONTEXT: &[u8] = b"mini-remote/password/enroll/v1";
pub const TRUSTED: u8 = b'T';
pub const RETRY: u8 = b'R';
const ACCOUNT: &[u8] = b"mini-remote/password/v2";
const NOISE: &str = "Noise_KK_25519_ChaChaPoly_SHA256";

fn send(s: &mut TcpStream, msg: &[u8]) -> Result<()> {
    s.write_all(&u16::try_from(msg.len())?.to_be_bytes())?;
    s.write_all(msg)?;
    Ok(())
}
fn recv(s: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len = [0; 2];
    s.read_exact(&mut len)?;
    let n = u16::from_be_bytes(len) as usize;
    ensure!((1..=1024).contains(&n));
    let mut msg = vec![0; n];
    s.read_exact(&mut msg)?;
    Ok(msg)
}

struct Suite;
impl CipherSuite for Suite {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2::Sha512>;
    type Ksf = Argon2<'static>;
}
#[derive(Serialize, Deserialize)]
pub struct PasswordFile {
    setup: String,
    record: String,
}
pub fn valid_password(password: &str) -> bool {
    (6..=128).contains(&password.chars().count())
        && !password.trim().is_empty()
        && !password.chars().any(char::is_control)
}
impl PasswordFile {
    pub fn register(password: &str) -> Result<Self> {
        ensure!(valid_password(password), "密码需要 6 至 128 个字符");
        let pass = password.as_bytes();
        let setup = ServerSetup::<Suite>::new(&mut OsRng);
        let client = ClientRegistration::<Suite>::start(&mut OsRng, pass)?;
        let response = ServerRegistration::start(&setup, client.message, ACCOUNT)?;
        let upload = client
            .state
            .finish(&mut OsRng, pass, response.message, Default::default())?;
        let record = ServerRegistration::<Suite>::finish(upload.message);
        Ok(Self {
            setup: hex::encode(setup.serialize()),
            record: hex::encode(record.serialize()),
        })
    }
    pub fn accept(&self, s: TcpStream) -> Result<Signal> {
        self.authenticate(s, false, None)
    }
    pub fn accept_enrollment(&self, s: TcpStream) -> Result<Signal> {
        self.authenticate(s, true, None)
    }
    pub fn authenticate(
        &self,
        mut s: TcpStream,
        enroll: bool,
        proof: Option<Proof>,
    ) -> Result<Signal> {
        code_timeout(&s)?;
        let setup = ServerSetup::<Suite>::deserialize(&hex::decode(&self.setup)?)?;
        let record = ServerRegistration::<Suite>::deserialize(&hex::decode(&self.record)?)?;
        let request = CredentialRequest::deserialize(&recv(&mut s)?)?;
        let login = ServerLogin::start(
            &mut OsRng,
            &setup,
            Some(record),
            request,
            ACCOUNT,
            ServerLoginParameters {
                context: enroll.then_some(ENROLL_CONTEXT),
                ..Default::default()
            },
        )?;
        send(&mut s, &login.message.serialize())?;
        let result = login.state.finish(
            CredentialFinalization::deserialize(&recv(&mut s)?)?,
            Default::default(),
        )?;
        Signal::confirm_for(s, &result.session_key, true, enroll, proof)
    }
}
pub fn bound_target<'a>(
    requested: Option<&'a str>,
    pinned: Option<&'a str>,
) -> Result<Option<&'a str>> {
    if let Some(id) = requested.filter(|s| !s.is_empty()) {
        ensure!(
            crate::identity::valid(id) && pinned.is_none_or(|p| p == id),
            "目标设备身份冲突"
        );
    }
    Ok(pinned.or(requested))
}
pub fn temporary(
    mut s: TcpStream,
    secret: &str,
    password: bool,
    target: Option<&str>,
) -> Result<Signal> {
    if target.is_some() {
        s.write_all(b"I")?;
    }
    if password {
        password_exchange(
            s,
            secret,
            false,
            target.map(|id| Proof::control(PASSWORD, id)),
        )
    } else {
        Signal::spake_for(
            s,
            secret,
            false,
            false,
            target.map(|id| Proof::control(b'A', id)),
        )
    }
}
pub fn password_login(s: TcpStream, password: &str) -> Result<Signal> {
    password_exchange(s, password, false, None)
}
fn password_exchange(
    mut s: TcpStream,
    password: &str,
    enroll: bool,
    proof: Option<Proof>,
) -> Result<Signal> {
    ensure!(valid_password(password), "密码需要 6 至 128 个字符");
    code_timeout(&s)?;
    s.write_all(&[if enroll { PASSWORD_ENROLL } else { PASSWORD }])?;
    let login = ClientLogin::<Suite>::start(&mut OsRng, password.as_bytes())?;
    send(&mut s, &login.message.serialize())?;
    let response = CredentialResponse::deserialize(&recv(&mut s)?)?;
    let result = login.state.finish(
        &mut OsRng,
        password.as_bytes(),
        response,
        ClientLoginFinishParameters {
            context: enroll.then_some(ENROLL_CONTEXT),
            ..Default::default()
        },
    )?;
    send(&mut s, &result.message.serialize())?;
    Signal::confirm_for(s, &result.session_key, false, enroll, proof)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Approval {
    Once,
    Trust,
}

/// Only raised after the bound host has authenticated a decision for this
/// particular key. A closed socket or missing retry window is never a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustDenied {
    Paused,
    Removed,
}
impl std::fmt::Display for TrustDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Paused => "对方暂停了本机的免码访问，请对方恢复后重试",
            Self::Removed => "对方已移除本机的可信授权，可用长期密码或配对码重新申请",
        })
    }
}
impl std::error::Error for TrustDenied {}

pub enum Credential<'a> {
    Code(&'a str),
    Password(&'a str),
}

// Old clients only understand a public key as the reply. The third item
// explicitly opts in to a session-only grant inside the encrypted exchange.
#[derive(Deserialize)]
#[serde(untagged)]
enum Enrollment {
    Legacy(String, String),
    Current(String, String, String),
}

pub fn valid_key(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && s.bytes().any(|b| b != b'0')
}
pub use crate::device_name::valid_peer as valid_device_name;
#[derive(Serialize, Deserialize)]
pub struct Keys {
    pub public: String,
    private: String,
}
impl Keys {
    pub fn new() -> Result<Self> {
        let pair = snow::Builder::new(NOISE.parse()?).generate_keypair()?;
        Ok(Self {
            public: hex::encode(pair.public),
            private: hex::encode(pair.private),
        })
    }
    pub fn enroll(
        &self,
        mut socket: TcpStream,
        code: &str,
        name: &str,
    ) -> Result<(Signal, String)> {
        code_timeout(&socket)?;
        socket.write_all(&[ENROLL])?;
        let mut link = Signal::spake(socket, code, false, true)?;
        link.send(&serde_json::to_string(&(&self.public, name))?)?;
        let host = link.recv()?;
        ensure!(valid_key(&host), "未获得本机授权");
        Ok((link, host))
    }
    pub fn trust(
        &self,
        link: Signal,
        approve: impl FnOnce(&str, &str) -> Result<()>,
    ) -> Result<Signal> {
        self.review(link, false, |key, name, _| {
            approve(key, name)?;
            Ok(Approval::Trust)
        })
    }
    pub fn request_trust(
        &self,
        socket: TcpStream,
        credential: Credential<'_>,
        name: &str,
    ) -> Result<(Signal, Option<String>)> {
        self.request_device(socket, credential, name, None)
    }
    /// Reapply with this host's existing key so a suspended or still-active
    /// grant is updated in place. Keep the same identity checks as login.
    pub fn reapply(
        &self,
        socket: TcpStream,
        host: &str,
        password: &str,
        name: &str,
        target: Option<&str>,
    ) -> Result<(Signal, Option<String>)> {
        let relation = crate::identity::relation(host, &self.public, false)?;
        let pinned = crate::identity::pinned(&relation)?;
        let expected = bound_target(target, pinned.as_deref())?;
        let (link, id) =
            self.request_device(socket, Credential::Password(password), name, expected)?;
        ensure!(
            id.as_deref().is_none_or(|id| id == host),
            "被控设备的绑定密钥已变化"
        );
        Ok((link, id))
    }
    pub fn request_device(
        &self,
        mut socket: TcpStream,
        credential: Credential<'_>,
        name: &str,
        target: Option<&str>,
    ) -> Result<(Signal, Option<String>)> {
        if target.is_some() {
            socket.write_all(b"I")?;
        }
        let (mut link, method) = match credential {
            Credential::Code(code) => {
                code_timeout(&socket)?;
                socket.write_all(&[ENROLL])?;
                (
                    Signal::spake_for(
                        socket,
                        code,
                        false,
                        true,
                        target.map(|id| Proof::control(ENROLL, id)),
                    )?,
                    "code",
                )
            }
            Credential::Password(pass) => (
                password_exchange(
                    socket,
                    pass,
                    true,
                    target.map(|id| Proof::control(PASSWORD_ENROLL, id)),
                )?,
                "password",
            ),
        };
        link.send(&serde_json::to_string(&(&self.public, name, method))?)?;
        let host = link.recv()?;
        if host == "once" {
            return Ok((link, None));
        }
        ensure!(valid_key(&host), "未获得本机授权");
        Ok((link, Some(host)))
    }
    pub fn review(
        &self,
        mut link: Signal,
        password: bool,
        approve: impl FnOnce(&str, &str, bool) -> Result<Approval>,
    ) -> Result<Signal> {
        let (key, name, allow_once) = match serde_json::from_str(&link.recv()?)? {
            Enrollment::Legacy(k, n) if !password => (k, n, false),
            Enrollment::Current(k, n, method) => {
                ensure!(method == if password { "password" } else { "code" });
                (k, n, true)
            }
            _ => anyhow::bail!("invalid enrollment"),
        };
        ensure!(valid_key(&key) && valid_device_name(&name));
        match approve(&key, &name, allow_once)? {
            Approval::Once => {
                ensure!(allow_once);
                link.send("once")?;
            }
            Approval::Trust => link.send(&self.public)?,
        }
        Ok(link)
    }
    pub fn login(&self, mut s: TcpStream, host: &str, retry: bool) -> Result<Signal> {
        code_timeout(&s)?;
        s.write_all(&[if retry { RETRY } else { TRUSTED }])?;
        s.write_all(&hex::decode(&self.public)?)?;
        self.handshake(s, host, false, retry, None, None)
    }
    pub fn login_device(
        &self,
        mut s: TcpStream,
        host: &str,
        retry: bool,
        target: Option<&str>,
    ) -> Result<Signal> {
        let rel = crate::identity::relation(host, &self.public, false)?;
        let pinned = crate::identity::pinned(&rel)?;
        let Some(expected) = bound_target(target, pinned.as_deref())? else {
            return self.login(s, host, retry);
        };
        code_timeout(&s)?;
        let tag = if retry { RETRY } else { TRUSTED };
        s.write_all(&[b'I', tag])?;
        s.write_all(&hex::decode(&self.public)?)?;
        let proof = Proof::trusted(tag, host, &self.public, expected)?;
        let mut link = self.handshake(s, host, false, retry, Some(proof), None)?;
        link.bind_identity(host, &self.public, !retry)?;
        Ok(link)
    }
    pub fn accept(
        &self,
        s: TcpStream,
        allowed: &[String],
        retry: bool,
    ) -> Result<(Signal, String)> {
        code_timeout(&s)?;
        self.accept_device(s, retry, false, |key| {
            ensure!(allowed.iter().any(|k| k == key));
            Ok(None)
        })
    }
    pub fn accept_device(
        &self,
        mut s: TcpStream,
        retry: bool,
        identity: bool,
        check: impl FnOnce(&str) -> Result<Option<TrustDenied>>,
    ) -> Result<(Signal, String)> {
        code_timeout(&s)?;
        let mut key = [0; 32];
        s.read_exact(&mut key)?;
        let key = hex::encode(key);
        let denied = check(&key)?;
        let rel = crate::identity::relation(&self.public, &key, true)?;
        let pinned = crate::identity::pinned(&rel)?;
        ensure!(identity || pinned.is_none(), "已关联设备不能降级");
        let proof = if identity {
            Some(Proof::trusted(
                if retry { RETRY } else { TRUSTED },
                &self.public,
                &key,
                pinned.as_deref().unwrap_or(""),
            )?)
        } else {
            None
        };
        Ok((self.handshake(s, &key, true, retry, proof, denied)?, key))
    }
    fn handshake(
        &self,
        mut s: TcpStream,
        peer: &str,
        server: bool,
        retry: bool,
        proof: Option<Proof>,
        mut denied: Option<TrustDenied>,
    ) -> Result<Signal> {
        ensure!(valid_key(peer));
        let local = hex::decode(&self.private)?;
        let remote = hex::decode(peer)?;
        let builder = snow::Builder::new(NOISE.parse()?)
            .prologue(if retry {
                b"mini-remote/retry/v2"
            } else {
                b"mini-remote/trusted/v2"
            })?
            .local_private_key(&local)?
            .remote_public_key(&remote)?;
        let mut buf = [0; 1024];
        // Deliver a fresh signaling secret inside KK's authenticated second
        // payload. Signal confirmation proves liveness before granting access.
        // Success retains the original 32-byte Noise KK payload. The encrypted
        // 33rd byte is a refusal. Older clients reject this length. Both sides
        // must finish confirmation (including any pinned identity) before
        // surfacing a refusal. No refused link reaches binding or SDP.
        let mut payload = [0; 33];
        if server {
            let mut state = builder.build_responder()?;
            ensure!(state.read_message(&recv(&mut s)?, &mut buf)? == 0);
            payload[..32].copy_from_slice(&rand::random::<[u8; 32]>());
            let len = match denied {
                None => 32,
                Some(reason) => {
                    payload[32] = match reason {
                        TrustDenied::Paused => 1,
                        TrustDenied::Removed => 2,
                    };
                    33
                }
            };
            let n = state.write_message(&payload[..len], &mut buf)?;
            send(&mut s, &buf[..n])?;
        } else {
            let mut state = builder.build_initiator()?;
            let n = state.write_message(&[], &mut buf)?;
            send(&mut s, &buf[..n])?;
            let n = state.read_message(&recv(&mut s)?, &mut buf)?;
            denied = match &buf[..n] {
                bytes if bytes.len() == 32 => None,
                bytes if bytes.len() == 33 && bytes[32] == 1 => Some(TrustDenied::Paused),
                bytes if bytes.len() == 33 && bytes[32] == 2 => Some(TrustDenied::Removed),
                _ => anyhow::bail!("invalid trust response"),
            };
            payload[..n].copy_from_slice(&buf[..n]);
        }
        let link = Signal::confirm_for(s, &payload[..32], server, false, proof)?;
        if let Some(reason) = denied {
            return Err(reason.into());
        }
        Ok(link)
    }
}

pub fn accept_enrollment(socket: TcpStream, code: &str) -> Result<Signal> {
    Signal::spake(socket, code, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    fn sockets() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (s, l.accept().unwrap().0)
    }
    fn tag(s: &mut TcpStream) -> u8 {
        let mut b = [0];
        s.read_exact(&mut b).unwrap();
        b[0]
    }
    fn exchange(mut link: Signal, server: bool) -> Result<()> {
        if server {
            link.send("offer")?;
            ensure!(link.recv()? == "answer");
        } else {
            ensure!(link.recv()? == "offer");
            link.send("answer")?;
        }
        ensure!(link.send("extra").is_err());
        Ok(())
    }
    #[test]
    fn password_limits_count_unicode_characters() {
        assert!(!valid_password("密码abc"));
        assert!(valid_password("123456"));
        assert!(valid_password(&"字".repeat(128)));
        assert!(!valid_password(&"字".repeat(129)));
        assert!(!valid_password("      "));
        assert!(!valid_password("abc\tde"));
    }
    #[test]
    fn password_change_and_wrong_password() -> Result<()> {
        let pass = " 密码12 ";
        let saved = serde_json::to_string(&PasswordFile::register(pass)?)?;
        assert!(!saved.contains(pass));
        for (record, expected) in [
            (serde_json::from_str::<PasswordFile>(&saved)?, true),
            (PasswordFile::register("new-long-password")?, false),
        ] {
            let (c, mut s) = sockets();
            let server = std::thread::spawn(move || {
                assert_eq!(tag(&mut s), PASSWORD);
                exchange(record.accept(s)?, true)
            });
            assert_eq!(
                password_login(c, pass)
                    .and_then(|l| exchange(l, false))
                    .is_ok(),
                expected
            );
            assert_eq!(server.join().unwrap().is_ok(), expected);
        }
        Ok(())
    }
    #[test]
    fn enrollment_requires_explicit_trust_for_both_credentials() -> Result<()> {
        let host = Keys::new()?;
        let client = Keys::new()?;
        let pass = "test password";
        let file = PasswordFile::register(pass)?;
        for password in [false, true] {
            for decision in [None, Some(Approval::Once), Some(Approval::Trust)] {
                let (c, mut s) = sockets();
                std::thread::scope(|scope| -> Result<()> {
                    let server = scope.spawn(|| -> Result<()> {
                        let link = if password {
                            assert_eq!(tag(&mut s), PASSWORD_ENROLL);
                            file.accept_enrollment(s)?
                        } else {
                            assert_eq!(tag(&mut s), ENROLL);
                            accept_enrollment(s, "12345678")?
                        };
                        let link = host.review(link, password, |key, name, once| {
                            assert_eq!(key, client.public);
                            assert_eq!(name, "书房 水獭");
                            assert!(once);
                            decision.ok_or_else(|| anyhow::anyhow!("denied"))
                        })?;
                        exchange(link, true)
                    });
                    let auth = if password {
                        Credential::Password(pass)
                    } else {
                        Credential::Code("12345678")
                    };
                    let result = client.request_trust(c, auth, "书房 水獭");
                    if let Some(grant) = decision {
                        let (link, saved) = result?;
                        assert_eq!(
                            saved.as_ref(),
                            (grant == Approval::Trust).then_some(&host.public)
                        );
                        exchange(link, false)?;
                        server.join().unwrap()?;
                    } else {
                        assert!(result.is_err());
                        assert_eq!(server.join().unwrap().unwrap_err().to_string(), "denied");
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
    #[test]
    fn ordinary_password_and_enrollment_are_not_interchangeable() -> Result<()> {
        let pass = "sample-password";
        let file = PasswordFile::register(pass)?;
        for (caller, receiver, value) in [
            (true, false, pass),
            (false, true, pass),
            (true, true, "wrong-password"),
        ] {
            let (c, mut s) = sockets();
            std::thread::scope(|scope| {
                let server = scope.spawn(|| {
                    assert_eq!(tag(&mut s), if caller { PASSWORD_ENROLL } else { PASSWORD });
                    file.authenticate(s, receiver, None)
                });
                assert!(password_exchange(c, value, caller, None).is_err());
                assert!(server.join().unwrap().is_err());
            });
        }
        Ok(())
    }
    #[test]
    fn only_authenticated_denials_change_trust() -> Result<()> {
        let host = Keys::new()?;
        let other = Keys::new()?;
        let client = Keys::new()?;
        for reason in [TrustDenied::Paused, TrustDenied::Removed] {
            for retry in [true, false] {
                for responder in [&host, &other] {
                    let (c, mut s) = sockets();
                    std::thread::scope(|scope| {
                        let server = scope.spawn(|| {
                            assert_eq!(tag(&mut s), if retry { RETRY } else { TRUSTED });
                            responder.accept_device(s, retry, false, |_| Ok(Some(reason)))
                        });
                        let error = client.login(c, &host.public, retry).err().unwrap();
                        let expected = (responder.public == host.public).then_some(reason);
                        assert_eq!(error.downcast_ref::<TrustDenied>().copied(), expected);
                        assert!(server.join().unwrap().is_err());
                    });
                }
            }
        }
        Ok(())
    }
    #[test]
    fn enrollment_then_trusted_only_with_matching_keys() -> Result<()> {
        let host = Keys::new()?;
        let client = Keys::new()?;
        let (c, mut s) = sockets();
        std::thread::scope(|scope| -> Result<()> {
            let h = &host;
            let key = &client.public;
            let server = scope.spawn(move || {
                assert_eq!(tag(&mut s), ENROLL);
                let link = h.trust(accept_enrollment(s, "12345678")?, |k, n| {
                    ensure!(k == key && n == "PC");
                    Ok(())
                })?;
                exchange(link, true)
            });
            let (link, id) = client.enroll(c, "12345678", "PC")?;
            assert_eq!(id, host.public);
            exchange(link, false)?;
            server.join().unwrap()
        })?;
        for case in 0..6 {
            let (c, mut s) = sockets();
            let allowed = if case == 1 {
                vec![]
            } else {
                vec![client.public.clone()]
            };
            let h = if case == 2 {
                Keys::new()?
            } else {
                serde_json::from_str(&serde_json::to_string(&host)?)?
            };
            let server = std::thread::spawn(move || {
                assert_eq!(tag(&mut s), if case >= 4 { RETRY } else { TRUSTED });
                exchange(h.accept(s, &allowed, case == 4)?.0, true)
            });
            let mut fake = Keys::new()?;
            fake.public = client.public.clone();
            let caller = if case == 3 { &fake } else { &client };
            assert_eq!(
                caller
                    .login(c, &host.public, case >= 4)
                    .and_then(|l| exchange(l, false))
                    .is_ok(),
                case == 0 || case == 4
            );
            assert_eq!(server.join().unwrap().is_ok(), case == 0 || case == 4);
        }
        Ok(())
    }
}
