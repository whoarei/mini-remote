//! GTK viewer bridge. stdin is JSON lines, stdout is (kind, LE u32 size, payload).
//! No desktop capture privileges, credentials, or media files are needed.
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    access::{password_login_for, valid_password},
    files::Scope,
    rtc::Peer,
    signaling::*,
    Msg, MAX_VIDEO,
};
use std::{
    io::{self, BufRead, Write},
    net::{IpAddr, Ipv4Addr, TcpStream},
    sync::mpsc::{sync_channel, TryRecvError},
    thread,
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
struct Request {
    relay: Option<String>,
    #[serde(default)]
    id: String,
    ip: String,
    secret: String,
    mode: String,
    #[serde(default)]
    hevc: bool,
    #[serde(default)]
    utf8_name: bool,
    #[serde(default)]
    identity: bool,
    #[serde(default)]
    expected: String,
    source: Option<mini_core::watch::Source>,
}
impl Request {
    fn target(&self) -> Option<&str> {
        (self.identity || !self.expected.is_empty()).then_some(&self.expected)
    }
}

use mini_core::storage::bindings_dir as bindings;
pub fn known() -> Result<Vec<String>> {
    let dir = bindings()?;
    if !dir.exists() {
        return Ok(Vec::new());
    }
    Ok(std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|s| mini_core::access::valid_key(s))
        .collect())
}
pub use mini_core::storage::binding::forget;
use mini_core::storage::binding::Binding;

fn binding(socket: TcpStream, r: &Request) -> Result<Signal> {
    use mini_core::access::{Keys, TrustDenied};
    if r.mode == "trusted" {
        return Binding::load(&r.id)?
            .login(socket, false, r.target())
            .map_err(|error| {
                if error.is::<TrustDenied>() {
                    error
                } else {
                    error.context("可信设备验证失败，请核对授权，或用长期密码重新申请信任")
                }
            });
    }
    let reapply = !r.id.is_empty();
    let keys = if reapply {
        Binding::load(&r.id)?.keys
    } else {
        Keys::new()?
    };
    let name = mini_core::device_name::enrollment(r.utf8_name, "Linux");
    let (mut link, id) = if reapply {
        keys.reapply(socket, &r.id, &r.secret, &name, r.target())
    } else {
        keys.request_device(socket, &r.secret, &name, r.target())
    }
    .context("申请绑定失败")?;
    if let Some(id) = id {
        let record = Binding {
            id,
            keys,
            paused: false,
        };
        record.save().context("无法保存本机绑定")?;
        link.bind_identity(&record.id, &record.keys.public, true)?;
    } else {
        packet(b'J', br#"{"t":"access_once"}"#)?;
    }
    Ok(link)
}

fn packet(kind: u8, bytes: &[u8]) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(&[kind])?;
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()?;
    Ok(())
}
pub fn run() -> Result<()> {
    if let Err(e) = connect() {
        let _ = packet(b'E', e.to_string().as_bytes());
        return Err(e);
    }
    Ok(())
}
fn connect() -> Result<()> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let r: Request = serde_json::from_str(&line).context("连接参数无效")?;
    let password = r.mode == "password";
    if r.mode == "request" {
        ensure!(!r.ip.is_empty() && r.secret.is_empty());
    } else if r.mode == "watch" || r.mode == "trusted" {
        ensure!(!r.ip.is_empty());
    } else if password || r.mode == "enroll_password" {
        ensure!(
            valid_password(&r.secret),
            "长期密码长度应为 6 至 128 个字符"
        );
    } else {
        bail!("未知连接方式");
    }
    let (link, local, remote) = if let Some(code) = &r.relay {
        let invite: mini_core::relay::Invitation = code.parse()?;
        invite.open(&r.mode, &r.secret, false, |_| Ok(()))?
    } else {
        connect_direct(&r, password)?
    };
    let _direction = mini_core::control::direction::viewer(&link, remote)?;
    let identity = link.identity();
    let peer =
        Peer::connect(link, false, local, remote).context("未建立连接，请检查本机授权及网络")?;
    peer.send(&Msg::Capabilities { hevc: r.hevc })?;
    let _history = mini_core::storage::history::ConnectionLog::start(remote, true, identity);
    packet(b'I', remote.to_string().as_bytes())?;
    view(peer, r.hevc)
}

fn connect_direct(r: &Request, password: bool) -> Result<(Signal, Ipv4Addr, Ipv4Addr)> {
    let remote = r.ip.parse::<Ipv4Addr>().context("请填写设备 IPv4 地址")?;
    ensure!(is_device_ipv4(remote), "请填写对方设备的 IPv4 单播地址");
    if matches!(r.mode.as_str(), "request" | "watch") {
        ensure!(direct::allowed(remote), "请先完成跨网段添加");
    }
    ensure!(
        !mini_core::desktop::local().addresses.contains(&remote),
        "不能连接本机"
    );
    if r.mode == "request" {
        mini_core::chat::request::connect(remote, &r.expected)
    } else if r.mode == "watch" {
        mini_core::watch::connect(remote, &r.secret, r.source.as_ref())
    } else {
        let socket = TcpStream::connect_timeout(&(remote, 47321).into(), Duration::from_secs(5))
            .context("无法连接，请检查设备和端口")?;
        let IpAddr::V4(local) = socket.local_addr()?.ip() else {
            bail!("需要 IPv4 地址")
        };
        let link = if !password {
            binding(socket, r)?
        } else {
            password_login_for(socket, &r.secret, r.target()).context("密码验证失败")?
        };
        Ok((link, local, remote))
    }
}
// UI-only commands must never be accepted from the network or serialized
// onto the control channel. Only the local GTK process supplies source paths.
#[derive(serde::Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
enum FileInput {
    #[serde(rename = "file_send")]
    Send {
        scope: Scope,
        drop: bool,
        position: Option<(u32, u16, u16)>,
        paths: Vec<std::path::PathBuf>,
    },
    #[serde(rename = "file_drag")]
    Drag { scope: Scope },
    #[serde(rename = "file_cancel")]
    Cancel,
    #[serde(rename = "file_save")]
    Save { scope: Scope },
    #[serde(rename = "file_release")]
    Release { scope: Scope },
}
enum ViewerInput {
    Remote(Msg),
    Local(FileInput),
}

fn show_file(panel: Option<crate::file_viewer::Panel>) -> Result<()> {
    if let Some(panel) = panel {
        packet(
            b'J',
            &serde_json::to_vec(&serde_json::json!({"t":"file_panel", "panel":panel}))?,
        )?;
    }
    Ok(())
}

fn view(peer: Peer, allow_hevc: bool) -> Result<()> {
    let mut file_ready = peer.files();
    packet(
        b'J',
        &serde_json::to_vec(
            &serde_json::json!({"t":"text_capability","supported":peer.text,"video_modes":peer.video_modes,"picture_controls":peer.picture_controls,"input_control":peer.input_control,"files":file_ready,"file_drops":file_ready,"driver_page":mini_core::VIRTUAL_DRIVER_PAGE}),
        )?,
    )?;
    let (tx, rx) = sync_channel(64);
    let input = mini_core::rtc::wake::FrameReady::create();
    let notify = input.clone();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let msg = match serde_json::from_str::<Msg>(&line) {
                Ok(msg) => ViewerInput::Remote(msg),
                Err(_) => match serde_json::from_str::<FileInput>(&line) {
                    Ok(local) => ViewerInput::Local(local),
                    Err(_) => break,
                },
            };
            if tx.send(msg).is_err() {
                break;
            }
            notify.signal();
        }
    });
    let start = Instant::now();
    let mut last = start;
    let mut ping = start;
    let mut pong = start;
    let mut buffer = vec![0; MAX_VIDEO];
    let mut first = None;
    let mut waiting = true;
    let mut switching = None;
    let mut cursor_epoch = 0;
    let mut shapes = mini_core::cursor::Receiver::default();
    let mut hevc = false;
    let mut options = mini_core::VideoOptions::default();
    let mut displays = Vec::new();
    let mut audio = mini_core::audio::Player::default();
    let mut files = crate::file_viewer::Viewer::default();
    let mut selection = (0, 0);
    let mut owner = None;
    let mut shared = false;
    let mut copy = None::<(Scope, Instant)>;
    loop {
        peer.pump().context("远端连接已关闭")?;
        if file_ready && !peer.files() {
            file_ready = false;
            packet(b'J', br#"{"t":"file_unavailable"}"#)?;
        }
        audio.pump(&peer);
        ensure!(
            pong.elapsed() < Duration::from_secs(6)
                && last.elapsed() < Duration::from_secs(if switching.is_some() { 45 } else { 8 }),
            "未收到心跳或画面"
        );
        if ping.elapsed() > Duration::from_millis(700) {
            peer.send(&Msg::Ping {
                ms: start.elapsed().as_millis() as u64,
            })?;
            ping = Instant::now();
        }
        for _ in 0..32 {
            let mut m = match rx.try_recv() {
                Ok(ViewerInput::Remote(m)) => m,
                Ok(ViewerInput::Local(FileInput::Cancel)) => {
                    copy = None;
                    show_file(files.stop(&peer, false)?)?;
                    continue;
                }
                Ok(ViewerInput::Local(FileInput::Save { scope })) => {
                    if shared && peer.files() && scope.matches(selection.0, selection.1, owner) {
                        show_file(files.save_offer(scope))?;
                    }
                    continue;
                }
                Ok(ViewerInput::Local(FileInput::Release { scope })) => {
                    if files.scope() == Some(scope) {
                        files.discard_offer(&peer)?;
                    }
                    continue;
                }
                Ok(ViewerInput::Local(FileInput::Drag { scope })) => {
                    files.discard_offer(&peer)?;
                    if shared
                        && peer.files()
                        && files.scope().is_none()
                        && scope.matches(selection.0, selection.1, owner)
                    {
                        show_file(Some(files.drag_out(&peer, scope, (0, 0))?))?;
                    } else {
                        peer.send(&Msg::Release)?;
                    }
                    continue;
                }
                Ok(ViewerInput::Local(FileInput::Send {
                    scope,
                    drop,
                    position,
                    paths,
                })) => {
                    use mini_core::files::Mode;
                    files.discard_offer(&peer)?;
                    if shared
                        && peer.files()
                        && files.scope().is_none()
                        && scope.matches(selection.0, selection.1, owner)
                    {
                        let mode = match (drop, position) {
                            (true, Some((screen, x, y))) => Mode::DropAt { screen, x, y },
                            (true, ..) => Mode::Drop,
                            _ => Mode::Paste,
                        };
                        show_file(Some(files.upload(&peer, scope, mode, paths)))?;
                    }
                    continue;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Msg::Stop,
            };
            match m {
                Msg::AudioSelect { mode, volume } => {
                    audio.set(mode, volume);
                    continue;
                }
                Msg::Stop => {
                    let _ = peer.send(&Msg::Release);
                    let _ = peer.send(&Msg::Stop);
                    // Let SCTP flush Stop before closing the PeerConnection.
                    thread::sleep(Duration::from_millis(100));
                    return Ok(());
                }
                Msg::View {
                    id,
                    ref mut quality,
                    ref mut video,
                } => {
                    let prefs = video.unwrap_or_default();
                    *quality = prefs.selected(*quality, &displays, id, peer.video_modes);
                    *video = prefs.for_peer(peer.video_modes, peer.picture_controls);
                    options = video.unwrap_or_default();
                    first = None;
                    waiting = true;
                }
                Msg::Text {
                    op,
                    request,
                    epoch,
                    id,
                    lease,
                    files: ref mut requested_files,
                    ..
                } if peer.text && (!op.shortcut() || peer.clipboard_keys) => {
                    let allow_files = *requested_files != Some(false);
                    if !peer.file_policy {
                        *requested_files = None;
                    }
                    if op == mini_core::TextOp::Copy
                        && allow_files
                        && peer.files()
                        && shared
                        && lease == owner
                    {
                        files.discard_offer(&peer)?;
                        copy = Some((
                            Scope {
                                epoch,
                                id,
                                token: request,
                                lease: lease.unwrap_or_default(),
                            },
                            Instant::now(),
                        ));
                    }
                }
                Msg::InputRequest { .. } if peer.input_control => (),
                Msg::VirtualSet { slot, .. }
                    if peer.virtual_display && slot.is_some() == peer.virtual_lifecycle => {}
                Msg::VirtualDecide { .. } if peer.virtual_display => (),
                Msg::VirtualManage { .. } if peer.virtual_lifecycle => (),
                Msg::Fallback { .. }
                | Msg::Mouse { .. }
                | Msg::Key { .. }
                | Msg::Release
                | Msg::Ack { .. }
                | Msg::Select { .. } => (),
                _ => continue,
            }
            peer.send(&m)?;
        }
        for _ in 0..32 {
            let Some(m) = peer.receive()? else { break };
            if let Msg::Files { packet } = m {
                if peer.files() {
                    let allow = shared
                        && packet.scope.matches(selection.0, selection.1, owner)
                        && copy.is_some_and(|(scope, start)| {
                            scope == packet.scope && start.elapsed() < Duration::from_secs(4)
                        });
                    if allow {
                        copy = None;
                    }
                    show_file(files.receive(&peer, packet, allow.then_some(0))?)?;
                }
                continue;
            }
            match &m {
                Msg::AudioState { .. } => {
                    audio.update(&m);
                    if audio.supported {
                        let state = serde_json::json!({
                            "t": "audio_state", "devices": audio.devices, "current": audio.current,
                        });
                        packet(b'J', &serde_json::to_vec(&state)?)?;
                    }
                    continue;
                }
                Msg::Restarting => {
                    packet(b'U', b"restart")?;
                    return Ok(());
                }
                Msg::Stop => return Ok(()),
                Msg::Pong { ms } => {
                    let rtt_ms = (start.elapsed().as_millis() as u64)
                        .saturating_sub(*ms)
                        .min(10000) as u32;
                    peer.send(&Msg::Feedback {
                        rtt_ms,
                        drops: peer.video_drops().0,
                        network: peer.network(hevc),
                    })?;
                    packet(b'R', &rtt_ms.to_le_bytes())?;
                    pong = Instant::now();
                    continue;
                }
                Msg::DesktopPending { epoch } if peer.handoff => {
                    shared = false;
                    copy = None;
                    cursor_epoch = 0;
                    shapes = Default::default();
                    ensure!(switching.is_none());
                    switching = Some(*epoch);
                    first = None;
                    waiting = true;
                    last = Instant::now();
                }
                Msg::VirtualFocus { epoch, display }
                    if peer.virtual_lifecycle
                        && switching == Some(*epoch)
                        && (1..=16).contains(display) => {}
                Msg::Displays { list, dual } => {
                    ensure!(
                        !list.is_empty()
                            && list.len() <= 16
                            && (!dual || list.len() == 2)
                            && list.iter().enumerate().all(|(i, d)| d.id as usize == i + 1),
                        "显示器列表无效"
                    );
                    displays.clone_from(list);
                    if let Some(epoch) = switching.take() {
                        peer.send(&Msg::DesktopAck { epoch })?;
                        peer.send(&Msg::Capabilities { hevc: allow_hevc })?;
                        last = Instant::now();
                    }
                }
                Msg::Ready {
                    w,
                    h,
                    first: ts,
                    hevc: codec,
                    id,
                    quality,
                    video,
                    ..
                } => {
                    selection = (0, 0);
                    ensure!(
                        (peer.video_modes || video.is_none())
                            && options.accepts(*id, *w, *h, *quality, *video),
                        "视频尺寸无效"
                    );
                    hevc = *codec;
                    first = Some(*ts);
                    waiting = true;
                }
                Msg::Selected { epoch, id } => {
                    selection = (*epoch, *id);
                    if *epoch > cursor_epoch {
                        cursor_epoch = *epoch;
                        shapes = Default::default();
                    }
                }
                Msg::CursorShape { .. } | Msg::CursorPixels { .. }
                    if peer.cursor_shape && cursor_epoch != 0 =>
                {
                    if let Some((id, shape, image)) = shapes.receive(&m, cursor_epoch) {
                        let bitmap = image.map(|b| {
                            serde_json::json!({
                                "w":b.w,"h":b.h,"x":b.x,"y":b.y,"rgba":b.base64()
                            })
                        });
                        let state = serde_json::json!({"t":"cursor_shape","epoch":cursor_epoch,
                            "id":id,"shape":shape,"bitmap":bitmap});
                        packet(b'J', &serde_json::to_vec(&state)?)?;
                    }
                    continue;
                }
                Msg::InputState { status } if peer.input_control && status.version != 0 => {
                    owner = status.owns().then_some(status.version);
                }
                Msg::VirtualDriverResult { .. } if peer.virtual_lifecycle => (),
                Msg::VirtualState { lifecycle, .. }
                    if peer.virtual_display
                        && lifecycle.is_none_or(|s| peer.virtual_lifecycle && s.valid()) => {}
                Msg::ClipboardState { enabled, files } if peer.clipboard_keys => {
                    shared = *enabled && *files != Some(false);
                    if !shared {
                        copy = None;
                    }
                }
                Msg::TextResult { request, .. } => {
                    if copy.is_some_and(|(scope, _)| scope.token == *request) {
                        copy = None;
                    }
                }
                Msg::Cursor { .. } => (),
                _ => continue,
            }
            packet(b'J', &serde_json::to_vec(&m)?)?;
        }
        if let Some(scope) = files.scope() {
            if !shared
                || !scope.matches(selection.0, selection.1, owner)
                || waiting
                || switching.is_some()
                || last.elapsed() >= Duration::from_secs(1)
            {
                show_file(files.stop(&peer, false)?)?;
            } else {
                show_file(files.poll(&peer)?)?;
            }
        }
        for _ in 0..4 {
            let Some((n, ts)) = peer.frame(&mut buffer, hevc)? else {
                break;
            };
            if first.is_none_or(|f| ts.wrapping_sub(f) > 0x7fff_ffff) {
                continue;
            }
            if waiting && !mini_core::keyframe(&buffer[..n], hevc) {
                continue;
            }
            waiting = false;
            packet(b'V', &buffer[..n])?;
            last = Instant::now();
        }
        peer.wait(3, Some(&input));
    }
}
