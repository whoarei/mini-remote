//! Device conversations. A fresh Noise XX transcript per connection, confirmed
//! on both desktops. No desktop permissions, shared bindings or CLI routes.
use anyhow::{bail, ensure, Context, Result};
use base64::prelude::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
const PORT: u16 = 47322;
#[cfg(test)]
mod tests;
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
            "listen" => {
                let mut slot = self.listener.lock().unwrap();
                if v["on"] == false {
                    slot.take();
                    return Ok(());
                }
                if slot.is_some() {
                    return Ok(());
                }
                let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
                listener.set_nonblocking(true)?;
                let (tx, rx) = mpsc::channel();
                *slot = Some(tx);
                let hub = Arc::downgrade(self);
                thread::spawn(move || {
                    while matches!(
                        rx.recv_timeout(Duration::from_millis(120)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        if let Ok((stream, a)) = listener.accept() {
                            if let (Some(h), Ok(ip)) = (hub.upgrade(), addr(a)) {
                                if remote(ip) {
                                    let _ = h.open(ip, Some(stream), emit.clone());
                                }
                            }
                        }
                    }
                });
            }
            "connect" => {
                let ip = string(&v, "ip")?.parse()?;
                ensure!(remote(ip), "请选择同网段的其他电脑");
                self.open(ip, None, emit)?;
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
    fn open(self: &Arc<Self>, ip: Ipv4Addr, stream: Option<TcpStream>, emit: Emit) -> Result<()> {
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
                run(s, caller, tx, rx, &notify)
            })();
            if let Some(h) = hub.upgrade() {
                h.links.lock().unwrap().remove(&sid);
            }
            notify(json!({"t":"closed","failed":result.is_err(),"out":caller}));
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
    socket: TcpStream,
    state: snow::TransportState,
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
fn handshake(mut socket: TcpStream, caller: bool) -> Result<(Channel, String)> {
    crate::pairing::code_timeout(&socket)?;
    let builder = snow::Builder::new(NOISE.parse()?);
    let pair = builder.generate_keypair()?;
    let builder = builder
        .local_private_key(&pair.private)?
        .prologue(b"mini-remote/share/1")?;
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
            ensure!(state.read_message(&read_frame(&mut socket)?, &mut buf)? == 0)
        }
    }
    let code = hex::encode(&state.get_handshake_hash()[..5]).to_uppercase();
    let code = format!("{} {}", &code[..5], &code[5..]);
    Ok((
        Channel {
            socket,
            state: state.into_transport_mode()?,
        },
        code,
    ))
}
fn run(
    socket: TcpStream,
    caller: bool,
    tx: SyncSender<Event>,
    rx: Receiver<Event>,
    emit: &dyn Fn(Value),
) -> Result<()> {
    let local = addr(socket.local_addr()?)?;
    let (mut channel, code) = handshake(socket, caller)?;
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
    emit(json!({"t":"verify","code":code,"local":local,"out":caller}));
    let mut flow = Flow::new(caller);
    let start = Instant::now();
    let mut ping = start;
    let mut window = start;
    let mut count = 0;
    loop {
        if !flow.ready() {
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "approval expired"
            )
        }
        if ping.elapsed() >= Duration::from_secs(15) {
            channel.send(json!({"t":"ping"}))?;
            ping = Instant::now();
        }
        let event = match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(e) => e,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            _ => return Ok(()),
        };
        let reply = match event {
            Event::Closed => return Ok(()),
            Event::Local(v) => {
                if v["op"] == "close" {
                    return Ok(());
                }
                flow.local(v, emit)?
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
                flow.peer(v, emit)?
            }
        };
        if let Some(v) = reply {
            channel.send(v)?;
        }
    }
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
    destination: Option<(tempfile::NamedTempFile, PathBuf)>,
    outgoing: bool,
    paused: bool,
    pending: bool,
    reading: bool,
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
            sent_final: false,
            last: Instant::now(),
        })
    }
    fn accept(&mut self, dir: &Path) -> Result<()> {
        ensure!(!self.outgoing && self.destination.is_none() && dir.is_absolute());
        let root = dir.canonicalize()?;
        ensure!(root.is_dir());
        let path = root.join(&self.name);
        ensure!(!path.try_exists()?, "文件已存在");
        self.destination = Some((
            tempfile::Builder::new()
                .prefix(".mini-")
                .tempfile_in(root)?,
            path,
        ));
        Ok(())
    }
    fn advance(&mut self, id: &str, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        if self.paused || self.reading {
            return Ok(None);
        }
        if !self.outgoing {
            if self.pending || self.destination.is_none() {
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
    images: HashMap<String, (PathBuf, String)>,
    caller: bool,
    local_ok: bool,
    peer_ok: bool,
    next: u64,
    last_peer: u64,
    files: HashMap<String, Job>,
    offered: Option<(String, bool)>,
    invited: Option<(String, bool)>,
}
impl Flow {
    fn new(caller: bool) -> Self {
        Self {
            images: HashMap::new(),
            caller,
            local_ok: false,
            peer_ok: false,
            next: 0,
            last_peer: 0,
            files: HashMap::new(),
            offered: None,
            invited: None,
        }
    }
    fn ready(&self) -> bool {
        self.local_ok && self.peer_ok
    }
    fn approved(&self, emit: &dyn Fn(Value)) {
        if self.ready() {
            emit(json!({"t":"ready"}))
        }
    }
    fn local(&mut self, v: Value, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        let op = string(&v, "op")?;
        if op == "approve" && !self.local_ok {
            self.local_ok = true;
            self.approved(emit);
            return Ok(Some(json!({"t":"ok"})));
        }
        ensure!(self.ready(), "not approved");
        match op {
            "preview" => {
                let id = string(&v, "id")?;
                if let Some((path, digest)) = self.images.get(id) {
                    let load = || -> Result<Vec<u8>> {
                        ensure!(path.symlink_metadata()?.is_file());
                        let mut bytes = Vec::new();
                        File::open(path)?
                            .take(4 * 1024 * 1024 + 1)
                            .read_to_end(&mut bytes)?;
                        ensure!(
                            bytes.len() <= 4 * 1024 * 1024
                                && hex::encode(Sha256::digest(&bytes)) == *digest
                        );
                        ensure!(
                            bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                                || bytes.starts_with(&[255, 216, 255])
                        );
                        Ok(bytes)
                    };
                    if let Ok(bytes) = load() {
                        emit(json!({"t":"preview","id":id,"data":BASE64_STANDARD.encode(bytes)}));
                        return Ok(None);
                    }
                }
                emit(json!({"t":"error","message":"图片无法预览，请在保存目录查看"}));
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
                let Ok(j) = create() else {
                    emit(
                        json!({"t":"error","message":"文件不可用，请检查名称、权限或大小（上限 16 GiB）","blob":v["blob"]}),
                    );
                    return Ok(None);
                };
                self.next += 1;
                let id = (self.next * 2 + self.caller as u64).to_string();
                emit(
                    json!({"t":"file","id":id,"name":j.name,"size":j.size,"out":true,"blob":j.blob}),
                );
                let offer = json!({"t":"file","id":id,"name":j.name,"size":j.size});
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
        if op == "ok" && !self.peer_ok {
            self.peer_ok = true;
            self.approved(emit);
            return Ok(None);
        }
        ensure!(self.ready(), "peer not approved");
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
                let j = Job::new(
                    string(&v, "name")?.to_owned(),
                    v["size"].as_u64().context("size")?,
                    false,
                )?;
                if self.files.len() >= MAX_FILES {
                    return Ok(Some(json!({"t":"cancel","id":id})));
                }
                emit(json!({"t":"file","id":id,"name":j.name,"size":j.size,"out":false}));
                self.files.insert(id.to_owned(), j);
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
                    j.accept(Path::new(string(v, "dir")?))?;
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
                    j.destination
                        .as_mut()
                        .context("unaccepted")?
                        .0
                        .write_all(&data)?;
                    j.hash.update(&data);
                    j.offset += data.len() as u64;
                    j.progress(id, emit);
                    if j.offset == j.size {
                        let digest = hex::encode(j.hash.clone().finalize());
                        ensure!(string(v, "hash")? == digest);
                        let (tmp, path) = j.destination.take().context("destination")?;
                        tmp.as_file().sync_all()?;
                        tmp.persist_noclobber(&path)?;
                        if j.size <= 4 * 1024 * 1024
                            && path.extension().and_then(|x| x.to_str()).is_some_and(|s| {
                                matches!(s.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
                            })
                        {
                            if self.images.len() >= 500 {
                                self.images.clear()
                            }
                            self.images.insert(id.to_owned(), (path.clone(), digest));
                        }
                        emit(json!({"t":"done","id":id,"path":path}));
                        return Ok(Some(json!({"t":"done","id":id})));
                    }
                }
                (false, "done") => {
                    ensure!(j.outgoing && j.sent_final && !j.pending);
                    emit(json!({"t":"done","id":id,"blob":j.blob}));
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
