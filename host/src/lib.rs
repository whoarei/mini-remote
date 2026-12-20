mod access;
#[cfg(unix)]
mod capture;
#[cfg(unix)]
mod desktop;
mod input;
mod text;
#[cfg(windows)]
pub use text::{clipboard_read, clipboard_write};
mod shared;
use shared::{Subscription, Update};
#[cfg(unix)]
mod view;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use access::system;

fn unattended() -> bool {
    #[cfg(windows)]
    return system::running();
    #[cfg(unix)]
    false
}
#[cfg(unix)]
use anyhow::Context;
use anyhow::{ensure, Result};
#[cfg(unix)]
use capture::{Rockchip as Backend, Video, VideoBackend};
#[cfg(unix)]
use desktop::Desktop;
use mini_core::{
    rtc::Peer,
    signaling::*,
    telemetry::{init, log},
    Msg,
};
use serde_json::json;
use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows::{Backend, Desktop, Video, VideoBackend};
static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}
fn active() -> bool {
    #[cfg(windows)]
    if !windows::available() {
        return false;
    }
    !STOP.load(Ordering::Relaxed)
}
#[cfg(unix)]
fn run() -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as usize);
        libc::signal(libc::SIGINT, stop as *const () as usize);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    if let Some(action) = std::env::args().nth(1).filter(|a| a.starts_with("--")) {
        if action == "--audio-settings" {
            let settings = mini_core::audio::settings();
            let displays = Desktop::open().map(|d| d.list.clone()).unwrap_or_default();
            println!(
                "{}",
                json!({"config":settings.config,"devices":settings.devices,"displays":displays})
            );
            return Ok(());
        }
        if action == "--audio-save" {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            return mini_core::audio::save(&serde_json::from_str(&line)?);
        }
        if action == "--view" {
            return view::run();
        }
        return access::configure(&action);
    }
    let ip = std::env::args()
        .nth(1)
        .context("provide local LAN IP")?
        .parse::<Ipv4Addr>()?;
    serve(ip)
}
#[cfg(windows)]
pub fn desktop_available() -> bool {
    extern "C" {
        fn win_desktop_unlocked() -> bool;
    }
    unsafe { win_desktop_unlocked() }
}
#[cfg(windows)]
pub fn windows_host(ip: Ipv4Addr) -> Result<()> {
    init("host");
    if std::env::args().any(|a| a == "--service-ui") {
        return system::desktop(ip);
    }
    serve(ip)
}
fn serve(ip: Ipv4Addr) -> Result<()> {
    ensure!(
        local_peer(ip) && active(),
        "LAN interface or desktop unavailable"
    );
    let list = Desktop::open()?.list.clone();
    access::serve(ip, list)
}
fn session(
    ip: Ipv4Addr,
    remote: Ipv4Addr,
    link: Signal,
    list: Vec<mini_core::Display>,
    id: u64,
    control: &access::Control,
) -> Result<()> {
    log("admitted", json!({"display_count":list.len()}));
    let modern = link.modern;
    let screen = link.screen.clone();
    let running = || {
        active()
            && !control.cancelled.load(Ordering::Acquire)
            && control.admission == access::desktop_state()
    };
    let identity = link.identity();
    let peer = Peer::connect_while(link, true, ip, remote, running)?;
    control.signaling.lock().unwrap().take();
    let d = Desktop::open()?;
    ensure!(
        running() && d.list == list,
        "signaling stopped or display list changed"
    );
    let _controller = screen
        .is_none()
        .then(|| mini_core::local_edit::Signal::Controller.hold())
        .transpose()?;
    control.connected()?;
    let _history = (!unattended()).then(|| {
        mini_core::storage::history::ConnectionLog::start(remote, false, identity.clone())
    });
    #[cfg(windows)]
    if let Some(ui) = &control.ui {
        ui.history(id, remote, identity);
    }
    log("session_connected", json!({}));
    #[cfg(windows)]
    windows::connected(id);
    println!("CONNECTED {id}");
    stream(&peer, d, id, modern, control, screen)
}
fn stream(
    peer: &Peer,
    mut d: Desktop,
    user: u64,
    modern: bool,
    control: &access::Control,
    screen: Option<mini_core::Display>,
) -> Result<()> {
    let cancelled = &control.cancelled;
    let dual = screen.is_none() && d.dual();
    let visible = match &screen {
        Some(m) => vec![mini_core::watch::project(&d.list, m)?],
        None => d.list.clone(),
    };
    peer.send(&Msg::Displays {
        list: visible,
        dual,
    })?;
    let start = Instant::now();
    let mut ping = start;
    let mut layout = start;
    let mut cursor = input::CursorFeedback::new(start);
    let mut last_frame = start;
    let mut stats = start;
    let mut video: Option<Subscription> = None;
    let mut hevc_ok = false;
    let mut requested = mini_core::Quality::High;
    let mut format_pending = false;
    let mut hevc_active = false;
    let mut ack_start = None::<Instant>;
    let mut view = u32::MAX;
    let mut epoch = 0u32;
    let mut selected = 0;
    let mut seq = 0;
    let mut enabled = false;
    let mut first = None;
    let mut count = 0;
    let mut bytes = 0usize;
    let mut total = 0u64;
    let mut last_switch = None;
    let mut stalled = false;
    let mut audio = (peer.audio && !unattended()).then(mini_core::audio::Sender::default);
    #[cfg(windows)]
    let mut interactive = control
        .ui
        .as_ref()
        .map(|ui| system::Media::new(ui.clone(), user, peer.audio));
    let mut text = text::Transfer::default();
    let mut desktop = access::desktop_state();
    while active() && !cancelled.load(Ordering::Acquire) {
        peer.pump()?;
        let current = access::desktop_state();
        if !control.lock_allowed.load(Ordering::Acquire)
            && (current.locked || current != control.admission)
        {
            break;
        }
        if current != desktop || input::editing() || *input::PAUSED.lock().unwrap() {
            d.release();
            desktop = current;
        }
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
        let can_input = enabled
            && !stalled
            && !input::editing()
            && !format_pending
            && last_frame.elapsed() < Duration::from_secs(1);
        if screen.is_none() {
            text.poll(peer, &mut d, epoch, selected, can_input && !desktop.locked)?;
        }
        #[cfg(windows)]
        if let Some(media) = interactive.as_mut() {
            media.pump(peer, epoch, selected, can_input)?;
        }
        for _ in 0..32 {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let Some(m) = peer.receive()? else { break };
            if screen.is_some() && !mini_core::watch::allowed(&m) {
                continue;
            }
            match m {
                Msg::Text {
                    epoch: e,
                    id,
                    request,
                    op,
                    value,
                } if peer.text => {
                    if desktop.locked {
                        text::result(peer, request, "disabled", String::new())?;
                    } else if !can_input
                        || !enabled
                        || e != epoch
                        || id != selected
                        || format_pending
                    {
                        text::result(peer, request, "not_ready", String::new())?;
                    } else {
                        #[cfg(windows)]
                        if unattended() {
                            if let Some(media) = interactive.as_mut() {
                                media.text(peer, e, id, request, op, value)?;
                            } else {
                                text::result(peer, request, "disabled", String::new())?;
                            }
                            continue;
                        }
                        text.start(peer, user, e, id, request, op, value)?;
                    }
                }
                Msg::AudioSelect { mode, volume } => {
                    #[cfg(windows)]
                    if let Some(media) = interactive.as_mut() {
                        media.select(mode, volume);
                        continue;
                    }
                    if let Some(sender) = audio.as_mut() {
                        sender.select(mode, volume);
                    }
                }
                Msg::Ping { ms } => {
                    ping = Instant::now();
                    peer.send(&Msg::Pong { ms })?;
                }
                Msg::Stop => return Ok(()),
                Msg::Release => d.release(),
                Msg::Capabilities { hevc } if modern && video.is_none() => hevc_ok = hevc,
                Msg::Feedback { rtt_ms, drops } if modern => {
                    if let Some(v) = &video {
                        v.feedback(rtt_ms, drops);
                    }
                }
                Msg::Fallback { epoch: e } if modern && e == epoch && hevc_active => {
                    hevc_ok = false;
                    if let Some(v) = &video {
                        v.fallback()?;
                    }
                }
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
                    requested = quality;
                    if view == id {
                        video.as_mut().unwrap().change(quality)?;
                    } else {
                        drop(video.take());
                        let capture = screen.as_ref().map_or(id, |m| m.id);
                        video = Some(Subscription::join(
                            &d.list, capture, user, quality, hevc_ok,
                        )?);
                    }
                    format_pending = true;
                    view = id;
                    selected = if id != 0 {
                        id
                    } else if selected > 0 {
                        selected
                    } else {
                        d.list[0].id
                    };
                }
                Msg::Ack { epoch: e }
                    if e == epoch && !format_pending && first.is_none() && video.is_some() =>
                {
                    if let Some(start) = ack_start.take() {
                        log(
                            "first_frame_ack",
                            json!({"epoch":epoch,"elapsed_ms":start.elapsed().as_millis()}),
                        );
                    }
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
                    let paused = input::PAUSED.lock().unwrap();
                    if !*paused && !input::editing() && !desktop.transitioning {
                        if let Some(target) = d.mouse(id, x, y, button, down)? {
                            cursor.injected(Instant::now(), target);
                        }
                    }
                }
                Msg::Key {
                    epoch: e,
                    id,
                    scan,
                    down,
                } if enabled && !stalled && e == epoch && selected == id => {
                    let paused = input::PAUSED.lock().unwrap();
                    if !*paused && !input::editing() && !desktop.transitioning {
                        d.key(scan, down)?;
                    }
                }
                _ => {}
            }
        }
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if let Some(sender) = audio.as_mut() {
            if desktop.locked {
                sender.pause();
            } else {
                sender.pump(peer, selected);
            }
        }
        if let Some(v) = &mut video {
            if hevc_active
                && !format_pending
                && ack_start.is_some_and(|t| t.elapsed() > Duration::from_millis(2800))
            {
                hevc_ok = false;
                v.fallback()?;
            }
            match v.poll()? {
                Update::Format {
                    w,
                    h,
                    hevc,
                    quality,
                    fps,
                } => {
                    d.release();
                    enabled = false;
                    format_pending = false;
                    hevc_active = hevc;
                    epoch += 1;
                    let ts = ((start.elapsed().as_micros() * 9) / 100) as u32;
                    first = Some(ts);
                    last_frame = Instant::now();
                    ack_start = Some(last_frame);
                    cursor.reset_view();
                    stats = last_frame;
                    count = 0;
                    bytes = 0;
                    log(
                        "view",
                        json!({"epoch":epoch,"display":view,"width":w,"height":h,"quality":quality,"hevc":hevc,"target_fps":fps,"target_mbps":quality.mbps()}),
                    );
                    // Old viewers reject a profile different from their last request.
                    peer.send(&Msg::Ready {
                        epoch,
                        id: view,
                        first: ts,
                        w,
                        h,
                        hevc,
                        quality: if modern { quality } else { requested },
                    })?;
                }
                Update::Frame(b, hevc) => {
                    let ts = first
                        .take()
                        .unwrap_or_else(|| ((start.elapsed().as_micros() * 9) / 100) as u32);
                    peer.video(&b, ts, hevc)?;
                    last_frame = Instant::now();
                    count += 1;
                    bytes += b.len();
                    total += 1;
                }
                Update::Wait => (),
            }
        }
        if screen.is_none() && enabled && cursor.due(Instant::now()) {
            if let Some((id, x, y)) = cursor.sample(d.cursor()?, &d.list) {
                peer.send(&Msg::Cursor { epoch, id, x, y })?;
            }
        }
        if stats.elapsed() >= Duration::from_secs(5) {
            let s = stats.elapsed().as_secs_f64();
            let fps = (count as f64 / s).round() as u32;
            let kbps = (bytes as f64 * 0.008 / s).round() as u32;
            let age = ping.elapsed().as_millis();
            let line = format!(
                "STATS {user} {view} {fps} {kbps} {age} {}",
                if hevc_active { "h265" } else { "h264" }
            );
            #[cfg(windows)]
            if let Some(ui) = &control.ui {
                ui.status(line.clone());
            }
            println!("{line}");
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
    d.release();
    drop(video);
    if unattended() && !cancelled.load(Ordering::Acquire) {
        anyhow::bail!("console changed");
    }
    if peer.send(&Msg::Stop).is_ok() {
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
#[cfg(unix)]
#[no_mangle]
pub extern "C" fn mini_host() -> i32 {
    // A closed desktop application must not leave a live controller behind.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    init(match std::env::args().nth(1).as_deref() {
        Some("--view") => "viewer",
        Some("--conversation") => "conversation",
        Some("--nearby" | "--presence") => "discovery",
        Some(
            "--validate-service"
            | "--storage"
            | "--diagnostics"
            | "--direct-peers"
            | "--direct-status"
            | "--direct-remove"
            | "--needs-direct"
            | "--local-desktop"
            | "--suggest-device-name"
            | "--save-device-name",
        ) => {
            return if run().is_ok() { 0 } else { 1 };
        }
        _ => "host",
    });
    match run() {
        Ok(()) => {
            log("closed", json!({}));
            0
        }
        Err(e) => {
            mini_core::telemetry::failure("failure", &e);
            1
        }
    }
}
