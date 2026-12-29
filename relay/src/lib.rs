//! Pair two outbound TCP connections. Relay admission is independent of the
//! desktop's OPAQUE/Noise login. Neither endpoint sends a reusable code.
use anyhow::{bail, ensure, Context, Result};
use base64::prelude::*;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    str::FromStr,
    time::{Duration, Instant},
};

mod registration;
pub use registration::Registration;

const HOST_PREFIX: &str = "mini-remote:host:1:";
const JOIN_PREFIX: &str = "mini-remote:relay:1:";
const HANDSHAKE: Duration = Duration::from_secs(5);
const HEARTBEAT: Duration = Duration::from_secs(10);
const MAGIC: &[u8; 4] = b"MRR1";
const HOST: u8 = b'H';
const JOIN: u8 = b'J';
const CHECK: u8 = b'C';
const WAIT: u8 = b'W';
const PING: u8 = b'?';
const PONG: u8 = b'!';
const PAIR: u8 = b'P';
const BUSY: u8 = b'B';
const OFFLINE: u8 = b'O';
type Key = [u8; 32];
type Route = [u8; 16];
type Mac256 = Hmac<Sha256>;

fn mac(key: &Key, label: &[u8], data: &[&[u8]]) -> Mac256 {
    let mut h = Mac256::new_from_slice(key).expect("HMAC-SHA256 key");
    h.update(b"mini-remote/relay/1/");
    h.update(label);
    for part in data {
        h.update(part);
    }
    h
}

fn address(addr: SocketAddrV4) -> Result<SocketAddrV4> {
    let ip = addr.ip();
    ensure!(
        addr.port() != 0 && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast(),
        "中继地址应为 IPv4 单播地址和端口"
    );
    Ok(addr)
}

fn parse(code: &str, prefix: &str) -> Option<(SocketAddrV4, Key)> {
    if code.len() > 100 {
        return None;
    }
    let (addr, key) = code.strip_prefix(prefix)?.rsplit_once(':')?;
    let addr = address(addr.parse().ok()?).ok()?;
    let key = BASE64_URL_SAFE_NO_PAD.decode(key).ok()?.try_into().ok()?;
    (key != [0; 32]).then_some((addr, key))
}

/// Treat both codes as secrets. In particular, do not derive Debug or include
/// the input in parse errors, logs, or the desktop status object.
#[derive(Clone)]
pub struct Host {
    addr: SocketAddrV4,
    key: Key,
}

impl Host {
    pub fn generate(addr: SocketAddrV4) -> Result<Self> {
        Ok(Self {
            addr: address(addr)?,
            key: rand::random(),
        })
    }
    pub fn address(&self) -> SocketAddrV4 {
        self.addr
    }
    pub fn code(&self) -> String {
        format!(
            "{HOST_PREFIX}{}:{}",
            self.addr,
            BASE64_URL_SAFE_NO_PAD.encode(self.key)
        )
    }
    pub fn join(&self) -> Join {
        Join {
            addr: self.addr,
            key: mac(&self.key, b"viewer", &[])
                .finalize()
                .into_bytes()
                .into(),
        }
    }
    /// A check does not consume the waiting connection or start a desktop login.
    pub fn online(&self) -> Result<bool> {
        let mut socket = connect(self.addr, None)?;
        authenticate(&mut socket, CHECK, self.join().route(), &self.key)?;
        match byte(&mut socket)? {
            WAIT => Ok(true),
            OFFLINE => Ok(false),
            _ => bail!("中继状态异常"),
        }
    }
}

impl FromStr for Host {
    type Err = anyhow::Error;
    fn from_str(code: &str) -> Result<Self> {
        let (addr, key) = parse(code, HOST_PREFIX).context("中继注册码无效，请粘贴被控端注册码")?;
        Ok(Self { addr, key })
    }
}

impl serde::Serialize for Host {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.code())
    }
}
impl<'de> serde::Deserialize<'de> for Host {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

pub struct Join {
    addr: SocketAddrV4,
    key: Key,
}
impl FromStr for Join {
    type Err = anyhow::Error;
    fn from_str(code: &str) -> Result<Self> {
        let (addr, key) = parse(code, JOIN_PREFIX).context("中继连接码无效，请从被控端重新复制")?;
        Ok(Self { addr, key })
    }
}
impl Join {
    pub fn code(&self) -> String {
        format!(
            "{JOIN_PREFIX}{}:{}",
            self.addr,
            BASE64_URL_SAFE_NO_PAD.encode(self.key)
        )
    }
    pub fn address(&self) -> SocketAddrV4 {
        self.addr
    }
    fn route(&self) -> Route {
        Sha256::digest(self.key)[..16].try_into().unwrap()
    }
    pub fn connect(&self, track: impl FnOnce(&TcpStream) -> Result<()>) -> Result<TcpStream> {
        let mut socket = connect(self.addr, None)?;
        track(&socket)?;
        authenticate(&mut socket, JOIN, self.route(), &self.key)?;
        match byte(&mut socket).context("中继配对失败，请重试")? {
            PAIR => Ok(socket),
            OFFLINE | BUSY => Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "被控端未登记或中继繁忙，请检查远控服务和访问授权",
            )
            .into()),
            _ => bail!("中继响应无效"),
        }
    }
}

fn connect(addr: SocketAddrV4, source: Option<Ipv4Addr>) -> Result<TcpStream> {
    use socket2::{Domain, Socket, Type};
    let socket = Socket::new(Domain::IPV4, Type::STREAM, None)?;
    if let Some(ip) = source {
        socket.bind(&SocketAddrV4::new(ip, 0).into())?;
    }
    socket
        .connect_timeout(&addr.into(), HANDSHAKE)
        .context("无法连接中继，请检查地址、端口和网络")?;
    let socket: TcpStream = socket.into();
    setup(&socket)?;
    Ok(socket)
}

fn setup(socket: &TcpStream) -> std::io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(HANDSHAKE))?;
    socket.set_write_timeout(Some(HANDSHAKE))
}
fn byte(socket: &mut TcpStream) -> std::io::Result<u8> {
    let mut b = [0];
    socket.read_exact(&mut b)?;
    Ok(b[0])
}

// Bound the entire pre-authentication exchange, including slow partial writes.
fn read_before(socket: &mut TcpStream, mut out: &mut [u8], end: Instant) -> Result<()> {
    while !out.is_empty() {
        let remaining = end
            .checked_duration_since(Instant::now())
            .context("中继认证超时")?;
        socket.set_read_timeout(Some(remaining))?;
        let n = socket.read(out)?;
        ensure!(n > 0, "中继连接已关闭");
        out = &mut out[n..];
    }
    Ok(())
}

const HELLO_LEN: usize = 4 + 1 + 16 + 32;
fn authenticate(socket: &mut TcpStream, role: u8, route: Route, key: &Key) -> Result<()> {
    let mut hello = [0; HELLO_LEN];
    hello[..4].copy_from_slice(MAGIC);
    hello[4] = role;
    hello[5..21].copy_from_slice(&route);
    hello[21..].copy_from_slice(&rand::random::<Key>());
    socket.write_all(&hello)?;
    let mut answer = [0; 64];
    read_before(socket, &mut answer, Instant::now() + HANDSHAKE)
        .context("中继未响应，请检查中继配置")?;
    socket.set_read_timeout(Some(HANDSHAKE))?;
    let (nonce, proof) = answer.split_at(32);
    mac(key, b"server", &[&hello, nonce])
        .verify_slice(proof)
        .map_err(|_| anyhow::anyhow!("无法验证中继，请检查连接码或注册码"))?;
    socket.write_all(
        &mac(key, b"client", &[&hello, nonce])
            .finalize()
            .into_bytes(),
    )?;
    Ok(())
}

// The server lives in a separate binary and never depends on mini-core,
// capture backends, WebRTC, device private keys or desktop credentials.
#[doc(hidden)]
pub mod server;
