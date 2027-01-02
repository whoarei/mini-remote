//! Isolated native viewer process. The launcher only manages its lifetime.
use crate::{
    access::{self, Request, Unavailable},
    audio,
    display::{self, Preferences},
    taskbar, viewer_cli,
    viewer_cli::TextTarget,
};
use anyhow::{ensure, Context, Result};
use mini_core::{
    control::{Action, Status},
    rtc::Peer,
    telemetry::{init_version, log},
    Msg, Quality, VirtualAction, VirtualKind, MAX_VIDEO,
};
use serde_json::json;
use std::{
    io::Write,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::{Duration, Instant},
};

static STOP_VIEWER: AtomicBool = AtomicBool::new(false);
// A single atomic snapshot prevents torn permissions during settings changes.
// 0 off, 1 text, 2 text + on-demand files, 3 text + automatic download.
static LOCAL_CLIPBOARD: AtomicU8 = AtomicU8::new(0);

pub fn run(smoke: bool) {
    init_version("client", env!("CARGO_PKG_VERSION"));
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    let request = if smoke {
        let mut password = String::new();
        let _ = std::io::stdin().read_line(&mut password);
        Request {
            ip: line.trim().into(),
            relay: line
                .trim()
                .starts_with("mini-remote:relay:")
                .then(|| line.trim().to_owned()),
            secret: password.trim_end_matches(['\r', '\n']).into(),
            mode: "password".into(),
            ..Default::default()
        }
    } else {
        let Ok(value) = serde_json::from_str(&line) else {
            std::process::exit(1);
        };
        value
    };
    let res = session(&request, smoke);
    if let Err(e) = res {
        mini_core::telemetry::failure("failure", &e);
        println!("{e}");
        std::process::exit(if e.is::<Lost>() {
            2
        } else if e.is::<Unavailable>() {
            3
        } else if e.is::<access::RetryInterrupted>() {
            4
        } else {
            1
        });
    }
    log("closed", json!({}));
}

extern "C" {
    fn viewer_identity(id: *const u16, ip: *const u16);
    fn viewer_init(count: i32, dual: i32, hidden: i32, prefs: *const Preferences) -> i32;
    fn viewer_hevc() -> bool;
    fn viewer_size(w: i32, h: i32, fps: i32, view: i32, quality: i32, hevc: bool, mbps: i32)
        -> i32;
    fn viewer_poll(e: *mut i32) -> i32;
    fn viewer_pending() -> bool;
    fn viewer_wake() -> std::os::windows::io::RawHandle;
    fn viewer_notify();
    fn viewer_frame(b: *const u8, n: i32, display: bool) -> i32;
    fn mini_video_pending(hevc: bool) -> bool;
    fn viewer_video_modes(supported: bool, independent: bool);
    fn viewer_virtual(epoch: u32, width: u16, height: u16, hz: u16, flags: u16);
    fn viewer_driver_result(epoch: u32, result: i32);
    fn viewer_status(id: i32, fps: i32, rtt: i32, active: i32, kbps: u32, epoch: u32);
    fn viewer_foreground() -> bool;
    fn viewer_control(mode: i32, version: u32, owner: u64);
    fn viewer_desktop(count: i32, dual: bool);
    fn viewer_cursor(x: i32, y: i32);
    fn viewer_shape(screen: i32, kind: i32, w: i32, h: i32, x: i32, y: i32, rgba: *const u8);
    fn viewer_stop(prefs: *mut Preferences);
}
fn reset_pointer() {
    unsafe {
        viewer_cursor(-1, 0);
        viewer_shape(
            0,
            mini_core::cursor::Shape::Arrow as i32,
            0,
            0,
            0,
            0,
            std::ptr::null(),
        );
    }
}
struct Viewer {
    prefs: Preferences,
    key: Option<String>,
}
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { viewer_stop(&mut self.prefs) }
        if self
            .key
            .as_ref()
            .is_some_and(|key| self.prefs.save(key).is_err())
        {
            log("viewer_settings_error", json!({"action":"save"}));
        }
    }
}
fn native(rc: i32) -> Result<i32> {
    ensure!(rc >= 0, "Media Foundation / D3D11: 0x{:08X}", rc as u32);
    Ok(rc)
}
#[derive(Debug)]
struct Lost {
    switching: bool,
}
impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.switching {
            f.write_str("桌面切换期间连接中断，请重新连接并验证身份")
        } else {
            f.write_str("连接中断")
        }
    }
}
fn session(request: &Request, smoke: bool) -> Result<()> {
    if smoke && request.relay.is_some() {
        mini_core::storage::initialize()?;
    }
    let (link, local, remote) = request.open()?;
    let _direction = mini_core::control::direction::viewer(&link, remote)?;
    let identity = link.identity();
    let profile_key = display::device_key(
        identity
            .as_ref()
            .filter(|(_, verified)| *verified || request.relay.is_some())
            .map(|(key, _)| key.as_str()),
        &request.id,
        remote,
    );
    let peer = Peer::connect(link, false, local, remote)?;
    let _history =
        (!smoke).then(|| mini_core::storage::history::ConnectionLog::start(remote, true, identity));
    let t = Instant::now();
    let (mut list, mut dual) = loop {
        if let Some(Msg::Displays { list, dual }) = peer.receive()? {
            break (list, dual);
        }
        ensure!(t.elapsed().as_secs() < 4, "缺少显示器信息");
        std::thread::sleep(Duration::from_millis(10));
    };
    ensure!(!list.is_empty() && list.len() <= 16);
    let primary = list.iter().find(|d| d.primary).unwrap_or(&list[0]).id;
    let hidden = smoke && std::env::var_os("MINI_SMOKE_WINDOW").is_none();
    let prefs = if smoke {
        let native = std::env::var_os("MINI_SMOKE_NATIVE").is_some();
        Preferences {
            quality: if std::env::var_os("MINI_SMOKE_AUTO").is_some() {
                display::AUTO
            } else if native {
                3
            } else {
                2
            },
            frame_rate: if std::env::var_os("MINI_SMOKE_60").is_some() {
                60
            } else if std::env::var_os("MINI_SMOKE_15").is_some() {
                15
            } else {
                30
            },
            native_video: i32::from(native),
            ..Preferences::default()
        }
    } else {
        Preferences::load(&profile_key)
    };
    if !smoke {
        let id: Vec<_> = request.client_id.encode_utf16().chain([0]).collect();
        let address = if request.relay.is_some() {
            format!("中继 · {remote}")
        } else {
            remote.to_string()
        };
        let address: Vec<_> = address.encode_utf16().chain([0]).collect();
        unsafe { viewer_identity(id.as_ptr(), address.as_ptr()) };
        if let Ok(value) = std::env::var("MINI_REMOTE_WINDOW_THEME") {
            if let Ok(theme) = value.parse() {
                taskbar::viewer(theme);
            }
        }
    }
    let mut preferred = prefs;
    let mut edits = display::Edits::default();
    let project = |p: Preferences| {
        p.options()
            .for_peer(peer.video_modes, peer.picture_controls)
            .unwrap_or_default()
    };
    let mut options = project(preferred);
    unsafe { viewer_video_modes(peer.video_modes, peer.picture_controls) };
    native(unsafe { viewer_init(list.len() as i32, dual as i32, hidden as i32, &prefs) })?;
    let mut control = Status::initial(peer.input_control, peer.view_only());
    let initial_mode = if peer.view_only() {
        8
    } else if peer.input_control {
        control.mode as i32
    } else {
        0
    };
    unsafe { viewer_control(initial_mode, 0, 0) };
    let _v = Viewer {
        prefs,
        key: (!smoke).then_some(profile_key),
    };
    let mut sound = audio::ViewerAudio::new(if smoke { 0 } else { prefs.volume as u8 });
    // The viewer owns this auto-reset event for the life of the process.
    let wake = unsafe { viewer_wake() };
    let wake = (!wake.is_null())
        .then(|| unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(wake) });
    let (commands, inbox) = std::sync::mpsc::sync_channel(8);
    let mut automation = viewer_cli::ViewerState::new();
    let mut remote_clipboard = peer.clipboard_keys.then_some(false);
    let mut remote_files = !peer.file_policy;
    if !smoke {
        // Only an explicit request from the launcher closes a running viewer.
        // Closing the launcher alone still leaves the viewer usable.
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if line == "STOP" {
                    STOP_VIEWER.store(true, Ordering::Release);
                    break;
                }
                if let Some(state) = line.strip_prefix("CLIPBOARD ") {
                    LOCAL_CLIPBOARD.store(
                        match state {
                            "TEXT" => 1,
                            "ON" => 2,
                            "AUTO" => 3,
                            _ => 0,
                        },
                        Ordering::Release,
                    );
                    unsafe { viewer_notify() }
                } else if let Some(payload) = line.strip_prefix("CLI ") {
                    if commands.try_send(payload.to_owned()).is_ok() {
                        unsafe { viewer_notify() }
                    }
                } else if let Some(theme) = line.strip_prefix("THEME ").and_then(|s| s.parse().ok())
                {
                    taskbar::viewer(theme);
                }
            }
        });
        println!("CONNECTED {remote}");
    }
    let supported =
        unsafe { viewer_hevc() } && !(smoke && std::env::var_os("MINI_SMOKE_AVC").is_some());
    log("decoder_caps", json!({"hevc":supported}));
    peer.send(&Msg::Capabilities { hevc: supported })?;
    let mut hevc = false;
    let mut extended = false;
    let mut target_fps = 30;
    let mut current = primary;
    let mut selected = primary;
    let mut quality = preferred.profile(&list, current, options.native);
    let mut target_mbps = quality.mbps();
    peer.send(&Msg::View {
        id: primary,
        quality,
        video: peer.video_modes.then_some(options),
    })?;
    let check_rate = smoke && std::env::var_os("MINI_SMOKE_QOS").is_some();
    let check_quality = smoke && std::env::var_os("MINI_SMOKE_QUALITY").is_some();
    let mut buffer = vec![0; MAX_VIDEO];
    let mut epoch = 0;
    let mut enabled = false;
    let mut pending = true;
    let mut switching = false;
    let mut virtual_focus = None;
    let mut need_ack = false;
    let mut first = 0;
    let mut seq = 0;
    let mut ping = t;
    let mut pong = t;
    let mut last = t;
    let mut stat = t;
    let mut fps = 0;
    let mut rtt = 0;
    let mut presented = 0;
    let mut received = 0;
    let mut video_bytes = 0u64;
    let mut kbps = 0;
    let mut dropped = 0;
    let mut skipped_output = 0;
    let mut incomplete = 0;
    let mut mode = 0;
    let mut phase = 0;
    let mut visible = 0;
    let mut last_switch = t;
    let mut last_cursor = None;
    let mut shapes = mini_core::cursor::Receiver::default();
    let mut cursor_after = t;
    let mut recovering = false;
    let mut input_stalled = false;
    let mut recovery_count = 0;
    let mut last_loop = t;
    // Exercise a suspended video consumer in the headless regression test only.
    let mut stall = if smoke {
        std::env::var("MINI_SMOKE_STALL_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or_default()
            .min(12000)
    } else {
        0
    };
    let limit = if smoke {
        std::env::var("MINI_SMOKE_FRAMES")
            .ok()
            .and_then(|x| x.parse::<u32>().ok())
            .unwrap_or(24)
            .clamp(24, 360)
    } else {
        24
    };
    loop {
        if STOP_VIEWER.load(Ordering::Acquire) {
            let _ = peer.send(&Msg::Release);
            let _ = peer.send(&Msg::Stop);
            return Ok(());
        }
        peer.pump().map_err(|e| {
            if request.relay.is_some() && !e.is::<std::io::Error>() {
                e
            } else {
                e.context(Lost { switching })
            }
        })?;
        sound.player.pump(&peer);
        let gap = last_loop.elapsed();
        last_loop = Instant::now();
        if gap > Duration::from_millis(450) {
            log("consumer_lag", json!({"ms":gap.as_millis()}));
        }
        if pong.elapsed() >= Duration::from_secs(6) {
            return Err(anyhow::anyhow!("设备心跳超时").context(Lost { switching }));
        }
        if (hevc || extended) && !pending && last.elapsed() > Duration::from_secs(2) {
            log("decoder_fallback", json!({"stage":"timeout"}));
            peer.send(&Msg::Release)?;
            peer.send(&Msg::Fallback { epoch })?;
            enabled = false;
            pending = true;
        }
        if last.elapsed() >= Duration::from_secs(if switching { 45 } else { 5 }) {
            return Err(anyhow::anyhow!("设备画面超时").context(Lost { switching }));
        }
        if ping.elapsed() > Duration::from_millis(750) {
            peer.send(&Msg::Ping {
                ms: t.elapsed().as_millis() as u64,
            })
            .context(Lost { switching })?;
            ping = Instant::now();
        }
        automation.set_clipboard(
            LOCAL_CLIPBOARD.load(Ordering::Acquire),
            remote_clipboard,
            peer.files() && remote_files,
        );
        automation.expire();
        // A continuous file download must yield to presentation and local input.
        for _ in 0..64 {
            let Some(msg) = peer.receive()? else { break };
            match msg {
                Msg::DesktopPending { epoch: barrier } if peer.handoff => {
                    ensure!(!switching && barrier > epoch);
                    remote_clipboard = Some(false);
                    automation.invalidate_input();
                    epoch = barrier;
                    switching = true;
                    virtual_focus = None;
                    enabled = false;
                    recovering = false;
                    pending = true;
                    need_ack = false;
                    last_cursor = None;
                    reset_pointer();
                    shapes = Default::default();
                    last = Instant::now();
                    automation.size = (0, 0);
                    unsafe { viewer_desktop(0, false) };
                    log("desktop_pending", json!({"epoch":epoch}));
                }
                Msg::VirtualFocus { epoch: e, display }
                    if switching && peer.virtual_lifecycle && epoch == e =>
                {
                    virtual_focus = Some(u32::from(display));
                }
                Msg::Displays {
                    list: updated,
                    dual: both,
                } if switching => {
                    ensure!(
                        !updated.is_empty()
                            && updated.len() <= 16
                            && (!both || updated.len() == 2)
                            && updated
                                .iter()
                                .enumerate()
                                .all(|(i, d)| d.id as usize == i + 1)
                    );
                    list = updated;
                    dual = both;
                    current = virtual_focus
                        .take()
                        .filter(|id| list.iter().any(|d| d.id == *id))
                        .unwrap_or_else(|| list.iter().find(|d| d.primary).unwrap_or(&list[0]).id);
                    selected = current;
                    unsafe { viewer_desktop(list.len() as i32, dual) };
                    quality = preferred.profile(&list, current, options.native);
                    peer.send(&Msg::DesktopAck { epoch })?;
                    peer.send(&Msg::Capabilities { hevc: supported })?;
                    peer.send(&Msg::View {
                        id: current,
                        quality,
                        video: peer.video_modes.then_some(options),
                    })?;
                    switching = false;
                    last_switch = Instant::now();
                    last = last_switch;
                    log("desktop_resumed", json!({"epoch":epoch,"display":current}));
                }
                Msg::VirtualDriverResult { epoch: e, result }
                    if peer.virtual_lifecycle
                        && e == epoch
                        && enabled
                        && !switching
                        && control.owns() =>
                {
                    use mini_core::DriverResult;
                    let code = match result {
                        DriverResult::Requested => 1,
                        DriverResult::Unavailable => 2,
                        DriverResult::Missing => 3,
                        DriverResult::Ready => 4,
                    };
                    unsafe { viewer_driver_result(e, code) };
                }
                Msg::VirtualState {
                    epoch: e,
                    mode,
                    trial,
                    failed,
                    lifecycle,
                } if peer.virtual_display && e == epoch && enabled && !switching => {
                    let (w, h, hz) = mode.map_or((0, 0, 0), |m| (m.w, m.h, m.hz));
                    let mut flags = u16::from(trial) | (u16::from(failed) << 1);
                    if let Some(state) = lifecycle.filter(|s| peer.virtual_lifecycle && s.valid()) {
                        let kind = match state.kind {
                            VirtualKind::Available => 1,
                            VirtualKind::Headless => 2,
                            VirtualKind::Extension => 3,
                        };
                        flags |= (kind << 2) | (u16::from(state.keep) << 4);
                        flags |= (u16::from(state.slot) << 5)
                            | (u16::from(state.present) << 7)
                            | (u16::from(state.can_create) << 10)
                            | (u16::from(state.display.saturating_sub(1)) << 11)
                            | (u16::from(state.paced) << 15);
                    }
                    unsafe { viewer_virtual(e, w, h, hz, flags) };
                }
                Msg::InputState { status } if peer.input_control && status.version != 0 => {
                    if status.version != control.version || status.owns() != control.owns() {
                        automation.invalidate_input();
                    }
                    control = status;
                    unsafe { viewer_control(status.mode as i32, status.version, status.owner) };
                }
                Msg::ClipboardState { enabled, files } if peer.clipboard_keys => {
                    remote_clipboard = Some(enabled);
                    remote_files = files.unwrap_or(!peer.file_policy);
                    automation.set_clipboard(
                        LOCAL_CLIPBOARD.load(Ordering::Acquire),
                        remote_clipboard,
                        peer.files() && remote_files,
                    );
                }
                Msg::Files { packet } if peer.files() => {
                    let ready = control.owns()
                        && enabled
                        && !pending
                        && !recovering
                        && !switching
                        && last.elapsed() < Duration::from_secs(1)
                        && packet.scope.matches(epoch, selected, control.lease());
                    automation.file_message(&peer, packet, ready)?;
                }
                Msg::TextResult {
                    request,
                    status,
                    value,
                } => automation.complete(
                    request,
                    &status,
                    &value,
                    (control.owns()
                        && enabled
                        && !pending
                        && !recovering
                        && last.elapsed() < Duration::from_secs(1))
                    .then_some((
                        &peer,
                        TextTarget {
                            epoch,
                            id: selected,
                            lease: control.lease(),
                        },
                    )),
                ),
                Msg::AudioState { .. } => sound.update(&msg),
                Msg::Ready {
                    epoch: e,
                    id,
                    first: f,
                    w,
                    h,
                    quality: actual,
                    video,
                    hevc: codec,
                } => {
                    if switching || id != current || e <= epoch {
                        continue;
                    }
                    automation.invalidate_pending();
                    ensure!(!codec || supported, "unsupported codec");
                    quality = actual;
                    hevc = codec;
                    last = Instant::now();
                    recovering = false;
                    ensure!(
                        (peer.video_modes || video.is_none())
                            && options.accepts(id, w, h, quality, video),
                        "unexpected format"
                    );
                    target_fps = video.map_or(quality.fps(), |f| f.fps);
                    target_mbps = video.map_or(quality.mbps(), |f| f.mbps);
                    extended = target_fps > 30 || h > 1080 || (id != 0 && w > 1920);
                    if check_quality && id == 0 {
                        ensure!(
                            w == list[0].w * 2 && h == list[0].h,
                            "dual view unexpectedly downscaled"
                        );
                    }
                    epoch = e;
                    automation.size = (w, h);
                    reset_pointer();
                    shapes = Default::default();
                    cursor_after = Instant::now();
                    first = f;
                    enabled = false;
                    pending = false;
                    need_ack = true;
                    visible = 0;
                    let setup = unsafe {
                        viewer_size(
                            w as i32,
                            h as i32,
                            target_fps as i32,
                            id as i32,
                            quality as i32,
                            hevc,
                            target_mbps as i32,
                        )
                    };
                    if setup < 0 && (hevc || extended) {
                        log("decoder_fallback", json!({"stage":"setup","hr":setup}));
                        peer.send(&Msg::Fallback { epoch })?;
                        pending = true;
                        continue;
                    }
                    native(setup)?;
                    video_bytes = 0;
                    received = 0;
                    presented = 0;
                    dropped = 0;
                    skipped_output = 0;
                    incomplete = 0;
                    fps = 0;
                    kbps = 0;
                    stat = Instant::now();
                    log(
                        "format",
                        json!({"epoch":epoch,"id":id,"width":w,"height":h,"hevc":hevc,"quality":quality,"automatic_quality":preferred.quality==display::AUTO,"target_fps":target_fps,"target_mbps":target_mbps}),
                    );
                }
                Msg::Selected { epoch: e, id } if e >= epoch && !pending => {
                    if selected != id {
                        automation.invalidate_input();
                    }
                    if e != epoch {
                        reset_pointer();
                        shapes = Default::default();
                    }
                    epoch = e;
                    selected = id;
                    enabled = true;
                    unsafe { viewer_status(id as i32, fps, rtt, 1, kbps, epoch) };
                }
                Msg::Pong { ms } => {
                    pong = Instant::now();
                    rtt = (t.elapsed().as_millis() as u64)
                        .saturating_sub(ms)
                        .min(10000) as i32;
                }
                Msg::CursorShape { .. } | Msg::CursorPixels { .. }
                    if peer.cursor_shape && enabled && !pending =>
                {
                    if let Some((id, shape, image)) = shapes.receive(&msg, epoch) {
                        unsafe {
                            if let Some(b) = image {
                                viewer_shape(
                                    id as i32,
                                    shape as i32,
                                    b.w.into(),
                                    b.h.into(),
                                    b.x.into(),
                                    b.y.into(),
                                    b.rgba.as_ptr(),
                                );
                            } else {
                                viewer_shape(id as i32, shape as i32, 0, 0, 0, 0, std::ptr::null());
                            }
                        }
                    }
                }
                Msg::Cursor { epoch: e, id, x, y } if e == epoch && !pending => {
                    last_cursor = Some((id, x, y));
                    if Instant::now() < cursor_after {
                        continue;
                    }
                    let cx = if current == 0 {
                        (id as i32 - 1) * 32768 + x as i32 / 2
                    } else if current == id {
                        x as i32
                    } else {
                        -1
                    };
                    unsafe { viewer_cursor(cx, y.into()) }
                }
                Msg::Restarting => {
                    println!("HOST_RESTARTING");
                    return Ok(());
                }
                Msg::Stop => return Ok(()),
                _ => {}
            }
        }
        for i in 0..4 {
            // Make progress even during continuous motion. Between pictures,
            // give queued local input a turn without dropping H.264 references.
            if i > 0 && unsafe { viewer_pending() } {
                break;
            }
            let frame = peer.frame(&mut buffer, hevc)?;
            let (skipped, damaged) = peer.video_drops();
            incomplete += damaged;
            if skipped > 0 {
                if !recovering {
                    log("video_backlog", json!({"epoch":epoch,"discarded":skipped}));
                    peer.send(&Msg::Release)?;
                    recovering = true;
                }
                recovery_count += skipped;
                dropped += skipped;
            }
            let Some((n, ts)) = frame else {
                break;
            };
            received += 1;
            video_bytes += n as u64;
            if pending || epoch == 0 || ts.wrapping_sub(first) > 0x7fff_ffff {
                dropped += 1;
                continue;
            }
            if need_ack && visible == 0 && !mini_core::keyframe(&buffer[..n], hevc) {
                dropped += 1;
                continue;
            }
            visible += 1;
            // Never drop compressed references. During a burst, decode older pictures
            // without presenting them. Keep the first picture and at least one every 33 ms.
            let display = target_fps <= 30
                || need_ack
                || recovering
                || last.elapsed() >= Duration::from_millis(33)
                || !unsafe { mini_video_pending(hevc) };
            if !display {
                skipped_output += 1;
            }
            let rc = unsafe { viewer_frame(buffer.as_ptr(), n as i32, display) };
            if rc < 0 && (hevc || extended) {
                log("decoder_fallback", json!({"stage":"frame","hr":rc}));
                peer.send(&Msg::Release)?;
                peer.send(&Msg::Fallback { epoch })?;
                enabled = false;
                pending = true;
                break;
            }
            native(rc)?;
            if rc > 0 {
                last = Instant::now();
                if recovering {
                    log(
                        "video_resumed",
                        json!({"epoch":epoch,"discarded":recovery_count}),
                    );
                    recovering = false;
                    recovery_count = 0;
                }
                mode = rc;
                presented += 1;
                if need_ack {
                    peer.send(&Msg::Ack { epoch })?;
                    need_ack = false;
                    log(
                        "first_frame",
                        json!({"epoch":epoch,"elapsed_ms":last_switch.elapsed().as_millis(),"dxgi":rc==2}),
                    );
                }
            }
        }
        let mut change = None;
        // A suppressed key-up must not pin a lease indefinitely when only
        // the local renderer stalls. Never replay input on the next frame.
        let stalled = enabled && (recovering || last.elapsed() >= Duration::from_secs(1));
        if stalled != input_stalled {
            if stalled {
                peer.send(&Msg::Release)?;
            }
            input_stalled = stalled;
            unsafe {
                viewer_status(
                    selected as i32,
                    fps,
                    rtt,
                    (enabled && !stalled) as i32,
                    kbps,
                    epoch,
                )
            };
        }
        if stat.elapsed() >= Duration::from_secs(1) {
            let seconds = stat.elapsed().as_secs_f64();
            fps = (presented as f64 / seconds).round() as i32;
            kbps = (video_bytes as f64 * 0.008 / seconds).round() as u32;
            unsafe {
                viewer_status(
                    selected as i32,
                    fps,
                    rtt,
                    (enabled && !stalled) as i32,
                    kbps,
                    epoch,
                )
            };
            if !smoke {
                // The viewer may outlive the launcher and its status pipe.
                let _ = writeln!(std::io::stdout(), "STATS {fps} {rtt}");
            }
            log(
                "render_stats",
                json!({"epoch":epoch,"fps":fps,"kbps":kbps,"quality":quality,"rtt_ms":rtt,"received":received,"discarded":dropped+skipped_output,"skipped_output":skipped_output,"incomplete":incomplete,"dxgi":mode==2,"cursor_seen":last_cursor.is_some()}),
            );
            peer.send(&Msg::Feedback {
                // Exercise the actual capture pacing path without touching the LAN configuration.
                rtt_ms: if check_rate && t.elapsed() < Duration::from_secs(5) {
                    600
                } else {
                    rtt as u32
                },
                drops: dropped,
                network: peer.network(hevc),
            })
            .context(Lost { switching })?;
            stat = Instant::now();
            presented = 0;
            video_bytes = 0;
            received = 0;
            dropped = 0;
            skipped_output = 0;
            incomplete = 0;
        }
        #[cfg(debug_assertions)]
        if smoke && enabled && visible >= 8 && seq == 0 && std::env::var("MINI_XVFB_TEST").is_ok() {
            ensure!(list.len() == 1 && list[0].w == 640 && list[0].h == 480 && !dual);
            for down in [true, false] {
                seq += 1;
                peer.send(&Msg::Mouse {
                    lease: control.lease(),
                    epoch,
                    id: selected,
                    x: 16384,
                    y: 32768,
                    seq,
                    button: 1,
                    down,
                })?;
                peer.send(&Msg::Key {
                    lease: control.lease(),
                    epoch,
                    id: selected,
                    scan: 30,
                    down,
                })?;
            }
            peer.send(&Msg::Key {
                lease: control.lease(),
                epoch,
                id: selected,
                scan: 42,
                down: true,
            })?;
            peer.send(&Msg::Release)?;
        }
        if smoke && enabled && visible >= limit {
            phase += 1;
            if check_quality && phase < (if dual { 8 } else { 4 }) {
                quality = [
                    Quality::High,
                    Quality::Smooth,
                    Quality::Standard,
                    Quality::Ultra,
                ][phase % 4];
                change = Some(if phase < 4 { primary } else { 0 });
            } else if phase == 1 && dual && !check_rate {
                change = Some(0);
            } else if phase == 2 && dual {
                change = Some(if primary == 1 { 2 } else { 1 });
            } else {
                peer.send(&Msg::Stop)?;
                std::thread::sleep(Duration::from_millis(100));
                log(
                    "smoke_pass",
                    json!({"views":phase,"dxgi":mode==2,"rtt_ms":rtt}),
                );
                return Ok(());
            }
        }
        if stall > 0 && enabled && visible >= 60 {
            log("test_render_pause", json!({"ms":stall}));
            std::thread::sleep(Duration::from_millis(stall));
            stall = 0;
        }
        loop {
            let mut event = [0; 7];
            match unsafe { viewer_poll(event.as_mut_ptr()) } {
                -1 => {
                    let _ = peer.send(&Msg::Release);
                    let _ = peer.send(&Msg::Stop);
                    return Ok(());
                }
                0 => break,
                _ => {}
            }
            if event[0] == 5 {
                log("window_move_start", json!({"epoch":epoch}));
            } else if event[0] == 6 {
                log(
                    "window_move_end",
                    json!({"epoch":epoch,"elapsed_ms":event[1]}),
                );
            }
            if event[0] == 8 {
                log(
                    "display_scale",
                    json!({"native_pixels":event[1]!=0,"width":event[2],"height":event[3]}),
                );
            }
            if event[0] == 9 {
                log(
                    "viewer_settings",
                    json!({"zoom_permille":event[1],"sharpness":event[2],"dock_pinned":event[3]!=0}),
                );
            }
            if smoke {
                continue;
            }
            // The UI owns keyboard focus. Do not retarget queued input to a
            // different monitor or desktop when its Selected arrives first.
            let [kind, a, b, c, d, version, input_epoch] = event;
            if matches!(kind, 1 | 2 | 13 | 17 | 18 | 20 | 22)
                && (version as u32 != control.version || input_epoch as u32 != epoch)
            {
                continue;
            }
            if matches!(kind, 3 | 4 | 14) || (kind == 1 && c > 0 && d != 0) || (kind == 2 && b != 0)
            {
                automation.cancel_clipboard();
            }
            match kind {
                19 => automation.poll_files(&peer, None)?,
                17 | 18 | 20 | 22
                    if enabled
                        && control.owns()
                        && !switching
                        && !pending
                        && !recovering
                        && !need_ack
                        && change.is_none()
                        && selected == b as u32
                        && last.elapsed() < Duration::from_secs(1) =>
                {
                    let target = TextTarget {
                        epoch,
                        id: selected,
                        lease: control.lease(),
                    };
                    if kind == 22 {
                        // One explicit toolbar action, independent of clipboard
                        // sharing. Send the entire chord in this pump iteration.
                        if unsafe { viewer_foreground() } {
                            target.send_chord(&peer, 56, 62)?;
                        }
                    } else if kind == 18 {
                        automation.file_drop(&peer, target, a, current, c as u16, d as u16);
                    } else if kind == 20 {
                        automation.drag_out(&peer, target, (c, d))?;
                    } else {
                        automation.clipboard(&peer, target, a, d as u32);
                    }
                }
                20 => peer.send(&Msg::Release)?,
                15 | 16 | 21
                    if peer.virtual_display
                        && enabled
                        && !switching
                        && !recovering
                        && control.owns()
                        && version as u32 == control.version
                        && d as u32 == epoch =>
                {
                    let message = if kind == 15 {
                        let mode = mini_core::DisplayMode {
                            w: a as u16,
                            h: b as u16,
                            hz: (c & 255) as u16,
                        };
                        if !mode.valid() {
                            continue;
                        }
                        Msg::VirtualSet {
                            epoch,
                            version: control.version,
                            slot: peer.virtual_lifecycle.then_some((c >> 8) as u8),
                            mode,
                        }
                    } else if kind == 21 {
                        if !peer.virtual_lifecycle {
                            continue;
                        }
                        let action = match a {
                            1 => VirtualAction::Create,
                            2 => VirtualAction::Keep,
                            3 => VirtualAction::AutoDestroy,
                            4 => VirtualAction::Destroy,
                            5 => VirtualAction::DestroyAndDisconnect,
                            6 => VirtualAction::Select,
                            7 => VirtualAction::OpenDriver,
                            8 => VirtualAction::RecheckDriver,
                            9 => {
                                let copied =
                                    mini_host::clipboard_write(mini_core::VIRTUAL_DRIVER_PAGE);
                                unsafe { viewer_driver_result(epoch, if copied { 5 } else { 6 }) };
                                continue;
                            }
                            _ => continue,
                        };
                        Msg::VirtualManage {
                            epoch,
                            version: control.version,
                            slot: b as u8,
                            action,
                        }
                    } else {
                        Msg::VirtualDecide {
                            epoch,
                            version: control.version,
                            keep: a != 0,
                        }
                    };
                    peer.send(&message)?;
                }
                12 if !switching => {
                    edits.record(preferred, a, b, c, Instant::now());
                }
                10 => sound.select(a, b),
                11 => sound.volume(a),
                3 if enabled && last_switch.elapsed() > Duration::from_millis(250) => {
                    change = Some(a as u32);
                    break;
                }
                4 => {
                    peer.send(&Msg::Release)?;
                }
                13 if enabled && !recovering && last.elapsed() < Duration::from_secs(1) => {
                    let action = match a {
                        1 => Action::Claim,
                        2 => Action::Take,
                        3 => Action::Yield,
                        _ => continue,
                    };
                    if control.allows(action) {
                        peer.send(&Msg::InputRequest {
                            epoch,
                            version: control.version,
                            action,
                        })?;
                    }
                }
                14 if enabled && current == 0 && matches!(a, 1 | 2) && a as u32 != selected => {
                    peer.send(&Msg::Select {
                        epoch,
                        id: a as u32,
                    })?;
                    enabled = false;
                    unsafe { viewer_status(0, 0, rtt, 0, 0, epoch) };
                }
                1 if enabled
                    && control.owns()
                    && !recovering
                    && last.elapsed() < Duration::from_secs(1) =>
                {
                    let (id, x) = if current == 0 {
                        (
                            if a < 32768 { 1 } else { 2 },
                            ((a % 32768) * 65535 / 32767) as u16,
                        )
                    } else {
                        (current, a as u16)
                    };
                    if id != selected {
                        continue;
                    }
                    seq += 1;
                    peer.send(&Msg::Mouse {
                        lease: control.lease(),
                        epoch,
                        id,
                        x,
                        y: b as u16,
                        seq,
                        button: c as u8,
                        down: d != 0,
                    })?;
                    // Clear the overlay and discard position packets already in flight.
                    cursor_after = Instant::now() + mini_core::CURSOR_ECHO_WINDOW;
                    unsafe { viewer_cursor(-1, 0) }
                }
                2 if enabled
                    && control.owns()
                    && !recovering
                    && last.elapsed() < Duration::from_secs(1) =>
                {
                    peer.send(&Msg::Key {
                        lease: control.lease(),
                        epoch,
                        id: selected,
                        scan: a as u16,
                        down: b != 0,
                    })?;
                    if b != 0 && c == 1 {
                        automation.cut(
                            TextTarget {
                                epoch,
                                id: selected,
                                lease: control.lease(),
                            },
                            d as u32,
                        );
                    }
                }
                _ => (),
            }
        }
        if let Ok(command) = inbox.try_recv() {
            let ready = enabled
                && !pending
                && !recovering
                && !need_ack
                && change.is_none()
                && last.elapsed() < Duration::from_secs(1);
            let stats = json!({"view":current,"selected":selected,"input_ready":ready && control.owns(),
                "view_ready":ready, "control":control, "input_control":peer.input_control,
                "fps":fps,"rtt_ms":rtt,"kbps":kbps,"codec":if hevc{"h265"}else{"h264"},
                "quality":quality,"automatic_quality":preferred.quality==display::AUTO,"target_fps":target_fps,"target_mbps":target_mbps,"frame_age_ms":last.elapsed().as_millis()});
            let mut ctx = viewer_cli::Context {
                peer: &peer,
                control,
                epoch,
                selected,
                ready,
                seq: &mut seq,
                list: &list,
                dual,
                stats,
                change: &mut change,
            };
            automation.handle(&command, &mut ctx);
        }
        if enabled && !switching {
            if let Some(next) = edits.take_if_due(Instant::now(), change.is_some()) {
                if next != preferred {
                    preferred = next;
                    options = project(preferred);
                    change.get_or_insert(current);
                }
            }
        }
        if let Some(id) = change {
            if !smoke {
                quality = preferred.profile(&list, id, options.native);
            }
            peer.send(&Msg::Release)?;
            if last_switch.elapsed() < Duration::from_millis(120) {
                std::thread::sleep(
                    Duration::from_millis(120).saturating_sub(last_switch.elapsed()),
                );
            }
            peer.send(&Msg::View {
                id,
                quality,
                video: peer.video_modes.then_some(options),
            })?;
            current = id;
            pending = true;
            enabled = false;
            last_switch = Instant::now();
            unsafe { viewer_status(0, 0, rtt, 0, 0, epoch) }
        }
        let file_target = (enabled
            && !switching
            && !pending
            && !recovering
            && !need_ack
            && !stalled
            && control.owns()
            && LOCAL_CLIPBOARD.load(Ordering::Acquire) >= 2
            && remote_files
            && remote_clipboard == Some(true))
        .then_some(TextTarget {
            epoch,
            id: selected,
            lease: control.lease(),
        });
        automation.poll_files(&peer, file_target)?;
        automation.refresh_paste_hint();
        if !unsafe { mini_video_pending(hevc) } {
            peer.wait(2, wake);
        }
    }
}
