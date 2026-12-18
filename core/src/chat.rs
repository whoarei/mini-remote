//! Device conversations. Noise XX encrypts the link but does not certify
//! the device name or IP. Desktop permissions remain separate.
use anyhow::{bail, ensure, Context, Result};
use base64::prelude::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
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
const PORT: u16 = 47322;
pub(crate) mod photos;
pub mod request;
mod storage;
#[cfg(test)]
mod tests;
mod verify;
const CHUNK: usize = 32768;
const MAX_SIZE: u64 = 16 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 16;
const NOISE: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
type Emit = Arc<dyn Fn(Value) + Send + Sync>;
enum Event {
    Local(Value),
    Frame(Vec<u8>),
    Closed,
}
#[derive(Default)]
pub struct Hub {
    links: Mutex<HashMap<String, SyncSender<Event>>>,
    listener: Mutex<Option<mpsc::Sender<()>>>,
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
fn remote(ip: Ipv4Addr) -> bool {
    crate::pairing::local_peer(ip) && !crate::desktop::local().addresses.contains(&ip)
}
impl Hub {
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
                        if let Ok((stream, a)) = listener.accept() {
                            if let (Some(h), Ok(ip)) = (hub.upgrade(), addr(a)) {
                                if remote(ip) {
                                    let _ = h.open(ip, Some(stream), emit.clone(), None);
                                }
                            }
                        }
                    }
                });
            }
            "connect" => {
                let ip = string(&v, "ip")?.parse()?;
                ensure!(remote(ip), "请选择同网段的其他电脑");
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
            let result = (|| -> Result<()> {
                let s = match stream {
                    Some(s) => s,
                    None => TcpStream::connect_timeout(&(ip, PORT).into(), Duration::from_secs(5))?,
                };
                s.set_nonblocking(false)?;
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
            }
            let mut closed = json!({"t":"closed","failed":result.is_err(),"out":caller,"identity_error":result.is_err()&&target.is_some()});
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
        let mut buf = [0; 65535];
        let n = self
            .state
            .write_message(&serde_json::to_vec(&v)?, &mut buf)?;
        send_frame(&mut self.socket, &buf[..n])
    }
    fn decode(&mut self, b: &[u8]) -> Result<Value> {
        let mut buf = [0; 65535];
        let n = self.state.read_message(b, &mut buf)?;
        Ok(serde_json::from_slice(&buf[..n])?)
    }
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
    crate::pairing::code_timeout(&socket)?;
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
    let builder = snow::Builder::new(NOISE.parse()?);
    let pair = builder.generate_keypair()?;
    let builder = builder
        .local_private_key(&pair.private)?
        .prologue(if control_request {
            b"mini-remote/request/1"
        } else if modern {
            b"mini-remote/share/3"
        } else {
            b"mini-remote/share/2"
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
    if modern {
        let peer = crate::identity::authenticate(
            caller,
            &digest,
            if control_request {
                b"request/1"
            } else {
                b"chat/3"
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
    let hello = json!({"t":"ready","version":if modern{3}else{2}});
    channel.send(hello.clone())?;
    let frame = read_frame(&mut channel.socket)?;
    ensure!(
        channel.decode(&frame)? == hello,
        "incompatible chat protocol"
    );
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
    thread::spawn(move || {
        while let Ok(frame) = read_frame(&mut reader) {
            if tx.send(Event::Frame(frame)).is_err() {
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
    loop {
        if ping.elapsed() >= Duration::from_secs(15) {
            channel.send(json!({"t":"ping"}))?;
            ping = Instant::now();
        }
        let event = match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(e) => e,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            _ => return Ok(()),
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
            Event::Local(v) => {
                if v["op"] == "close" {
                    return Ok(());
                }
                if v["op"].as_str().is_some_and(|s| s.starts_with("verify_")) {
                    verify.step(true, &v, peer.as_mut().context("旧版无法核验")?, emit)?
                } else {
                    flow.local(v, &capture)?
                }
            }
            Event::Frame(b) => {
                let v = channel.decode(&b)?;
                if v["t"] == "ping" {
                    continue;
                }
                if !matches!(v["t"].as_str(), Some("chunk" | "pull")) {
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
struct Job {
    name: String,
    size: u64,
    offset: u64,
    hash: Sha256,
    source: Option<File>,
    blob: Option<String>,
    destination: Option<storage::Destination>,
    outgoing: bool,
    paused: bool,
    pending: bool,
    reading: bool,
    picture: Option<Vec<u8>>,
    sent_final: bool,
    last: Instant,
}
impl Job {
    fn new(name: String, size: u64, outgoing: bool) -> Result<Self> {
        ensure!(
            valid_name(&name) && size <= MAX_SIZE,
            "文件名无效或超过 16 GiB"
        );
        Ok(Self {
            name,
            size,
            offset: 0,
            hash: Sha256::new(),
            source: None,
            blob: None,
            destination: None,
            outgoing,
            paused: false,
            pending: false,
            reading: false,
            picture: None,
            sent_final: false,
            last: Instant::now(),
        })
    }
    fn advance(&mut self, id: &str, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        if self.paused || self.reading {
            return Ok(None);
        }
        if !self.outgoing {
            if self.pending || (self.destination.is_none() && self.picture.is_none()) {
                return Ok(None);
            }
            self.pending = true;
            return Ok(Some(json!({"t":"pull","id":id,"offset":self.offset})));
        }
        if !self.pending {
            return Ok(None);
        }
        let n = (self.size - self.offset).min(CHUNK as u64) as usize;
        if let Some(source) = self.source.as_mut() {
            let mut data = vec![0; n];
            source.read_exact(&mut data)?;
            self.chunk(id, data, emit)
        } else {
            self.reading = true;
            emit(json!({"t":"read","id":id,"blob":self.blob,"offset":self.offset,"length":n}));
            Ok(None)
        }
    }
    fn chunk(&mut self, id: &str, data: Vec<u8>, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        ensure!(self.outgoing && self.pending && self.offset + data.len() as u64 <= self.size);
        ensure!(data.len() as u64 == (self.size - self.offset).min(CHUNK as u64));
        self.reading = false;
        self.pending = false;
        let offset = self.offset;
        if let Some(buf) = &mut self.picture {
            buf.extend_from_slice(&data)
        }
        self.hash.update(&data);
        self.offset += data.len() as u64;
        self.sent_final = self.offset == self.size;
        let digest = self
            .sent_final
            .then(|| hex::encode(self.hash.clone().finalize()));
        self.progress(id, emit);
        Ok(Some(
            json!({"t":"chunk","id":id,"offset":offset,"data":BASE64_STANDARD.encode(data),"hash":digest}),
        ))
    }
    fn progress(&mut self, id: &str, emit: &dyn Fn(Value)) {
        if self.offset == self.size || self.last.elapsed() > Duration::from_millis(160) {
            self.last = Instant::now();
            emit(json!({"t":"progress","id":id,"bytes":self.offset}))
        }
    }
}
struct Flow {
    images: photos::Photos,
    caller: bool,
    next: u64,
    last_peer: u64,
    files: HashMap<String, Job>,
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
                let request = j.advance(id, emit)?;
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
    fn file_action(
        &mut self,
        op: &str,
        v: &Value,
        local: bool,
        emit: &dyn Fn(Value),
    ) -> Result<Option<Value>> {
        let id = string(v, "id")?;
        let Some(j) = self.files.get_mut(id) else {
            return Ok(None);
        };
        let result = (|| -> Result<Option<Value>> {
            match (local, op) {
                (true, "accept") => {
                    if j.outgoing || j.picture.is_some() || j.destination.is_some() {
                        return Ok(None);
                    }
                    let Ok(destination) = storage::Destination::new(v, &j.name) else {
                        // Nothing has been pulled. Keep the offer available for another location.
                        emit(
                            json!({"t":"error","id":id,"retry":true,"message":"无法接收，请检查目录权限、文件名或扩展名，再试另存为"}),
                        );
                        return Ok(None);
                    };
                    j.destination = Some(destination);
                    emit(json!({"t":"started","id":id}));
                }
                (true, "pause" | "resume") => {
                    j.paused = op == "pause";
                    emit(json!({"t":"paused","id":id,"paused":j.paused}));
                }
                (true, "data") => {
                    ensure!(j.reading);
                    return j.chunk(id, BASE64_STANDARD.decode(string(v, "data")?)?, emit);
                }
                (false, "pull") => {
                    ensure!(
                        j.outgoing
                            && !j.pending
                            && !j.reading
                            && v["offset"] == j.offset
                            && !j.sent_final
                    );
                    if j.offset == 0 {
                        emit(json!({"t":"started","id":id}))
                    }
                    j.pending = true;
                }
                (false, "chunk") => {
                    ensure!(!j.outgoing && j.pending && v["offset"] == j.offset);
                    let data = BASE64_STANDARD.decode(string(v, "data")?)?;
                    ensure!(data.len() as u64 == (j.size - j.offset).min(CHUNK as u64));
                    j.pending = false;
                    if let Some(buf) = &mut j.picture {
                        if j.offset == 0 {
                            ensure!(photos::supported(&j.name, &data));
                        }
                        buf.extend_from_slice(&data)
                    } else {
                        j.destination
                            .as_mut()
                            .context("unaccepted")?
                            .file
                            .write_all(&data)?;
                    }
                    j.hash.update(&data);
                    j.offset += data.len() as u64;
                    j.progress(id, emit);
                    if j.offset == j.size {
                        let digest = hex::encode(j.hash.clone().finalize());
                        ensure!(string(v, "hash")? == digest);
                        if j.picture.is_some() {
                            self.images.finish(id, j, emit)?;
                        } else {
                            let path = j.destination.take().context("destination")?.finish()?;
                            emit(storage::saved("done", id, &path));
                        }
                        return Ok(Some(json!({"t":"done","id":id})));
                    }
                }
                (false, "done") => {
                    ensure!(j.outgoing && j.sent_final && !j.pending);
                    if j.picture.is_some() {
                        self.images.finish(id, j, emit)?
                    } else {
                        emit(json!({"t":"done","id":id,"blob":j.blob}));
                    }
                    return Ok(None);
                }
                (_, "cancel") => bail!("cancelled"),
                _ => bail!("invalid transition"),
            }
            j.advance(id, emit)
        })();
        match result {
            Ok(reply) => {
                if op == "done" || reply.as_ref().is_some_and(|r| r["t"] == "done") {
                    self.files.remove(id);
                }
                Ok(reply)
            }
            Err(_) => {
                emit(json!({"t":"cancel","id":id,"blob":j.blob,"error":op!="cancel"}));
                self.files.remove(id);
                Ok((local || op != "cancel").then(|| json!({"t":"cancel","id":id})))
            }
        }
    }
}
