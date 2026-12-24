//! Built exclusively into the lab APK. Synthetic single-frame video, no capture or input injection.
use crate::android::notify;
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    access::{self, Approval, Keys, PasswordFile},
    rtc::Peer,
    Display, Msg,
};
use serde_json::{json, Value};
use std::{
    io::Read,
    net::{Ipv4Addr, TcpListener},
    thread,
    time::{Duration, Instant},
};
const CHART: &[u8] = include_bytes!("../../.cache/android/chart.h264");

pub fn start(v: &Value) -> Result<Value> {
    let ip = *mini_core::desktop::local()
        .addresses
        .first()
        .context("模拟器没有 IPv4")?;
    let listener = TcpListener::bind((ip, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let password = PasswordFile::register(v["secret"].as_str().context("测试密码")?)?;
    let keys = Keys::new()?;
    let id = keys.public.clone();
    let trust = v["trust"] == true;
    thread::spawn(move || {
        let mut allowed = Vec::new();
        for attempt in 0..if trust { 2 } else { 1 } {
            if let Err(e) = serve(&listener, ip, &password, &keys, &mut allowed) {
                // Closing a Peer can arrive ahead of the final Stop data packet.
                if trust && attempt == 0 && !allowed.is_empty() {
                    continue;
                }
                notify(json!({"t":"fixture_error","message":format!("{e:#}")}));
                break;
            }
        }
    });
    Ok(json!({"ip":ip,"port":port,"host":id}))
}

fn serve(
    listener: &TcpListener,
    ip: Ipv4Addr,
    password: &PasswordFile,
    keys: &Keys,
    allowed: &mut Vec<String>,
) -> Result<()> {
    let start = Instant::now();
    let mut stream = loop {
        ensure!(start.elapsed().as_secs() < 20);
        if let Ok((s, addr)) = listener.accept() {
            ensure!(addr.ip() == ip);
            break s;
        }
        thread::sleep(Duration::from_millis(10))
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(6)))?;
    let mut tag = [0];
    stream.read_exact(&mut tag)?;
    let signal = match tag[0] {
        access::PASSWORD => password.accept(stream)?,
        access::PASSWORD_ENROLL => keys.review(password.accept_enrollment(stream)?, |k, _| {
            allowed.push(k.to_owned());
            Ok(Approval::Trust)
        })?,
        access::TRUSTED => keys.accept(stream, allowed, false)?.0,
        _ => bail!("unexpected authentication"),
    };
    let peer = Peer::connect(signal, true, ip, ip)?;
    let display = |id| Display {
        id,
        x: 0,
        y: 0,
        w: 320,
        h: 180,
        primary: id == 1,
    };
    peer.send(&Msg::Displays {
        list: vec![display(1), display(2)],
        dual: false,
    })?;
    let mut stamp = 0;
    let mut epoch = 0;
    let mut screen = 0;
    let mut active = false;
    let mut tick = Instant::now();
    let mut audio = 0u32;
    let mut sound = false;
    peer.send(&Msg::AudioState {
        devices: vec![],
        current: "实验室".into(),
        epoch: 1,
    })?;
    while start.elapsed().as_secs() < 80 {
        peer.pump()?;
        while let Some(m) = peer.receive()? {
            match m {
                Msg::View { id, quality } => {
                    epoch += 1;
                    screen = id;
                    active = false;
                    peer.send(&Msg::Ready {
                        epoch,
                        id,
                        w: 320,
                        h: 180,
                        quality,
                        first: stamp,
                        hevc: false,
                    })?;
                }
                Msg::Stop => return Ok(()),
                Msg::Ack { epoch: e } if e == epoch => {
                    active = true;
                    peer.send(&Msg::Selected { epoch, id: screen })?;
                }
                Msg::Ping { ms } => peer.send(&Msg::Pong { ms })?,
                Msg::Mouse { .. } | Msg::Key { .. } => {
                    ensure!(active);
                    notify(json!({"t":"observed","input":m}));
                }
                Msg::Text { request, value, .. } if active => {
                    peer.send(&Msg::TextResult {
                        request,
                        status: "ok".into(),
                        value,
                    })?;
                }
                Msg::AudioSelect { volume, .. } => {
                    sound = volume > 0;
                    notify(json!({"t":"sound","enabled":sound}));
                }
                _ => {}
            }
        }
        if epoch > 0 && tick.elapsed() >= Duration::from_millis(100) {
            peer.video(CHART, stamp, false)?;
            stamp += 9000;
            tick = Instant::now();
            if sound {
                // Opus DTX silence. This test does not record or generate sound.
                let mut packet = 1u32.to_le_bytes().to_vec();
                packet.extend(audio.to_le_bytes());
                packet.extend([0xf8, 0xff, 0xfe]);
                peer.send_audio(&packet);
                audio += 1;
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    Ok(())
}
