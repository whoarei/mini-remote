#![windows_subsystem = "windows"]
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    pairing::*,
    rtc::Peer,
    telemetry::{init_version, log},
    Msg, Quality, MAX_VIDEO,
};
use serde_json::json;
use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

extern "C" {
    fn viewer_init(count: i32, dual: i32, hidden: i32) -> i32;
    fn viewer_size(w: i32, h: i32, fps: i32, view: i32, quality: i32) -> i32;
    fn viewer_poll(e: *mut i32) -> i32;
    fn viewer_frame(b: *const u8, n: i32) -> i32;
    fn viewer_status(id: i32, fps: i32, rtt: i32, active: i32, kbps: u32);
    fn viewer_cursor(x: i32, y: i32);
    fn viewer_stop();
}
struct Viewer;
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe { viewer_stop() }
    }
}
fn native(rc: i32) -> Result<i32> {
    ensure!(rc >= 0, "Media Foundation / D3D11: 0x{:08X}", rc as u32);
    Ok(rc)
}
fn session(ip: &str, code: &str, smoke: bool) -> Result<()> {
    ensure!(valid(code), "配对码格式错误");
    let remote = if ip.is_empty() {
        discover(code, 47321)?
    } else {
        ip.parse::<Ipv4Addr>().context("请输入 IPv4 地址")?
    };
    ensure!(local_peer(remote), "设备必须在同一局域网");
    let sock =
        TcpStream::connect_timeout(&SocketAddr::from((remote, 47321)), Duration::from_secs(5))
            .context("无法连接设备，请确认已开启远控")?;
    let IpAddr::V4(local) = sock.local_addr()?.ip() else {
        bail!("IPv4 required")
    };
    let link = Signal::pair(sock, code, false).context("配对失败，请检查配对码和有效期")?;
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
    native(unsafe { viewer_init(list.len() as i32, dual as i32, hidden as i32) })?;
    let _v = Viewer;
    let mut current = primary;
    let mut selected = primary;
    let mut quality = Quality::default();
    peer.send(&Msg::View {
        id: primary,
        quality,
    })?;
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
        peer.pump()?;
        let gap = last_loop.elapsed();
        last_loop = Instant::now();
        if gap > Duration::from_millis(450) {
            log("consumer_lag", json!({"ms":gap.as_millis()}));
        }
        ensure!(pong.elapsed() < Duration::from_secs(6), "设备心跳超时");
        ensure!(last.elapsed() < Duration::from_secs(5), "设备画面超时");
        if ping.elapsed() > Duration::from_millis(750) {
            peer.send(&Msg::Ping {
                ms: t.elapsed().as_millis() as u64,
            })?;
            ping = Instant::now();
        }
        while let Some(msg) = peer.receive()? {
            match msg {
                Msg::Ready {
                    epoch: e,
                    id,
                    first: f,
                    w,
                    h,
                    quality: actual,
                } => {
                    ensure!(
                        w > 0
                            && w <= (if id == 0 { 3840 } else { 1920 })
                            && h > 0
                            && h <= 1080
                            && id == current
                            && actual == quality,
                        "unexpected format"
                    );
                    if check_quality && id == 0 {
                        ensure!(
                            w == list[0].w * 2 && h == list[0].h,
                            "dual view unexpectedly downscaled"
                        );
                    }
                    epoch = e;
                    first = f;
                    enabled = false;
                    pending = false;
                    need_ack = true;
                    visible = 0;
                    native(unsafe {
                        viewer_size(
                            w as i32,
                            h as i32,
                            quality.fps() as i32,
                            id as i32,
                            quality as i32,
                        )
                    })?;
                    video_bytes = 0;
                    received = 0;
                    presented = 0;
                    dropped = 0;
                    fps = 0;
                    kbps = 0;
                    stat = Instant::now();
                    log(
                        "format",
                        json!({"epoch":epoch,"id":id,"width":w,"height":h,"quality":quality,"target_fps":quality.fps(),"target_mbps":quality.mbps()}),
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
            let frame = peer.frame(&mut buffer)?;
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
            if need_ack
                && !buffer[..n]
                    .windows(4)
                    .any(|x| x[..3] == [0, 0, 1] && x[3] & 31 == 5)
                && visible == 0
            {
                dropped += 1;
                continue;
            }
            visible += 1;
            let rc = native(unsafe { viewer_frame(buffer.as_ptr(), n as i32) })?;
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
            log(
                "render_stats",
                json!({"epoch":epoch,"fps":fps,"kbps":kbps,"quality":quality,"rtt_ms":rtt,"received":received,"discarded":dropped,"dxgi":mode==2,"cursor_seen":last_cursor.is_some()}),
            );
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
            } else if phase == 1 && dual {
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
            if smoke {
                continue;
            }
            let [kind, a, b, c, d] = event;
            match kind {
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
async fn list_devices() -> Result<Vec<Device>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let start = Instant::now();
        let result = scan(47321, Duration::from_millis(1800));
        log(
            "discovery",
            json!({"elapsed_ms":start.elapsed().as_millis(),
            "count":result.as_ref().ok().map(Vec::len),"ok":result.is_ok()}),
        );
        result.map_err(|_| "局域网发现失败，可手动输入 IP".to_owned())
    })
    .await
    .map_err(|_| "发现服务异常，请重试".to_owned())?
}
#[tauri::command]
async fn connect(ip: String, code: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        if !valid(&code) {
            return Err("配对码格式错误".into());
        }
        let mut worker = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg("--worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        writeln!(worker.stdin.take().unwrap(), "{ip}\n{code}").map_err(|e| e.to_string())?;
        let out = worker.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    if matches!(cmd.as_str(), "--worker" | "--smoke") {
        init_version("client", env!("CARGO_PKG_VERSION"));
        let mut ip = String::new();
        let mut code = String::new();
        let _ = std::io::stdin().read_line(&mut ip);
        let _ = std::io::stdin().read_line(&mut code);
        let res = session(ip.trim(), code.trim(), cmd == "--smoke");
        if let Err(e) = res {
            log("failure", json!({"error":format!("{e:#}")}));
            println!("{e}");
            std::process::exit(1);
        }
        log("closed", json!({}));
        return;
    }
    init_version("discovery", env!("CARGO_PKG_VERSION"));
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![connect, list_devices])
        .run(tauri::generate_context!())
        .expect("unable to start UI");
}
