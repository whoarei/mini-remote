//! Device conversations. Noise XX encrypts the link but does not certify
//! the device name or IP. Desktop permissions remain separate.
use crate::signaling::is_device_ipv4;
use anyhow::{bail, ensure, Context, Result};
use base64::prelude::*;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::Path,
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
// The emulator's host alias must never connect to a running desktop client during tests.
#[cfg(all(target_os = "android", feature = "android-lab"))]
pub(crate) const PORT: u16 = 58422;
#[cfg(not(all(target_os = "android", feature = "android-lab")))]
pub(crate) const PORT: u16 = 47322;
mod introduction;
pub(crate) mod photos;
pub mod request;
mod storage;
#[cfg(test)]
mod tests;
mod transfer;
#[cfg(any(windows, target_os = "linux"))]
pub use transfer::desktop;
use transfer::{Job, Outbound};
mod verify;
const CHAT_VERSION: u64 = 4;
const MAX_SIZE: u64 = 16 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 16;
const NOISE: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
type Emit = Arc<dyn Fn(Value) + Send + Sync>;
enum Event {
    Local(Value),
    Bytes(String, u64, Vec<u8>),
    Pump,
    Frame(Vec<u8>),
    Closed,
}
#[derive(Default)]
pub struct Hub {
    links: Mutex<HashMap<String, SyncSender<Event>>>,
    listener: Mutex<Option<mpsc::Sender<()>>>,
    introductions: Mutex<std::collections::HashSet<Ipv4Addr>>,
}
fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().context("missing field")
}
fn id() -> String {
    format!("{:032x}", rand::random::<u128>())
}
fn addr(a: std::net::SocketAddr) -> Result<Ipv4Addr> {
    match a.ip() {
        std::net::IpAddr::V4(ip) => Ok(ip),
        _ => bail!("IPv4 only"),
    }
}
fn other_device_hint() -> &'static str {
    if cfg!(target_os = "android") {
        "请使用其他设备的地址，跨网段请先点「跨网段添加」"
    } else {
        "请选择其他电脑，跨网段时请在「设备」页点「＋」发送添加请求"
    }
}
fn remote(ip: Ipv4Addr) -> bool {
    crate::signaling::direct::allowed(ip) && !crate::desktop::local().addresses.contains(&ip)
}
impl Hub {
    /// In-memory clipboard content only. Files with a path never cross UI IPC.
    pub fn file_bytes(&self, sid: &str, id: &str, offset: u64, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= transfer::BATCH);
        self.links
            .lock()
            .unwrap()
            .get(sid)
            .context("会话已关闭")?
            .try_send(Event::Bytes(id.to_owned(), offset, data.to_vec()))
            .map_err(|_| anyhow::anyhow!("会话繁忙"))
    }
    pub fn command(self: &Arc<Self>, v: Value, emit: Emit) -> Result<()> {
        match string(&v, "op")? {
            "save_copy" => {
                let sid = string(&v, "sid")?.to_owned();
                thread::spawn(move || {
                    let mut event = storage::copy(&v).unwrap_or_else(|_| json!({
                        "t":"error","id":v["id"],"message":"无法另存为，请检查源文件、扩展名或目标目录"
                    }));
                    event["sid"] = json!(sid);
                    emit(event);
                });
            }
            "listen" => {
                let mut slot = self.listener.lock().unwrap();
                if v["on"] == false {
                    slot.take();
                    return Ok(());
                }
                if slot.is_some() {
                    return Ok(());
                }
                let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))
                    .inspect_err(|_| crate::telemetry::log("receiver_failed", json!({})))?;
                listener.set_nonblocking(true)?;
                let (tx, rx) = mpsc::channel();
                *slot = Some(tx);
                crate::telemetry::log("receiver_ready", json!({}));
                let hub = Arc::downgrade(self);
                thread::spawn(move || {
                    while matches!(
                        rx.recv_timeout(Duration::from_millis(120)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        // Several desktops can refresh at the same time.
                        // Drain a bounded burst before the next stop check.
                        for _ in 0..16 {
                            let Ok((stream, a)) = listener.accept() else {
                                break;
                            };
                            if let (Some(h), Ok(ip)) = (hub.upgrade(), addr(a)) {
                                if is_device_ipv4(ip) {
                                    let _ = h.open(ip, Some(stream), emit.clone(), None);
                                }
                            }
                        }
                    }
                });
            }
            "direct_add" => self.start_introduction(&v, emit)?,
            "connect" => {
                let ip = string(&v, "ip")?.parse()?;
                ensure!(remote(ip), "{}", other_device_hint());
                let expected = v["expected"].as_str().unwrap_or("");
                ensure!(expected.is_empty() || crate::identity::valid(expected));
                let target = if v["identity"] == false && expected.is_empty() {
                    None
                } else {
                    Some(expected.to_owned())
                };
                self.open(ip, None, emit, target)?;
            }
            "stop" => {
                self.listener.lock().unwrap().take();
                let mut links = self.links.lock().unwrap();
                for tx in links.values() {
                    let _ = tx.try_send(Event::Local(json!({"op":"close"})));
                }
                links.clear();
            }
            _ => {
                let links = self.links.lock().unwrap();
                let tx = links.get(string(&v, "sid")?).context("会话已关闭")?;
                tx.try_send(Event::Local(v))
                    .map_err(|_| anyhow::anyhow!("会话繁忙"))?;
            }
        }
        Ok(())
    }
    fn open(
        self: &Arc<Self>,
        ip: Ipv4Addr,
        stream: Option<TcpStream>,
        emit: Emit,
        target: Option<String>,
    ) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(32);
        let mut links = self.links.lock().unwrap();
        ensure!(links.len() < 16, "会话已满");
        let restricted = stream.is_some() && !remote(ip);
        if restricted {
            // An unsaved, routed peer may only request an introduction.
            ensure!(!crate::desktop::local().addresses.contains(&ip));
            let mut pending = self.introductions.lock().unwrap();
            ensure!(pending.len() < 4 && pending.insert(ip));
        }
        let sid = id();
        links.insert(sid.clone(), tx.clone());
        let hub = Arc::downgrade(self);
        thread::spawn(move || {
            let notify = |mut event: Value| {
                event["sid"] = json!(sid);
                event["ip"] = json!(ip);
                emit(event);
            };
            let caller = stream.is_none();
            let mut silent = restricted;
            let result = (|| -> Result<()> {
                let s = match stream {
                    Some(s) => s,
                    None => TcpStream::connect_timeout(&(ip, PORT).into(), Duration::from_secs(5))?,
                };
                s.set_nonblocking(false)?;
                if !caller && (restricted || introduction::is_request(&s)?) {
                    silent = true;
                    return introduction::incoming(s, ip, rx, &notify);
                }
                if !caller && crate::signaling::direct::take_query(&s)? {
                    silent = true;
                    return crate::signaling::direct::answer_chat(&s);
                }
                run(
                    s,
                    caller,
                    tx,
                    rx,
                    &notify,
                    Some((&sid, ip)),
                    target.as_deref(),
                )
            })();
            if let Some(h) = hub.upgrade() {
                h.links.lock().unwrap().remove(&sid);
                if restricted {
                    h.introductions.lock().unwrap().remove(&ip);
                }
            }
            if silent {
                return;
            }
            let upgrade = result.as_ref().is_err_and(|e| e.is::<UpgradeRequired>());
            let mut closed = json!({"t":"closed","failed":result.is_err(),"out":caller,
                "upgrade":upgrade,"identity_error":!upgrade&&result.is_err()&&target.is_some()});
            if let Some(mismatch) = result
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<crate::identity::Mismatch>())
            {
                closed["conflict"] = json!({"expected":mismatch.expected,"actual":mismatch.actual});
            }
            notify(closed);
        });
        Ok(())
    }
}
fn read_frame(s: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len = [0; 2];
    s.read_exact(&mut len)?;
    let n = u16::from_be_bytes(len) as usize;
    ensure!(n > 0);
    let mut bytes = vec![0; n];
    s.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn send_frame(s: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    s.write_all(&u16::try_from(bytes.len())?.to_be_bytes())?;
    s.write_all(bytes)?;
    Ok(())
}
struct Channel {
    control_request: bool,
    socket: TcpStream,
    state: snow::TransportState,
    peer: Option<crate::identity::Peer>,
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}
impl Channel {
    fn send(&mut self, v: Value) -> Result<()> {
        self.send_bytes(&serde_json::to_vec(&v)?)
    }
    fn send_bytes(&mut self, data: &[u8]) -> Result<()> {
        // Coalesce the frame length and ciphertext into a single TCP write.
        let mut buf = vec![0; data.len() + 18];
        let n = self.state.write_message(data, &mut buf[2..])?;
        buf[..2].copy_from_slice(&u16::try_from(n)?.to_be_bytes());
        self.socket.write_all(&buf[..n + 2])?;
        Ok(())
    }
    fn decrypt(&mut self, b: &[u8]) -> Result<Vec<u8>> {
        let mut buf = vec![0; b.len()];
        let n = self.state.read_message(b, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }
    fn decode(&mut self, b: &[u8]) -> Result<Value> {
        Ok(serde_json::from_slice(&self.decrypt(b)?)?)
    }
}
#[derive(Debug)]
struct UpgradeRequired;
impl std::fmt::Display for UpgradeRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("会话协议版本不一致，请将两台设备的 mini-remote 都更新到最新版")
    }
}
impl std::error::Error for UpgradeRequired {}

fn check_ready(hello: &Value, version: u64) -> Result<()> {
    ensure!(
        hello["t"] == "ready" && hello["version"].is_u64(),
        "invalid chat greeting"
    );
    if hello["version"] != version {
        return Err(UpgradeRequired.into());
    }
    Ok(())
}
fn handshake(socket: TcpStream, caller: bool, target: Option<&str>) -> Result<Channel> {
    open_channel(socket, caller, target, false)
}
fn open_channel(
    mut socket: TcpStream,
    caller: bool,
    target: Option<&str>,
    mut control_request: bool,
) -> Result<Channel> {
    crate::signaling::handshake_timeout(&socket)?;
    // A zero frame is invalid on v2. Never reinterpret failed v3 as legacy.
    let mut initial = None;
    let modern = if caller {
        if control_request {
            ensure!(target.is_some());
            socket.write_all(b"\0\0MRQ")?;
        } else if target.is_some() {
            socket.write_all(b"\0\0MR3")?;
        }
        target.is_some()
    } else {
        let mut size = [0; 2];
        socket.read_exact(&mut size)?;
        let n = u16::from_be_bytes(size) as usize;
        if n == 0 {
            let mut magic = [0; 3];
            socket.read_exact(&mut magic)?;
            control_request = &magic == b"MRQ";
            ensure!(control_request || &magic == b"MR3");
            true
        } else {
            ensure!(n == 32);
            let mut first = vec![0; n];
            socket.read_exact(&mut first)?;
            initial = Some(first);
            false
        }
    };
    let purpose = if control_request {
        Purpose::Control
    } else if modern {
        Purpose::Chat
    } else {
        Purpose::Legacy
    };
    establish(socket, caller, target, initial, purpose)
}

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Legacy,
    Chat,
    Control,
    Introduction,
}

fn establish(
    mut socket: TcpStream,
    caller: bool,
    target: Option<&str>,
    mut initial: Option<Vec<u8>>,
    purpose: Purpose,
) -> Result<Channel> {
    let control_request = purpose == Purpose::Control;
    let builder = snow::Builder::new(NOISE.parse()?);
    let pair = builder.generate_keypair()?;
    let builder = builder
        .local_private_key(&pair.private)?
        .prologue(match purpose {
            Purpose::Introduction => b"mini-remote/direct/1",
            Purpose::Control => b"mini-remote/request/1",
            Purpose::Chat => b"mini-remote/share/3",
            Purpose::Legacy => b"mini-remote/share/2",
        })?;
    let mut state = if caller {
        builder.build_initiator()?
    } else {
        builder.build_responder()?
    };
    let mut buf = [0; 256];
    for sending in [caller, !caller, caller] {
        if sending {
            let n = state.write_message(&[], &mut buf)?;
            send_frame(&mut socket, &buf[..n])?
        } else {
            let input = match initial.take() {
                Some(first) => first,
                None => read_frame(&mut socket)?,
            };
            ensure!(state.read_message(&input, &mut buf)? == 0)
        }
    }
    let digest: [u8; 32] = state.get_handshake_hash().try_into()?;
    let mut channel = Channel {
        control_request,
        peer: None,
        socket,
        state: state.into_transport_mode()?,
    };
    // Wait for both sides to complete the handshake before releasing a queued send.
    if purpose != Purpose::Legacy {
        let peer = crate::identity::authenticate(
            caller,
            &digest,
            match purpose {
                Purpose::Introduction => b"direct/1",
                Purpose::Control => b"request/1",
                _ => b"chat/3",
            },
            target.unwrap_or(""),
            |msg| {
                channel.send(json!({"proof":hex::encode(msg)}))?;
                let f = read_frame(&mut channel.socket)?;
                ensure!(f.len() <= 4096);
                let data = channel.decode(&f)?;
                Ok(hex::decode(string(&data, "proof")?)?)
            },
        )?;
        channel.peer = Some(peer);
    }
    // Keep the authenticated preface so both directions can recognize old
    // peers before offering any content. MRQ is a separate control protocol.
    let version = match purpose {
        Purpose::Introduction => 1,
        Purpose::Control => 3,
        _ => CHAT_VERSION,
    };
    channel.send(json!({"t":"ready","version":version}))?;
    let frame = read_frame(&mut channel.socket)?;
    check_ready(&channel.decode(&frame)?, version)?;
    Ok(channel)
}
fn run(
    socket: TcpStream,
    caller: bool,
    tx: SyncSender<Event>,
    rx: Receiver<Event>,
    emit: &dyn Fn(Value),
    archive: Option<(&str, Ipv4Addr)>,
    target: Option<&str>,
) -> Result<()> {
    let local = addr(socket.local_addr()?)?;
    let mut channel = handshake(socket, caller, target)?;
    channel
        .socket
        .set_read_timeout(Some(Duration::from_secs(90)))?;
    let mut reader = channel.socket.try_clone()?;
    // Reserve half the bounded event queue for UI actions (notably pause
    // and cancel) even when the disk is slower than the incoming stream.
    let (permit, permits) = mpsc::sync_channel(16);
    for _ in 0..16 {
        permit.send(())?;
    }
    thread::spawn(move || {
        while let Ok(frame) = read_frame(&mut reader) {
            if permits.recv().is_err() || tx.send(Event::Frame(frame)).is_err() {
                return;
            }
        }
        let _ = tx.send(Event::Closed);
    });
    if channel.control_request {
        ensure!(!caller);
        return request::incoming(channel, local, rx, emit);
    }
    let mut peer = channel.peer.take();
    let mut verify = verify::Check::default();
    let mut ready = json!({"t":"ready","local":local,"out":caller});
    if let Some(p) = peer.as_ref() {
        let _ = crate::storage::seen(&p.id);
        ready["peer"] = json!(p.id);
        ready["verified"] = json!(p.verified);
        ready["binding"] = json!(hex::encode(p.binding));
    }
    emit(ready);
    let mut flow = Flow::new(caller);
    let mut files = HashMap::<String, Value>::new();
    let mut warned = false;
    let start = Instant::now();
    let mut ping = start;
    let mut window = start;
    let mut count = 0;
    let mut tick = start;
    let mut received = 0;
    loop {
        if ping.elapsed() >= Duration::from_secs(15) {
            channel.send(json!({"t":"ping"}))?;
            ping = Instant::now();
        }
        if tick.elapsed() >= transfer::SAMPLE {
            tick = Instant::now();
            flow.progress(tick, emit);
        }
        // Never wait for a round trip while there is credit. Interleave both
        // directions and control events, even on a permanently busy socket.
        let event = if flow.writable() {
            if received >= 2 {
                Event::Pump
            } else {
                rx.try_recv().unwrap_or(Event::Pump)
            }
        } else {
            match rx.recv_timeout(transfer::SAMPLE) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => return Ok(()),
            }
        };
        // Collect only the normalized local events. Never persist raw peer frames,
        // sharing tickets, blob IDs or clipboard operations.
        let pending = std::cell::RefCell::new(Vec::new());
        let capture = |v: Value| {
            if archive.is_some()
                && matches!(v["t"].as_str(), Some("text" | "file" | "done" | "cancel"))
            {
                pending.borrow_mut().push(json!({"t":v["t"],"id":v["id"],"text":v["text"],"out":v["out"],
                "name":v["name"],"size":v["size"],"image":v["image"],"path":v["path"],"error":v["error"]}));
            }
            emit(v)
        };
        let reply = match event {
            Event::Closed => return Ok(()),
            Event::Pump => {
                received = 0;
                match flow.pump(&capture) {
                    Some(Outbound::Data(bytes)) => {
                        channel.send_bytes(&bytes)?;
                        None
                    }
                    Some(Outbound::Cancel(v)) => Some(v),
                    None => None,
                }
            }
            Event::Bytes(id, offset, data) => flow.supply(&id, offset, data, &capture),
            Event::Local(v) => {
                if v["op"] == "close" {
                    return Ok(());
                }
                if v["op"].as_str().is_some_and(|s| s.starts_with("verify_")) {
                    verify.step(true, &v, peer.as_mut().context("旧版无法核验")?, emit)?
                } else if v["op"] == "text" && v["request"].is_u64() {
                    // A local UI receipt is issued only after the encrypted write succeeds.
                    // Never serialize the receipt number onto the peer channel.
                    let request = v["request"].clone();
                    let local = std::cell::RefCell::new(None);
                    if let Some(frame) = flow.local(v, &|e| *local.borrow_mut() = Some(e))? {
                        channel.send(frame)?;
                    }
                    if let Some(mut e) = local.into_inner() {
                        e["request"] = request;
                        capture(e);
                    }
                    None
                } else {
                    flow.local(v, &capture)?
                }
            }
            Event::Frame(b) => {
                let _ = permit.send(());
                received = (received + 1).min(2);
                let plain = channel.decrypt(&b)?;
                if plain.first() == Some(&transfer::DATA) {
                    flow.receive(&plain, &capture)?
                } else {
                    let v: Value = serde_json::from_slice(&plain)?;
                    if v["t"] == "ping" {
                        continue;
                    }
                    if v["t"] != "window" {
                        if window.elapsed() >= Duration::from_secs(1) {
                            window = Instant::now();
                            count = 0
                        }
                        count += 1;
                        ensure!(count <= 100, "too many messages");
                    }
                    if v["t"] == "verify" {
                        verify.step(false, &v, peer.as_mut().context("旧版无法核验")?, emit)?
                    } else {
                        flow.peer(v, &capture)?
                    }
                }
            }
        };
        if let Some(v) = reply {
            channel.send(v)?;
        }
        if let Some((sid, ip)) = archive {
            for mut e in pending.into_inner() {
                let id = e["id"].as_str().unwrap_or("").to_owned();
                if e["t"] == "file" {
                    files.insert(id, e);
                    continue;
                }
                let mut kind = "chat";
                let mut picture = None;
                if e["t"] != "text" {
                    let Some(offer) = files.remove(&id) else {
                        continue;
                    };
                    if offer["image"] == true {
                        if e["t"] != "done" {
                            continue;
                        }
                        picture = flow.images.original(&id);
                    } else {
                        kind = "transfer";
                    }
                    for key in ["out", "size", "name"] {
                        e[key] = offer[key].clone();
                    }
                }
                e["ip"] = json!(ip);
                e["session"] = json!(sid);
                if let Some(p) = &peer {
                    e["peer"] = json!(p.id);
                    e["verified"] = json!(p.verified_now());
                    e["version"] = json!(2);
                }
                if crate::storage::history::record(kind, e, picture).is_err() && !warned {
                    warned = true;
                    emit(
                        json!({"t":"error","message":"本次会话有记录未能保存，请检查存储空间和密钥"}),
                    );
                }
            }
        }
    }
}
pub(crate) fn save_archived_picture(
    name: &str,
    bytes: &[u8],
    dir: &Value,
) -> Result<std::path::PathBuf> {
    ensure!(valid_name(name) && photos::supported(name, bytes));
    photos::render(bytes, 1)?;
    let mut output = storage::Destination::new(&json!({"dir":dir}), name)?;
    output.file.write_all(bytes)?;
    output.finish()
}
fn valid_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 220
        && !name.ends_with(['.', ' '])
        && !name.chars().any(|c| {
            c.is_control()
                || "<>:\"/\\|?*".contains(c)
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !(stem.starts_with("COM") || stem.starts_with("LPT"))
            .then_some(&stem)
            .is_some_and(|s| {
                s.chars().count() == 4
                    && s.ends_with([
                        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
                    ])
            })
}
fn valid_text(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 8192
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
}
struct Flow {
    images: photos::Photos,
    caller: bool,
    next: u64,
    last_peer: u64,
    files: HashMap<String, Job>,
    senders: VecDeque<String>,
    offered: Option<(String, bool)>,
    invited: Option<(String, bool)>,
}
impl Flow {
    fn image_capacity(&self, size: u64) -> bool {
        size > 0
            && size <= photos::MAX_IMAGE
            && self
                .files
                .values()
                .filter(|j| j.picture.is_some())
                .map(|j| j.size)
                .sum::<u64>()
                + size
                <= 32 * 1024 * 1024
    }
    fn new(caller: bool) -> Self {
        Self {
            images: photos::Photos::default(),
            caller,
            next: 0,
            last_peer: 0,
            files: HashMap::new(),
            senders: VecDeque::new(),
            offered: None,
            invited: None,
        }
    }
    fn local(&mut self, v: Value, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        let op = string(&v, "op")?;
        match op {
            "preview" | "copy_image" | "save_image" => {
                let id = string(&v, "id")?;
                if self.images.open(id, op, &v, emit).is_err() {
                    emit(
                        json!({"t":"error","id":id,"message":"无法处理图片，请检查会话、扩展名或保存目录"}),
                    );
                }
                Ok(None)
            }
            "text" => {
                let text = string(&v, "text")?;
                if !valid_text(text) {
                    emit(json!({"t":"error","message":"文字内容无效或超过 8 KiB"}));
                    return Ok(None);
                }
                emit(json!({"t":"text","text":text,"out":true}));
                Ok(Some(json!({"t":"text","text":text})))
            }
            "file" => {
                if self.files.len() >= MAX_FILES {
                    emit(json!({"t":"error","message":"待处理文件已达上限","blob":v["blob"]}));
                    return Ok(None);
                }
                let create = || -> Result<Job> {
                    if let Some(path) = v["path"].as_str() {
                        let path = Path::new(path);
                        ensure!(path.symlink_metadata()?.is_file());
                        let f = File::open(path)?;
                        let mut j = Job::new(
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .context("name")?
                                .to_owned(),
                            f.metadata()?.len(),
                            true,
                        )?;
                        j.source = Some(f);
                        Ok(j)
                    } else {
                        let mut j = Job::new(
                            string(&v, "name")?.to_owned(),
                            v["size"].as_u64().context("size")?,
                            true,
                        )?;
                        j.blob = Some(string(&v, "blob")?.to_owned());
                        Ok(j)
                    }
                };
                let Ok(mut j) = create() else {
                    emit(
                        json!({"t":"error","message":"文件不可用，请检查名称、权限或大小（上限 16 GiB）","blob":v["blob"]}),
                    );
                    return Ok(None);
                };
                let mut head = [0u8; 16];
                let header = if let Some(f) = j.source.as_mut() {
                    let n = f.read(&mut head)?;
                    f.rewind()?;
                    head[..n].to_vec()
                } else {
                    v["head"]
                        .as_str()
                        .and_then(|h| BASE64_STANDARD.decode(h).ok())
                        .unwrap_or_default()
                };
                let picture = self.image_capacity(j.size) && photos::supported(&j.name, &header);
                if picture {
                    j.picture = Some(Vec::new())
                }
                self.next += 1;
                let id = (self.next * 2 + self.caller as u64).to_string();
                emit(
                    json!({"t":"file","id":id,"name":j.name,"size":j.size,"out":true,"blob":j.blob,"source":v["path"],"image":picture}),
                );
                let offer = json!({"t":"file","id":id,"name":j.name,"size":j.size,"image":picture});
                self.senders.push_back(id.clone());
                self.files.insert(id, j);
                Ok(Some(offer))
            }
            "screen" => {
                let id = id();
                let screen = v["screen"].as_u64().context("screen")?;
                ensure!((1..=16).contains(&screen));
                self.offered = Some((id.clone(), false));
                emit(json!({"t":"screen","id":id,"screen":screen,"out":true}));
                Ok(Some(json!({"t":"screen","id":id,"screen":screen})))
            }
            "answer" => {
                let id = string(&v, "id")?;
                if self.invited.as_ref().is_none_or(|(k, yes)| k != id || *yes) {
                    return Ok(None);
                }
                let yes = v["yes"] == true;
                self.invited = yes.then(|| (id.to_owned(), true));
                Ok(Some(json!({"t":"answer","id":id,"yes":yes})))
            }
            "ticket" => {
                let id = string(&v, "id")?;
                if self
                    .offered
                    .as_ref()
                    .is_none_or(|(k, yes)| k != id || !*yes)
                {
                    return Ok(None);
                }
                self.offered = None;
                let key = string(&v, "key")?;
                ensure!(crate::access::valid_key(key));
                Ok(Some(json!({"t":"ticket","id":id,"key":key})))
            }
            _ => self.file_action(op, &v, true, emit),
        }
    }
    fn peer(&mut self, v: Value, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        let op = string(&v, "t")?;
        match op {
            "text" => {
                let text = string(&v, "text")?;
                ensure!(valid_text(text));
                emit(json!({"t":"text","text":text,"out":false}));
            }
            "file" => {
                let id = string(&v, "id")?;
                let seq = id.parse::<u64>()?;
                ensure!(
                    seq.to_string() == id && seq > self.last_peer && seq % 2 != self.caller as u64
                );
                self.last_peer = seq;
                let mut j = Job::new(
                    string(&v, "name")?.to_owned(),
                    v["size"].as_u64().context("size")?,
                    false,
                )?;
                if self.files.len() >= MAX_FILES {
                    return Ok(Some(json!({"t":"cancel","id":id})));
                }
                let picture = v["image"] == true;
                if picture {
                    if !self.image_capacity(j.size) || !photos::image_name(&j.name) {
                        return Ok(Some(json!({"t":"cancel","id":id})));
                    }
                    j.picture = Some(Vec::new());
                }
                emit(
                    json!({"t":"file","id":id,"name":j.name,"size":j.size,"out":false,"image":picture}),
                );
                let request = j.grant(id, true);
                self.files.insert(id.to_owned(), j);
                return Ok(request);
            }
            "screen" => {
                let id = string(&v, "id")?;
                let n = v["screen"].as_u64().context("display")?;
                ensure!(
                    id.len() == 32
                        && id.bytes().all(|b| b.is_ascii_hexdigit())
                        && (1..=16).contains(&n)
                );
                self.invited = Some((id.to_owned(), false));
                emit(json!({"t":"screen","id":id,"screen":n,"out":false}));
            }
            "answer" => {
                let id = string(&v, "id")?;
                if self.offered.as_ref().is_none_or(|(k, yes)| k != id || *yes) {
                    return Ok(None);
                }
                let yes = v["yes"] == true;
                self.offered = yes.then(|| (id.to_owned(), true));
                emit(json!({"t":"answer","id":id,"yes":yes}));
            }
            "ticket" => {
                let id = string(&v, "id")?;
                if self
                    .invited
                    .as_ref()
                    .is_none_or(|(k, yes)| k != id || !*yes)
                {
                    return Ok(None);
                }
                self.invited = None;
                let key = string(&v, "key")?;
                ensure!(crate::access::valid_key(key));
                emit(json!({"t":"ticket","id":id,"key":key}));
            }
            _ => return self.file_action(op, &v, false, emit),
        }
        Ok(None)
    }
}
