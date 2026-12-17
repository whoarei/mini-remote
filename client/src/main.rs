#![windows_subsystem = "windows"]
mod access;
mod audio;
mod autostart;
mod cli;
mod conversation;
mod display;
mod help;
mod host_access;
mod taskbar;
mod tray;
mod update;
mod viewer_cli;
use access::{Request, Unavailable};
use anyhow::{ensure, Context, Result};
use display::Preferences;
use mini_core::{
    desktop,
    rtc::Peer,
    telemetry::{init_version, log},
    Msg, Quality, MAX_VIDEO,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::Manager;

extern "C" {
    fn viewer_identity(id: *const u16, ip: *const u16);
    fn viewer_theme(rgb: u32, icon: *const u16);
    fn viewer_init(count: i32, dual: i32, hidden: i32, prefs: *const Preferences) -> i32;
    fn viewer_hevc() -> bool;
    fn viewer_size(w: i32, h: i32, fps: i32, view: i32, quality: i32, hevc: bool) -> i32;
    fn viewer_poll(e: *mut i32) -> i32;
    fn viewer_frame(b: *const u8, n: i32) -> i32;
    fn viewer_status(id: i32, fps: i32, rtt: i32, active: i32, kbps: u32);
    fn viewer_cursor(x: i32, y: i32);
    fn viewer_stop(prefs: *mut Preferences);
}
struct Viewer {
    prefs: Preferences,
    save: bool,
}
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { viewer_stop(&mut self.prefs) }
        if self.save && self.prefs.save().is_err() {
            log("viewer_settings_error", json!({"action":"save"}));
        }
    }
}
fn native(rc: i32) -> Result<i32> {
    ensure!(rc >= 0, "Media Foundation / D3D11: 0x{:08X}", rc as u32);
    Ok(rc)
}
#[derive(Debug)]
struct Lost;
impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "连接中断")
    }
}
fn session(request: &Request, smoke: bool) -> Result<()> {
    let (link, local, remote) = request.open()?;
    let peer = Peer::connect(link, false, local, remote)?;
    let t = Instant::now();
    let (list, dual) = loop {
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
        Preferences::default()
    } else {
        Preferences::load()
    };
    if !smoke {
        let id: Vec<_> = request.client_id.encode_utf16().chain([0]).collect();
        let address: Vec<_> = remote.to_string().encode_utf16().chain([0]).collect();
        unsafe { viewer_identity(id.as_ptr(), address.as_ptr()) };
        if let Ok(value) = std::env::var("MINI_REMOTE_WINDOW_THEME") {
            if let Ok(theme) = value.parse() {
                taskbar::viewer(theme);
            }
        }
    }
    native(unsafe { viewer_init(list.len() as i32, dual as i32, hidden as i32, &prefs) })?;
    let _v = Viewer {
        prefs,
        save: !smoke,
    };
    let mut sound = audio::ViewerAudio::new(if smoke { 0 } else { prefs.volume as u8 });
    let (commands, inbox) = std::sync::mpsc::sync_channel(8);
    let mut automation = viewer_cli::ViewerState::new();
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
                if let Some(payload) = line.strip_prefix("CLI ") {
                    let _ = commands.try_send(payload.to_owned());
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
    let mut current = primary;
    let mut selected = primary;
    let mut quality = prefs.profile();
    peer.send(&Msg::View {
        id: primary,
        quality,
    })?;
    let check_rate = smoke && std::env::var_os("MINI_SMOKE_QOS").is_some();
    let check_quality = smoke && std::env::var_os("MINI_SMOKE_QUALITY").is_some();
    let mut buffer = vec![0; MAX_VIDEO];
    let mut epoch = 0;
    let mut enabled = false;
    let mut pending = true;
    let mut need_ack = false;
    let mut first = 0;
    let mut key_focus = true;
    let mut suppress = false;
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
    let mut mode = 0;
    let mut phase = 0;
    let mut visible = 0;
    let mut last_switch = t;
    let mut last_cursor = None;
    let mut cursor_after = t;
    let mut recovering = false;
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
        peer.pump().context(Lost)?;
        sound.player.pump(&peer);
        let gap = last_loop.elapsed();
        last_loop = Instant::now();
        if gap > Duration::from_millis(450) {
            log("consumer_lag", json!({"ms":gap.as_millis()}));
        }
        if pong.elapsed() >= Duration::from_secs(6) {
            return Err(anyhow::anyhow!("设备心跳超时").context(Lost));
        }
        if hevc && !pending && last.elapsed() > Duration::from_secs(2) {
            log("decoder_fallback", json!({"stage":"timeout"}));
            peer.send(&Msg::Release)?;
            peer.send(&Msg::Fallback { epoch })?;
            enabled = false;
            pending = true;
        }
        if last.elapsed() >= Duration::from_secs(5) {
            return Err(anyhow::anyhow!("设备画面超时").context(Lost));
        }
        if ping.elapsed() > Duration::from_millis(750) {
            peer.send(&Msg::Ping {
                ms: t.elapsed().as_millis() as u64,
            })?;
            ping = Instant::now();
        }
        automation.expire();
        while let Some(msg) = peer.receive()? {
            match msg {
                Msg::TextResult {
                    request,
                    status,
                    value,
                } => automation.complete(
                    request,
                    &status,
                    &value,
                    epoch,
                    enabled && !pending && !recovering && last.elapsed() < Duration::from_secs(1),
                ),
                Msg::AudioState { .. } => sound.update(&msg),
                Msg::Ready {
                    epoch: e,
                    id,
                    first: f,
                    w,
                    h,
                    quality: actual,
                    hevc: codec,
                } => {
                    if id != current || e <= epoch {
                        continue;
                    }
                    ensure!(!codec || supported, "unsupported codec");
                    quality = actual;
                    hevc = codec;
                    last = Instant::now();
                    recovering = false;
                    ensure!(
                        w > 0 && w <= (if id == 0 { 3840 } else { 1920 }) && h > 0 && h <= 1080,
                        "unexpected format"
                    );
                    if check_quality && id == 0 {
                        ensure!(
                            w == list[0].w * 2 && h == list[0].h,
                            "dual view unexpectedly downscaled"
                        );
                    }
                    epoch = e;
                    automation.size = (w, h);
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
                            quality.fps() as i32,
                            id as i32,
                            quality as i32,
                            hevc,
                        )
                    };
                    if setup < 0 && hevc {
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
                    fps = 0;
                    kbps = 0;
                    stat = Instant::now();
                    log(
                        "format",
                        json!({"epoch":epoch,"id":id,"width":w,"height":h,"hevc":hevc,"quality":quality,"target_fps":quality.fps(),"target_mbps":quality.mbps()}),
                    );
                }
                Msg::Selected { epoch: e, id } if e >= epoch && !pending => {
                    epoch = e;
                    selected = id;
                    enabled = true;
                    unsafe { viewer_status(id as i32, fps, rtt, 1, kbps) };
                }
                Msg::Pong { ms } => {
                    pong = Instant::now();
                    rtt = (t.elapsed().as_millis() as u64)
                        .saturating_sub(ms)
                        .min(10000) as i32;
                }
                Msg::Cursor { epoch: e, id, x, y } if e == epoch => {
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
                Msg::Stop => return Ok(()),
                _ => {}
            }
        }
        for _ in 0..4 {
            let frame = peer.frame(&mut buffer, hevc)?;
            let skipped = peer.video_drops();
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
            let rc = unsafe { viewer_frame(buffer.as_ptr(), n as i32) };
            if rc < 0 && hevc {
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
        if stat.elapsed() >= Duration::from_secs(1) {
            let seconds = stat.elapsed().as_secs_f64();
            fps = (presented as f64 / seconds).round() as i32;
            kbps = (video_bytes as f64 * 0.008 / seconds).round() as u32;
            unsafe { viewer_status(selected as i32, fps, rtt, enabled as i32, kbps) };
            if !smoke {
                // The viewer may outlive the launcher and its status pipe.
                let _ = writeln!(std::io::stdout(), "STATS {fps} {rtt}");
            }
            log(
                "render_stats",
                json!({"epoch":epoch,"fps":fps,"kbps":kbps,"quality":quality,"rtt_ms":rtt,"received":received,"discarded":dropped,"dxgi":mode==2,"cursor_seen":last_cursor.is_some()}),
            );
            peer.send(&Msg::Feedback {
                // Exercise the actual capture pacing path without touching the LAN configuration.
                rtt_ms: if check_rate && t.elapsed() < Duration::from_secs(5) {
                    600
                } else {
                    rtt as u32
                },
                drops: dropped,
            })?;
            stat = Instant::now();
            presented = 0;
            video_bytes = 0;
            received = 0;
            dropped = 0;
        }
        #[cfg(debug_assertions)]
        if smoke && enabled && visible >= 8 && seq == 0 && std::env::var("MINI_XVFB_TEST").is_ok() {
            ensure!(list.len() == 1 && list[0].w == 640 && list[0].h == 480 && !dual);
            for down in [true, false] {
                seq += 1;
                peer.send(&Msg::Mouse {
                    epoch,
                    id: selected,
                    x: 16384,
                    y: 32768,
                    seq,
                    button: 1,
                    down,
                })?;
                peer.send(&Msg::Key {
                    epoch,
                    id: selected,
                    scan: 30,
                    down,
                })?;
            }
            peer.send(&Msg::Key {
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
            let mut event = [0; 5];
            match unsafe { viewer_poll(event.as_mut_ptr()) } {
                -1 => {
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
            let [kind, a, b, c, d] = event;
            match kind {
                10 => sound.select(a, b),
                11 => sound.volume(a),
                3 if enabled && last_switch.elapsed() > Duration::from_millis(250) => {
                    change = Some(a as u32);
                    break;
                }
                7 if enabled => {
                    if let Some(&next) = Quality::ALL.get(a as usize) {
                        if next != quality {
                            quality = next;
                            change = Some(current);
                            break;
                        }
                    }
                }
                4 => {
                    peer.send(&Msg::Release)?;
                    suppress = false;
                }
                1 if enabled && !recovering && last.elapsed() < Duration::from_secs(1) => {
                    let (id, x) = if current == 0 {
                        (
                            if a < 32768 { 1 } else { 2 },
                            ((a % 32768) * 65535 / 32767) as u16,
                        )
                    } else {
                        (current, a as u16)
                    };
                    if suppress {
                        if c != 0 && d == 0 {
                            suppress = false
                        }
                        continue;
                    }
                    if id != selected {
                        if c == 1 && d != 0 {
                            peer.send(&Msg::Select { epoch, id })?;
                            enabled = false;
                            key_focus = false;
                            suppress = true;
                        } else if c > 0 && d == 0 {
                            peer.send(&Msg::Release)?;
                        }
                        continue;
                    }
                    if c > 0 && d != 0 {
                        key_focus = true
                    }
                    seq += 1;
                    peer.send(&Msg::Mouse {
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
                    && !recovering
                    && key_focus
                    && last.elapsed() < Duration::from_secs(1) =>
                {
                    peer.send(&Msg::Key {
                        epoch,
                        id: selected,
                        scan: a as u16,
                        down: b != 0,
                    })?
                }
                _ => {
                    if kind == 1 && c != 0 && d == 0 {
                        suppress = false;
                    }
                }
            }
        }
        if let Ok(command) = inbox.try_recv() {
            let ready = enabled
                && !pending
                && !recovering
                && !need_ack
                && change.is_none()
                && last.elapsed() < Duration::from_secs(1);
            let stats = json!({"view":current,"selected":selected,"input_ready":ready,
                "fps":fps,"rtt_ms":rtt,"kbps":kbps,"codec":if hevc{"h265"}else{"h264"},
                "quality":quality,"frame_age_ms":last.elapsed().as_millis()});
            let mut ctx = viewer_cli::Context {
                peer: &peer,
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
        if let Some(id) = change {
            peer.send(&Msg::Release)?;
            if last_switch.elapsed() < Duration::from_millis(120) {
                std::thread::sleep(
                    Duration::from_millis(120).saturating_sub(last_switch.elapsed()),
                );
            }
            peer.send(&Msg::View { id, quality })?;
            current = id;
            pending = true;
            enabled = false;
            key_focus = false;
            last_switch = Instant::now();
            unsafe { viewer_status(0, 0, rtt, 0, 0) }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
#[tauri::command]
fn local_desktop() -> desktop::DesktopInfo {
    desktop::local()
}

#[tauri::command]
async fn list_devices() -> Result<Vec<access::Row>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let start = Instant::now();
        let result = desktop::nearby();
        log(
            "discovery",
            json!({"elapsed_ms":start.elapsed().as_millis(),
            "count":result.as_ref().ok().map(Vec::len),"ok":result.is_ok()}),
        );
        let failed = result.is_err();
        let rows = access::rows(result.unwrap_or_default());
        if failed && rows.is_empty() {
            return Err("未能获取局域网设备".to_owned());
        }
        Ok(rows)
    })
    .await
    .map_err(|_| "发现服务异常，请重试".to_owned())?
}
#[tauri::command]
fn forget(id: String) -> Result<(), String> {
    access::forget(&id).map_err(|_| "无法移除本地凭据".into())
}

static STOP_VIEWER: AtomicBool = AtomicBool::new(false);
static WINDOW_THEME: AtomicU64 = AtomicU64::new(0x225de9_92baff);
static SESSION: Mutex<Sessions> = Mutex::new(Sessions {
    host: None,
    viewers: BTreeMap::new(),
});
static EXITING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Listening,
    Sharing,
    Inviting,
    Hosting,
    Viewing(usize),
}

struct Session {
    pause_on_exit: bool,
    pending: Option<host_access::Pending>,
    pipe: std::process::ChildStdin,
    activity: Activity,
}

struct ViewSession {
    // The slot remains reserved while a trusted connection is rediscovered.
    pipe: Option<std::process::ChildStdin>,
    cancelled: Arc<AtomicBool>,
}
impl ViewSession {
    fn stop(&mut self) -> std::io::Result<()> {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(pipe) = &mut self.pipe {
            writeln!(pipe, "STOP")?;
        }
        Ok(())
    }
}

struct Sessions {
    host: Option<Session>,
    viewers: BTreeMap<String, ViewSession>,
}
impl Sessions {
    fn idle(&self) -> bool {
        self.host.is_none() && self.viewers.is_empty()
    }
    fn activity(&self) -> Option<Activity> {
        self.host
            .as_ref()
            .map(|h| h.activity)
            .or_else(|| (!self.viewers.is_empty()).then_some(Activity::Viewing(self.viewers.len())))
    }
    fn stop_all(&mut self) -> Result<(), String> {
        let mut failed = false;
        if let Some(host) = &mut self.host {
            failed = writeln!(host.pipe, "STOP").is_err();
        }
        for v in self.viewers.values_mut() {
            failed |= v.stop().is_err();
        }
        if failed {
            Err("部分会话已结束或无法通知，请检查会话状态".into())
        } else {
            Ok(())
        }
    }
}

struct ClearSession(tauri::AppHandle, Option<String>);
impl Drop for ClearSession {
    fn drop(&mut self) {
        let activity = {
            let mut session = SESSION.lock().unwrap();
            if let Some(id) = &self.1 {
                session.viewers.remove(id);
            } else {
                session.host = None;
            }
            session.activity()
        };
        if EXITING.load(Ordering::SeqCst) && activity.is_none() {
            self.0.exit(0);
        } else {
            tray::activity(&self.0, activity);
        }
    }
}

#[tauri::command]
async fn share(
    window: tauri::Window,
    ip: std::net::Ipv4Addr,
    clipboard: bool,
    standby: Option<bool>,
    watch: Option<serde_json::Value>,
    status: tauri::ipc::Channel<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        share_worker(
            window,
            ip,
            clipboard,
            standby.unwrap_or(false),
            watch,
            status,
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn share_worker(
    window: tauri::Window,
    ip: std::net::Ipv4Addr,
    clipboard: bool,
    standby: bool,
    watch: Option<serde_json::Value>,
    status: tauri::ipc::Channel<String>,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    ensure!(
        desktop::local().addresses.contains(&ip),
        "请重新选择本机局域网地址"
    );
    let mut session = SESSION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在更新或启动会话，请稍后再试"))?;
    ensure!(session.idle(), "请先结束当前会话");
    ensure!(!EXITING.load(Ordering::SeqCst), "正在退出");
    let viewing = watch.is_some();
    let policy = match watch {
        Some(v) => v,
        None => host_access::policy(ip, standby)?,
    };
    ensure!(mini_host::desktop_available(), "请先解锁本机");
    let mut worker = Command::new(std::env::current_exe()?)
        .arg("--host")
        .arg(ip.to_string())
        .arg(if viewing {
            "--watch"
        } else if standby {
            "--access"
        } else {
            "--invite"
        })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    writeln!(worker.stdin.as_mut().unwrap(), "{policy}")?;
    if clipboard && !viewing {
        writeln!(worker.stdin.as_mut().unwrap(), "CLIPBOARD ON")?;
    }
    let activity = if standby {
        Activity::Listening
    } else {
        Activity::Inviting
    };
    session.host = Some(Session {
        pause_on_exit: false,
        pending: None,
        pipe: worker.stdin.take().unwrap(),
        activity,
    });
    drop(session);
    let _clear = ClearSession(window.app_handle().clone(), None);
    tray::activity(window.app_handle(), Some(activity));
    for mut line in BufReader::new(worker.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
    {
        if let Some(key) = line.strip_prefix("SUSPEND ") {
            if host_access::pause(key).is_err() {
                let _ = status.send("ACCESS_ERROR".to_owned());
            }
            continue;
        }
        if line.starts_with("APPROVE ") {
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.pending = host_access::Pending::parse(&line, ip);
            }
            let mut parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() >= 5 && mini_core::access::valid_key(parts[3]) {
                parts[3] = &parts[3][..8];
                line = parts.join(" ");
            }
            tray::show(window.app_handle());
        } else if line.starts_with("REJECTED ") {
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.pending = None;
            }
        } else if line.starts_with("PAIRED ") {
            if let Some((prefix, key)) = line.rsplit_once(' ') {
                if mini_core::access::valid_key(key) {
                    line = format!("{prefix} trusted");
                }
            }
            let activity = if viewing {
                Activity::Sharing
            } else {
                Activity::Hosting
            };
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.activity = activity;
            }
            tray::activity(window.app_handle(), Some(activity));
        }
        if status.send(line).is_err() {
            if let Ok(mut guard) = SESSION.lock() {
                if let Some(active) = guard.host.as_mut() {
                    let _ = writeln!(active.pipe, "STOP");
                }
            }
            break;
        }
    }
    let result = worker.wait()?;
    if SESSION
        .lock()
        .unwrap()
        .host
        .as_ref()
        .is_some_and(|s| s.pause_on_exit)
    {
        let _ = status.send("PAUSED".into());
    }
    ensure!(
        result.success(),
        "被控会话已停止，请检查网卡、端口及系统视频编码支持"
    );
    Ok(())
}

#[tauri::command]
fn disable_clipboard() -> Result<(), String> {
    if let Some(active) = SESSION.lock().map_err(|_| "无法读取会话")?.host.as_mut() {
        writeln!(active.pipe, "CLIPBOARD OFF").map_err(|_| "无法通知被控会话")?;
    }
    Ok(())
}

#[tauri::command]
fn invite_again() -> Result<(), String> {
    let mut session = SESSION.lock().map_err(|_| "无法读取会话状态")?;
    let active = session.host.as_mut().ok_or("会话已结束")?;
    writeln!(active.pipe, "INVITE").map_err(|_| "无法发出邀请".into())
}

#[tauri::command]
fn approve_share(request: u64, allow: bool, trust: Option<bool>) -> Result<(), String> {
    let mut session = SESSION.lock().map_err(|_| "无法读取会话状态")?;
    let active = session.host.as_mut().ok_or("请求已结束")?;
    let decision = if !allow {
        "NO"
    } else if let Some(p) = active.pending.as_ref() {
        if p.id != request {
            return Err("请求已过期".into());
        }
        p.approve(trust.unwrap_or(false))
            .map_err(|_| "授权过期或无法保存绑定")?
    } else if trust == Some(true) {
        return Err("请求不支持信任".into());
    } else {
        "YES"
    };
    active.pending = None;
    writeln!(active.pipe, "{decision} {request}").map_err(|_| "请求已结束".into())
}

#[tauri::command]
fn disconnect_peer(id: u64) -> Result<(), String> {
    let mut session = SESSION.try_lock().map_err(|_| "会话繁忙，请重试")?;
    let host = session
        .host
        .as_mut()
        .filter(|s| matches!(s.activity, Activity::Hosting | Activity::Sharing))
        .ok_or("被控会话已结束")?;
    writeln!(host.pipe, "DISCONNECT {id}").map_err(|_| "无法断开此连接".into())
}

#[tauri::command]
fn disconnect(client_id: Option<String>) -> Result<(), String> {
    let mut session = SESSION.try_lock().map_err(|_| "正在启动或更新")?;
    if let Some(id) = client_id {
        let viewer = session.viewers.get_mut(&id).ok_or("远控会话已结束")?;
        return viewer.stop().map_err(|_| "无法通知远控窗口".into());
    }
    session.stop_all()
}

#[tauri::command]
async fn connect(
    app: tauri::AppHandle,
    client_id: String,
    request: Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String, String> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let activity = {
        let mut sessions = SESSION.try_lock().map_err(|_| "正在更新或启动会话")?;
        if sessions.host.is_some() || EXITING.load(Ordering::SeqCst) {
            return Err("请先结束被控会话或等待退出".into());
        }
        if client_id.is_empty() || sessions.viewers.contains_key(&client_id) {
            return Err("会话编号无效或重复".into());
        }
        sessions.viewers.insert(
            client_id.clone(),
            ViewSession {
                pipe: None,
                cancelled: cancelled.clone(),
            },
        );
        sessions.activity()
    };
    let clear = ClearSession(app.clone(), Some(client_id.clone()));
    tray::activity(&app, activity);
    tauri::async_runtime::spawn_blocking(move || {
        let _clear = clear;
        view_loop(&client_id, &cancelled, request, status).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn view_loop(
    id: &str,
    cancelled: &AtomicBool,
    mut request: Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String> {
    request.client_id = id.to_string();
    let mut deadline = Instant::now();
    let mut retried_handshake = false;
    loop {
        let result = run_worker(id, cancelled, &request, status.clone())?;
        if result == "closed" || cancelled.load(Ordering::SeqCst) {
            return Ok("closed".into());
        }
        if result == "lost" {
            deadline = Instant::now() + Duration::from_secs(30);
            retried_handshake = false;
        } else if result == "interrupted" {
            ensure!(!retried_handshake, "重连握手中断，请检查网络和设备授权");
            retried_handshake = true;
        }
        status
            .send("RETRYING".into())
            .map_err(|_| anyhow::anyhow!("主窗口已关闭"))?;
        // Discovery can change the address, never the saved identity.
        if let Ok(devices) = desktop::nearby() {
            if let Some(found) = devices
                .iter()
                .find(|d| d.trusted && d.id.as_deref() == Some(request.id.as_str()))
            {
                request.ip = found.ip.to_string();
            }
        } else {
            std::thread::sleep(Duration::from_millis(300));
        }
        if cancelled.load(Ordering::SeqCst) {
            return Ok("closed".into());
        }
        request.retry_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        ensure!(request.retry_ms > 0, "30 秒内未能恢复连接");
    }
}

fn run_worker(
    id: &str,
    cancelled: &AtomicBool,
    request: &Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String> {
    use std::io::{BufRead, BufReader};
    if cancelled.load(Ordering::SeqCst) {
        return Ok("closed".into());
    }
    let mut worker = Command::new(std::env::current_exe()?)
        .arg("--worker")
        .env(
            "MINI_REMOTE_WINDOW_THEME",
            WINDOW_THEME.load(Ordering::Relaxed).to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = worker.stdin.take().unwrap();
    {
        let mut sessions = SESSION.lock().unwrap();
        let slot = sessions.viewers.get_mut(id).context("会话已结束")?;
        if cancelled.load(Ordering::SeqCst) {
            drop(sessions);
            let _ = worker.kill();
            let _ = worker.wait();
            return Ok("closed".into());
        }
        let color = WINDOW_THEME.load(Ordering::Relaxed);
        writeln!(pipe, "{}\nTHEME {color}", serde_json::to_string(request)?)?;
        slot.pipe = Some(pipe);
    }
    let stdout = worker.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut error = String::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(reply) = line.strip_prefix("CLI ") {
                cli::worker_reply(reply);
            } else if line.starts_with("CONNECTED ") {
                let _ = tx.send(());
                let _ = status.send(line);
            } else if line.starts_with("STATS ") || line == "ACCESS_ONCE" {
                let _ = status.send(line);
            } else {
                error = line;
            }
        }
        error
    });
    {
        let start = Instant::now();
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(Duration::from_millis(100))
        {
            if cancelled.load(Ordering::SeqCst)
                || (request.retry_ms > 0
                    && start.elapsed().as_millis() >= u128::from(request.retry_ms.min(30000)))
            {
                let _ = worker.kill();
                let _ = worker.wait();
                let _ = reader.join();
                anyhow::bail!("连接已停止");
            }
        }
    }
    let status = worker.wait()?;
    if let Some(viewer) = SESSION.lock().unwrap().viewers.get_mut(id) {
        viewer.pipe = None
    }
    let message = reader.join().unwrap_or_default();
    if cancelled.load(Ordering::SeqCst) {
        return Ok("closed".into());
    }
    match status.code() {
        Some(0) => Ok("closed".into()),
        Some(2) if request.mode == "trusted" => Ok("lost".into()),
        Some(3) if request.retry_ms > 0 => Ok("offline".into()),
        Some(4) if request.mode == "trusted" && request.retry_ms > 0 => Ok("interrupted".into()),
        _ => anyhow::bail!(
            "{}",
            if message.is_empty() {
                "连接进程异常结束"
            } else {
                &message
            }
        ),
    }
}
fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    if cmd == "--host" {
        let Some(ip) = std::env::args().nth(2).and_then(|s| s.parse().ok()) else {
            std::process::exit(1)
        };
        if let Err(e) = mini_host::windows_host(ip) {
            log("failure", json!({"error":format!("{e:#}")}));
            std::process::exit(1);
        }
        return;
    }
    if matches!(cmd.as_str(), "--worker" | "--smoke") {
        init_version("client", env!("CARGO_PKG_VERSION"));
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let request = if cmd == "--smoke" {
            let mut code = String::new();
            let _ = std::io::stdin().read_line(&mut code);
            Request {
                ip: line.trim().into(),
                code: code.trim().into(),
                mode: "code".into(),
                ..Default::default()
            }
        } else {
            let Ok(value) = serde_json::from_str(&line) else {
                std::process::exit(1);
            };
            value
        };
        let res = session(&request, cmd == "--smoke");
        if let Err(e) = res {
            log("failure", json!({"error":format!("{e:#}")}));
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
        return;
    }
    init_version("discovery", env!("CARGO_PKG_VERSION"));
    tauri::Builder::default()
        .manage(Arc::new(mini_core::chat::Hub::default()))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.get(1).map(String::as_str) != Some("--tray") {
                tray::show(app);
            }
        }))
        .setup(move |app| tray::setup(app, cmd == "--tray"))
        .invoke_handler(tauri::generate_handler![
            tray::set_theme_icon,
            help::open_help,
            cli::cli_register,
            cli::cli_publish,
            cli::cli_reply,
            cli::cli_show,
            cli::cancel_invite,
            local_desktop,
            audio::audio_settings,
            audio::save_audio,
            share,
            approve_share,
            host_access::access_status,
            host_access::access_change,
            conversation::chat,
            conversation::chat_action,
            conversation::receive_folder,
            invite_again,
            disable_clipboard,
            disconnect_peer,
            disconnect,
            connect,
            list_devices,
            forget,
            update::check_update,
            update::prepare_update,
            update::discard_update,
            update::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("unable to start UI");
}
