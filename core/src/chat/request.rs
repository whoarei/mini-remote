//! IP-only control uses a dedicated session on the conversation listener.
//! Neither chat frames nor a discovery record can trigger a grant. Only a
//! local reply for this session can return the one-use desktop ticket.
use super::{addr, open_channel, read_frame, remote, Channel, Event, PORT};
use crate::{
    access::valid_key,
    host_policy::APPROVAL_TTL,
    signaling::{handshake_timeout, Proof, Signal},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    net::{Ipv4Addr, TcpStream},
    sync::{mpsc::Receiver, Mutex},
    time::{Duration, Instant},
};

static LAST_PROMPT: Mutex<Option<Instant>> = Mutex::new(None);

pub(super) fn incoming(
    mut channel: Channel,
    local: Ipv4Addr,
    rx: Receiver<Event>,
    emit: &dyn Fn(Value),
) -> Result<()> {
    let peer = channel.peer.as_ref().context("missing request identity")?;
    let start = Instant::now();
    {
        // Limit unsolicited prompts across addresses, including rejected ones.
        let mut last = LAST_PROMPT.lock().unwrap();
        ensure!(last.is_none_or(|at| at.elapsed() >= Duration::from_secs(3)));
        *last = Some(start);
    }
    emit(json!({"t":"control_request","local":local,"peer":peer.id,"verified":peer.verified}));
    // Any network frame, cancellation, stale decision or timeout fails closed.
    if let Ok(Event::Local(reply)) = rx.recv_timeout(APPROVAL_TTL) {
        if reply["op"] == "permit_control" && start.elapsed() < APPROVAL_TTL {
            let key = super::string(&reply, "key")?;
            ensure!(valid_key(key));
            return channel.send(json!({"ticket":key}));
        }
    }
    channel.send(json!({"denied":true}))
}

pub fn connect(ip: Ipv4Addr, expected: &str) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
    ensure!(
        remote(ip),
        "请选择其他电脑，跨网段时请在「设备」页点「＋」发送添加请求"
    );
    let socket = TcpStream::connect_timeout(&(ip, PORT).into(), Duration::from_secs(5))
        .context("无法发送控制请求，请确认对方已打开软件并解锁")?;
    let mut channel = open_channel(socket, true, Some(expected), true)
        .context("无法核对设备身份，请检查对方版本和设备 ID")?;
    channel
        .socket
        .set_read_timeout(Some(APPROVAL_TTL + Duration::from_secs(5)))?;
    let frame = read_frame(&mut channel.socket).context("请求已结束或对方未响应")?;
    let reply = channel.decode(&frame)?;
    let ticket = reply["ticket"]
        .as_str()
        .context("对方拒绝、忙碌或确认超时")?;
    let peer = channel.peer.as_ref().context("missing host identity")?;
    let stream = TcpStream::connect_timeout(&(ip, 47321).into(), Duration::from_secs(5))?;
    let local = addr(stream.local_addr()?)?;
    Ok((exchange(stream, false, ticket, &peer.id)?, local, ip))
}

pub fn accept(stream: TcpStream, ticket: &str, expected: &str) -> Result<Signal> {
    exchange(stream, true, ticket, expected)
}

fn exchange(stream: TcpStream, server: bool, ticket: &str, expected: &str) -> Result<Signal> {
    ensure!(valid_key(ticket) && crate::identity::valid(expected));
    handshake_timeout(&stream)?;
    Signal::confirm_for(
        stream,
        &hex::decode(ticket)?,
        server,
        false,
        Some(Proof {
            context: b"approved-control/1".to_vec(),
            expected: expected.to_owned(),
        }),
    )
}
