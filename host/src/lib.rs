mod capture;
mod desktop;
use anyhow::{bail, ensure, Context, Result};
use capture::{Rockchip, VideoBackend};
use desktop::Desktop;
use mini_core::{
    pairing::*,
    rtc::Peer,
    telemetry::{init, log},
    Msg,
};
use serde_json::json;
use std::{
    net::{IpAddr, Ipv4Addr, TcpListener},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::TryRecvError,
    },
    thread,
    time::{Duration, Instant},
};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}
fn active() -> bool {
    !STOP.load(Ordering::Relaxed)
}
fn run() -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as usize);
        libc::signal(libc::SIGINT, stop as *const () as usize);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    let ip = std::env::args()
        .nth(1)
        .context("provide local LAN IP")?
        .parse::<Ipv4Addr>()?;
    ensure!(local_peer(ip), "LAN interface required");
    let d = Desktop::open()?;
    let listener = TcpListener::bind((ip, 47321))?;
    listener.set_nonblocking(true)?;
    let code = new_code();
    let md = advertise(ip, 47321, &code)
        .map_err(|_| log("discovery_unavailable", json!({})))
        .ok();
    // Private pipe to the local desktop application; never redirect to diagnostics.
    println!("PAIR {} {}", code, d.list.len());
    let start = Instant::now();
    let mut attempts = 0;
    while active() && start.elapsed() < Duration::from_secs(120) && attempts < 5 {
        let (s, addr) = match listener.accept() {
            Ok(a) => a,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let IpAddr::V4(remote) = addr.ip() else {
            continue;
        };
        if !local_peer(remote) {
            continue;
        }
        attempts += 1;
        let Ok(link) = Signal::pair(s, &code, true) else {
            log("pair_failed", json!({"attempt":attempts}));
            thread::sleep(Duration::from_millis(350));
            continue;
        };
        ensure!(
            active() && start.elapsed() < Duration::from_secs(120),
            "expired"
        );
        drop(listener);
        if let Some(md) = md {
            let _ = md.shutdown();
        }
        println!("PAIRED {remote}");
        log("paired", json!({"display_count":d.list.len()}));
        let peer = Peer::connect(link, true, ip, remote)?;
        ensure!(
            active() && d.monitors()? == d.list,
            "pairing stopped or display list changed"
        );
        println!("CONNECTED");
        return stream(&peer, d, &Rockchip);
    }
    if let Some(md) = md {
        let _ = md.shutdown();
    }
    println!("EXPIRED");
    Ok(())
}
fn stream(peer: &Peer, mut d: Desktop, backend: &dyn VideoBackend) -> Result<()> {
    let dual = d.dual();
    peer.send(&Msg::Displays {
        list: d.list.clone(),
        dual,
    })?;
    let start = Instant::now();
    let mut ping = start;
    let mut layout = start;
    let mut cursor = start;
    let mut last_frame = start;
    let mut stats = start;
    let mut video = None;
    let mut view = u32::MAX;
    let mut epoch = 0u32;
    let mut selected = 0;
    let mut seq = 0;
    let mut enabled = false;
    let mut first = None;
    let mut prev = None;
    let mut count = 0;
    let mut bytes = 0usize;
    let mut total = 0u64;
    let mut last_switch = None;
    let mut stalled = false;
    while active() {
        peer.pump()?;
        ensure!(ping.elapsed() < Duration::from_secs(5), "heartbeat timeout");
        ensure!(
            last_frame.elapsed() < Duration::from_secs(4),
            "video timeout"
        );
        if enabled
            && !stalled
            && (last_frame.elapsed() > Duration::from_millis(800)
                || ping.elapsed() > Duration::from_secs(2))
        {
            stalled = true;
            d.release();
            log("input_paused", json!({"epoch":epoch}));
        }
        if stalled
            && last_frame.elapsed() < Duration::from_millis(250)
            && ping.elapsed() < Duration::from_secs(1)
        {
            stalled = false;
        }
        if layout.elapsed() > Duration::from_millis(500) {
            ensure!(
                d.monitors()? == d.list,
                "layout changed; reconnect to authorize"
            );
            layout = Instant::now();
        }
        for _ in 0..32 {
            let Some(m) = peer.receive()? else { break };
            match m {
                Msg::Ping { ms } => {
                    ping = Instant::now();
                    peer.send(&Msg::Pong { ms })?;
                }
                Msg::Stop => return Ok(()),
                Msg::Release => d.release(),
                Msg::View { id, quality } => {
                    ensure!(
                        if id == 0 {
                            dual
                        } else {
                            d.list.iter().any(|m| m.id == id)
                        },
                        "invalid view"
                    );
                    if let Some(t) = last_switch {
                        ensure!(
                            Instant::now().duration_since(t) > Duration::from_millis(100),
                            "switch rate"
                        );
                    }
                    last_switch = Some(Instant::now());
                    d.release();
                    enabled = false;
                    epoch += 1;
                    view = id;
                    selected = if id != 0 {
                        id
                    } else if selected > 0 {
                        selected
                    } else {
                        d.list[0].id
                    };
                    drop(video.take());
                    let v = backend.start(&d.list, id, quality)?;
                    let ts = ((start.elapsed().as_micros() * 9) / 100) as u32;
                    first = Some(ts);
                    last_frame = Instant::now();
                    prev = None;
                    stats = Instant::now();
                    count = 0;
                    bytes = 0;
                    log(
                        "view",
                        json!({"epoch":epoch,"display":id,"width":v.w,"height":v.h,"quality":quality,"target_fps":quality.fps(),"target_mbps":quality.mbps()}),
                    );
                    peer.send(&Msg::Ready {
                        epoch,
                        id,
                        first: ts,
                        w: v.w,
                        h: v.h,
                        quality,
                    })?;
                    video = Some(v);
                }
                Msg::Ack { epoch: e } if e == epoch && first.is_none() && video.is_some() => {
                    enabled = true;
                    peer.send(&Msg::Selected {
                        epoch,
                        id: selected,
                    })?;
                }
                Msg::Select { epoch: e, id }
                    if enabled && e == epoch && view == 0 && d.list.iter().any(|m| m.id == id) =>
                {
                    d.release();
                    epoch += 1;
                    selected = id;
                    peer.send(&Msg::Selected { epoch, id })?;
                }
                Msg::Mouse {
                    epoch: e,
                    id,
                    x,
                    y,
                    seq: s,
                    button,
                    down,
                } if enabled
                    && !stalled
                    && e == epoch
                    && selected == id
                    && (button != 0 || s > seq) =>
                {
                    seq = seq.max(s);
                    d.mouse(id, x, y, button, down)?;
                }
                Msg::Key {
                    epoch: e,
                    id,
                    scan,
                    down,
                } if enabled && !stalled && e == epoch && selected == id => d.key(scan, down)?,
                _ => {}
            }
        }
        if let Some(v) = &video {
            match v.frames.try_recv() {
                Ok(b) => {
                    let ts = first
                        .take()
                        .unwrap_or_else(|| ((start.elapsed().as_micros() * 9) / 100) as u32);
                    peer.video(&b, ts)?;
                    last_frame = Instant::now();
                    count += 1;
                    bytes += b.len();
                    total += 1;
                }
                Err(TryRecvError::Empty) => (),
                Err(_) => bail!("capture disconnected"),
            }
        }
        if cursor.elapsed() > Duration::from_millis(65) && enabled {
            let pos = d.cursor()?;
            if prev != pos {
                if let Some((id, x, y)) = pos {
                    peer.send(&Msg::Cursor { epoch, id, x, y })?;
                }
                prev = pos;
            }
            cursor = Instant::now();
        }
        if stats.elapsed() >= Duration::from_secs(5) {
            let s = stats.elapsed().as_secs_f64();
            log(
                "video_stats",
                json!({"epoch":epoch,"frames":total,"fps":count as f64/s,"kbps":bytes as f64*0.008/s,"heartbeat_age_ms":ping.elapsed().as_millis()}),
            );
            count = 0;
            bytes = 0;
            stats = Instant::now();
        }
        thread::sleep(Duration::from_millis(3));
    }
    let _ = peer.send(&Msg::Stop);
    Ok(())
}
#[no_mangle]
pub extern "C" fn mini_host() -> i32 {
    // A closed desktop application must not leave a live controller behind.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    init("host");
    match run() {
        Ok(()) => {
            log("closed", json!({}));
            0
        }
        Err(e) => {
            log("failure", json!({"error":format!("{e:#}")}));
            1
        }
    }
}
