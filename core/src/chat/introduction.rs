//! An explicit, short-lived request to save two routed desktop addresses.
//! No chat commands, desktop credentials or control tickets on this channel.
use super::{addr, establish, read_frame, Channel, Emit, Event, Hub, Purpose, PORT};
use crate::{
    host_policy::APPROVAL_TTL,
    signaling::{self, direct},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const MAGIC: &[u8; 4] = b"MRD1";
static PROMPT: Mutex<Option<Instant>> = Mutex::new(None);

pub(super) fn is_request(s: &TcpStream) -> Result<bool> {
    s.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut first = [0];
    ensure!(s.peek(&mut first)? == 1);
    Ok(first[0] == MAGIC[0])
}

fn receive(channel: &mut Channel) -> Result<Value> {
    let bytes = read_frame(&mut channel.socket)?;
    ensure!(bytes.len() <= 1024);
    channel.decode(&bytes)
}

enum Notice {
    Local(Value),
    Readable,
    Closed,
    Expired,
}

// Observe local cancellation and remote disconnects while the prompt is
// visible. Only an explicit local decision can resolve an incoming request.
fn wait(channel: &Channel, rx: &Receiver<Event>, until: Instant) -> Result<Notice> {
    let s = &channel.socket;
    s.set_nonblocking(true)?;
    let result = loop {
        if Instant::now() >= until {
            break Notice::Expired;
        }
        match s.peek(&mut [0]) {
            Ok(0) => break Notice::Closed,
            Ok(_) => break Notice::Readable,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        match rx.recv_timeout(
            Duration::from_millis(80).min(until.saturating_duration_since(Instant::now())),
        ) {
            Ok(Event::Local(v)) => break Notice::Local(v),
            Ok(_) | Err(RecvTimeoutError::Disconnected) => break Notice::Closed,
            Err(RecvTimeoutError::Timeout) => {}
        }
    };
    s.set_nonblocking(false)?;
    Ok(result)
}

pub(super) fn incoming(
    mut s: TcpStream,
    ip: Ipv4Addr,
    rx: Receiver<Event>,
    emit: &dyn Fn(Value),
) -> Result<()> {
    ensure!(signaling::is_device_ipv4(ip) && signaling::is_device_ipv4(addr(s.local_addr()?)?));
    s.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut magic = [0; 4];
    s.read_exact(&mut magic)?;
    ensure!(&magic == MAGIC);
    signaling::handshake_timeout(&s)?;
    let mut channel = establish(s, false, None, None, Purpose::Introduction)?;
    let hello = receive(&mut channel)?;
    ensure!(hello["t"] == "add");
    let name = hello["name"]
        .as_str()
        .filter(|s| crate::device_name::valid_peer(s))
        .unwrap_or("远程电脑");
    let known = direct::configured()?;
    if known.contains(&ip) {
        return channel.send(json!({"t":"accepted"}));
    }
    if known.len() >= 16 {
        return channel.send(json!({"t":"full"}));
    }
    let start = Instant::now();
    {
        let mut last = PROMPT.lock().unwrap();
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(3)) {
            drop(last);
            return channel.send(json!({"t":"busy"}));
        }
        *last = Some(start);
    }
    channel.send(json!({"t":"pending"}))?;
    let peer = channel.peer.as_ref().context("missing peer")?;
    emit(json!({"t":"direct_request","name":name,"peer":peer.id,"verified":peer.verified}));
    let until = start + APPROVAL_TTL;
    let accepted = (|| -> Result<bool> {
        let result = wait(&channel, &rx, until)?;
        let reply = match result {
            Notice::Local(v) if v["op"] == "direct_reply" && Instant::now() < until => v,
            Notice::Expired | Notice::Local(_) => {
                channel.send(json!({"t":"expired"}))?;
                return Ok(false);
            }
            _ => return Ok(false),
        };
        if reply["allow"] != true {
            let state = if reply["busy"] == true {
                "busy"
            } else {
                "denied"
            };
            channel.send(json!({"t":state}))?;
            return Ok(false);
        }
        // Require the requesting window to still be waiting. Persist only
        // the actual TCP source address, never an IP from the payload.
        channel.send(json!({"t":"confirm"}))?;
        channel
            .socket
            .set_read_timeout(Some(Duration::from_secs(3)))?;
        ensure!(receive(&mut channel)?["t"] == "confirm");
        if direct::remember(ip).is_err() {
            channel.send(json!({"t":"failed"}))?;
            return Ok(false);
        }
        Ok(true)
    })();
    emit(json!({"t":"direct_end","accepted":matches!(accepted,Ok(true))}));
    if accepted? {
        channel.send(json!({"t":"accepted"}))?;
    }
    Ok(())
}

fn cancelled(rx: &Receiver<Event>) -> bool {
    !matches!(rx.try_recv(), Err(TryRecvError::Empty))
}

// false ends the batch when the user closes the request window.
fn request(ip: Ipv4Addr, rx: &Receiver<Event>, progress: impl FnOnce()) -> Result<bool> {
    if signaling::local_peer(ip) {
        direct::remember(ip)?;
        return Ok(true);
    }
    let mut s = TcpStream::connect_timeout(&(ip, PORT).into(), Duration::from_secs(4))
        .context("无法联系对方，请检查 IP、网络和端口 47322")?;
    ensure!(
        signaling::is_device_ipv4(addr(s.local_addr()?)?),
        "请检查本机 IPv4 地址"
    );
    signaling::handshake_timeout(&s)?;
    s.write_all(MAGIC)?;
    let mut channel = establish(s, true, Some(""), None, Purpose::Introduction)
        .context("对方未响应添加请求，请确认已打开支持此功能的版本")?;
    if cancelled(rx) {
        return Ok(false);
    }
    channel.send(json!({"t":"add","name":crate::desktop::local().name}))?;
    let mut answer = receive(&mut channel)?;
    if answer["t"] == "pending" {
        progress();
        match wait(
            &channel,
            rx,
            Instant::now() + APPROVAL_TTL + Duration::from_secs(2),
        )? {
            Notice::Readable => answer = receive(&mut channel)?,
            Notice::Closed => bail!("对方已断开"),
            Notice::Local(_) => return Ok(false),
            Notice::Expired => bail!("对方未在 45 秒内确认"),
        }
    }
    if answer["t"] == "confirm" {
        if cancelled(rx) {
            return Ok(false);
        }
        channel.send(json!({"t":"confirm"}))?;
        answer = receive(&mut channel)?;
    }
    match answer["t"].as_str() {
        Some("accepted") => {
            direct::remember(ip)?;
            Ok(true)
        }
        Some("denied") => bail!("对方已拒绝添加"),
        Some("expired") => bail!("对方未在 45 秒内确认"),
        Some("full") => bail!("对方的直连设备已满"),
        Some("busy") => bail!("对方暂时无法确认，请稍后再试"),
        _ => bail!("对方未能保存地址，请稍后重试"),
    }
}

impl Hub {
    pub(super) fn start_introduction(self: &Arc<Self>, v: &Value, emit: Emit) -> Result<()> {
        let sid = super::string(v, "sid")?.to_owned();
        ensure!(sid.starts_with("d-") && sid.len() <= 66);
        let value = super::string(v, "value")?.to_owned();
        let (tx, rx) = mpsc::sync_channel(1);
        let mut links = self.links.lock().unwrap();
        ensure!(links.len() < 16 && !links.keys().any(|key| key.starts_with("d-")));
        links.insert(sid.clone(), tx);
        let hub = Arc::downgrade(self);
        thread::spawn(move || {
            let mut errors = Vec::new();
            match direct::additions(&value) {
                Ok(peers) => {
                    for ip in peers {
                        if cancelled(&rx) {
                            errors.push("已取消".into());
                            break;
                        }
                        let notify = |waiting| {
                            emit(json!({"t":"direct_progress","sid":sid,"ip":ip,"waiting":waiting}))
                        };
                        notify(false);
                        match request(ip, &rx, || notify(true)) {
                            Ok(true) => {}
                            Ok(false) => {
                                errors.push("已取消".into());
                                break;
                            }
                            Err(error) => errors.push(format!("{ip}  {error}")),
                        }
                    }
                }
                Err(error) => errors.push(error.to_string()),
            }
            if let Some(h) = hub.upgrade() {
                h.links.lock().unwrap().remove(&sid);
            }
            emit(json!({"t":"direct_result","sid":sid,"error":errors.join("，")}));
        });
        Ok(())
    }
}
