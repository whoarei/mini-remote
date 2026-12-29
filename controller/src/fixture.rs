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
const HEVC: &[u8] = include_bytes!("../../.cache/android/chart.h265");
const HD: &[u8] = include_bytes!("../../.cache/android/hd.h264");

struct Scenario {
    hevc: bool,
    hd: bool,
    uhd: bool,
    disconnect: bool,
    revoke: bool,
    stop: bool,
    seconds: u64,
}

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
    let scenario = Scenario {
        hevc: v["hevc"] == true,
        hd: v["hd"] == true || v["uhd"] == true,
        uhd: v["uhd"] == true,
        disconnect: v["disconnect"] == true,
        revoke: v["revoke"] == true,
        stop: v["stop"] == true,
        seconds: v["seconds"].as_u64().unwrap_or(80).min(2100),
    };
    thread::spawn(move || {
        let mut allowed = Vec::new();
        for attempt in 0..if trust {
            if scenario.disconnect {
                3
            } else {
                2
            }
        } else {
            1
        } {
            if let Err(e) = serve(&listener, ip, &password, &keys, &mut allowed, &scenario) {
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
    scenario: &Scenario,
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
        access::RETRY if scenario.disconnect => {
            notify(json!({"t":"retry_login"}));
            keys.accept_device(stream, true, false, |key| {
                ensure!(allowed.iter().any(|k| k == key));
                Ok(scenario.revoke.then_some(access::TrustDenied::Removed))
            })?
            .0
        }
        _ => bail!("unexpected authentication"),
    };
    let peer = Peer::connect(signal, true, ip, ip)?;
    let (width, height, fps) = if scenario.hd {
        (1920, 1080, 30)
    } else {
        (320, 180, 10)
    };
    let mut hevc = false;
    let mut selected_at = None;
    let display = |id| Display {
        id,
        x: 0,
        y: 0,
        w: if scenario.uhd { 3840 } else { width },
        h: if scenario.uhd { 2160 } else { height },
        primary: id == 1,
    };
    peer.send(&Msg::Displays {
        list: vec![display(1), display(2)],
        dual: false,
    })?;
    use mini_core::control::{Action, Mode, Status};
    let mut status = Status {
        version: 1,
        mode: Mode::Owner,
        owner: 1,
    };
    if peer.input_control {
        peer.send(&Msg::InputState { status })?;
    }
    let mut stamp = 0;
    let mut epoch = 0;
    // The lab decoder deliberately rejects both 4K configurations. Do not
    // submit 1080p bytes under a 4K declaration while awaiting Fallback.
    let uhd_format = |epoch: u32, id: u32| {
        let large = epoch <= 2;
        Msg::Ready {
            epoch,
            id,
            first: 0,
            hevc: false,
            quality: if large {
                mini_core::Quality::Ultra
            } else {
                mini_core::Quality::High
            },
            w: if large { 3840 } else { width },
            h: if large { 2160 } else { height },
            video: Some(mini_core::VideoFormat {
                fps: if epoch == 1 { 60 } else { 30 },
                mbps: if large { 60 } else { 16 },
            }),
        }
    };
    let mut screen = 0;
    let mut active = false;
    let interval = Duration::from_nanos(1_000_000_000 / fps);
    let mut next_frame = Instant::now();
    let mut audio = 0u32;
    let mut sound = false;
    peer.send(&Msg::AudioState {
        devices: vec![],
        current: "实验室".into(),
        epoch: 1,
    })?;
    while start.elapsed().as_secs() < scenario.seconds {
        if selected_at.is_some_and(|t: Instant| t.elapsed() > Duration::from_millis(650)) {
            if scenario.stop {
                peer.send(&Msg::Stop)?;
                thread::sleep(Duration::from_millis(100));
                return Ok(());
            }
            if scenario.disconnect && matches!(tag[0], access::TRUSTED | access::PASSWORD) {
                return Ok(());
            }
        }
        peer.pump()?;
        while let Some(m) = peer.receive()? {
            match m {
                Msg::Capabilities { hevc: supported } => hevc = supported && scenario.hevc,
                Msg::View { id, quality, video } if scenario.uhd => {
                    ensure!(
                        peer.picture_controls
                            && video.is_some_and(|v| v.native && v.fps60 && v.automatic())
                    );
                    ensure!(epoch == 0 && quality == mini_core::Quality::Ultra);
                    epoch = 1;
                    screen = id;
                    peer.send(&uhd_format(epoch, screen))?;
                }
                Msg::Fallback { epoch: e } if scenario.uhd && e == epoch && epoch <= 2 => {
                    notify(json!({"t":"fallback","epoch":epoch}));
                    epoch += 1;
                    peer.send(&uhd_format(epoch, screen))?;
                }
                Msg::Fallback { epoch: e } if hevc && epoch == e => {
                    notify(json!({"t":"fallback"}));
                    epoch += 1;
                    active = false;
                    hevc = false;
                    peer.send(&Msg::Ready {
                        epoch,
                        id: screen,
                        w: width,
                        h: height,
                        quality: mini_core::Quality::Standard,
                        first: stamp,
                        video: None,
                        hevc,
                    })?;
                }
                Msg::View { id, quality, .. } => {
                    epoch += 1;
                    screen = id;
                    active = false;
                    peer.send(&Msg::Ready {
                        epoch,
                        id,
                        w: width,
                        h: height,
                        quality,
                        first: stamp,
                        video: None,
                        hevc,
                    })?;
                }
                Msg::Stop => return Ok(()),
                Msg::Ack { epoch: e } if e == epoch => {
                    ensure!(!scenario.uhd || epoch == 3);
                    active = true;
                    selected_at = Some(Instant::now());
                    peer.send(&Msg::Selected { epoch, id: screen })?;
                }
                Msg::Ping { ms } => peer.send(&Msg::Pong { ms })?,
                Msg::InputRequest {
                    epoch: e,
                    version,
                    action,
                } if active && e == epoch => {
                    ensure!(
                        peer.input_control && status.version == version && status.allows(action)
                    );
                    status.version += 1;
                    status.mode = if action == Action::Yield {
                        Mode::Free
                    } else {
                        Mode::Owner
                    };
                    status.owner = u64::from(status.owns());
                    peer.send(&Msg::InputState { status })?;
                }
                Msg::Mouse { lease, .. } | Msg::Key { lease, .. } => {
                    ensure!(
                        active
                            && status.owns()
                            && lease == peer.input_control.then_some(status.version)
                    );
                    notify(json!({"t":"observed","input":m}));
                }
                Msg::Text {
                    request,
                    value,
                    lease,
                    ..
                } if active => {
                    ensure!(status.owns() && lease == peer.input_control.then_some(status.version));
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
        if epoch > 0 && (!scenario.uhd || epoch == 3) && Instant::now() >= next_frame {
            let chart = if hevc {
                HEVC
            } else if scenario.hd {
                HD
            } else {
                CHART
            };
            peer.video(chart, stamp, hevc)?;
            stamp = stamp.wrapping_add(if scenario.hd { 3000 } else { 9000 });
            // Use deadlines so encoding and the 3 ms control loop don't add drift each frame.
            next_frame += interval;
            if next_frame < Instant::now() {
                next_frame = Instant::now() + interval;
            }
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
