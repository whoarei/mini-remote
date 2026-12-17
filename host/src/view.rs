//! GTK viewer bridge. stdin is JSON lines, stdout is (kind, LE u32 size, payload).
//! No desktop capture privileges, credentials, or media files are needed.
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    access::{password_login, valid_password},
    pairing::*,
    rtc::Peer,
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
    #[serde(default)]
    id: String,
    ip: String,
    code: String,
    mode: String,
    #[serde(default)]
    hevc: bool,
}

fn bindings() -> Result<std::path::PathBuf> {
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
        })
        .context("配置目录不可用")?;
    ensure!(root.is_absolute());
    Ok(root.join("mini-remote/trusted"))
}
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
pub fn forget(id: &str) -> Result<()> {
    ensure!(mini_core::access::valid_key(id));
    std::fs::remove_file(bindings()?.join(id))?;
    Ok(())
}
fn binding(socket: TcpStream, r: &Request) -> Result<Signal> {
    use mini_core::access::{valid_key, Credential, Keys};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = bindings()?;
    if r.mode == "trusted" {
        ensure!(valid_key(&r.id));
        let keys: Keys = serde_json::from_slice(&std::fs::read(dir.join(&r.id))?)?;
        return keys.login(socket, &r.id, false).context("可信设备验证失败");
    }
    let keys = Keys::new()?;
    let name: String = mini_core::desktop::local()
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .take(64)
        .collect();
    let credential = if r.mode == "enroll_password" {
        Credential::Password(&r.code)
    } else {
        Credential::Code(&r.code)
    };
    let (link, id) = keys
        .request_trust(
            socket,
            credential,
            if name.is_empty() { "Deepin" } else { &name },
        )
        .context("申请绑定失败")?;
    if let Some(id) = id {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)?;
        let tmp = dir.join(format!(".{}.tmp", keys.public));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| -> Result<()> {
            f.write_all(&serde_json::to_vec(&keys)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, dir.join(id))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.context("无法保存本机绑定")?;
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
    if r.mode == "watch" || r.mode == "trusted" {
        ensure!(!r.ip.is_empty());
    } else if password || r.mode == "enroll_password" {
        ensure!(valid_password(&r.code), "长期密码长度应为 6 至 128 个字符");
    } else {
        ensure!(
            matches!(r.mode.as_str(), "code" | "enroll_code") && valid(&r.code),
            "请输入 8 位配对码"
        );
    }
    let remote = if r.ip.is_empty() && !password {
        discover(&r.code, 47321)?
    } else {
        r.ip.parse::<Ipv4Addr>().context("请填写设备 IPv4 地址")?
    };
    ensure!(local_peer(remote), "请选择同网段设备");
    ensure!(
        !mini_core::desktop::local().addresses.contains(&remote),
        "不能连接本机"
    );
    let (link, local, remote) = if r.mode == "watch" {
        mini_core::watch::connect(remote, &r.code)?
    } else {
        let socket = TcpStream::connect_timeout(&(remote, 47321).into(), Duration::from_secs(5))
            .context("无法连接，请检查设备和端口")?;
        let IpAddr::V4(local) = socket.local_addr()?.ip() else {
            bail!("需要 IPv4 地址")
        };
        let link = if r.mode == "trusted" || r.mode.starts_with("enroll_") {
            binding(socket, &r)?
        } else if password {
            password_login(socket, &r.code).context("密码验证失败")?
        } else {
            Signal::pair(socket, &r.code, false).context("配对失败，请核对配对码")?
        };
        (link, local, remote)
    };
    let peer =
        Peer::connect(link, false, local, remote).context("未建立连接，请检查本机授权及网络")?;
    peer.send(&Msg::Capabilities { hevc: r.hevc })?;
    packet(b'I', remote.to_string().as_bytes())?;
    packet(
        b'J',
        &serde_json::to_vec(&serde_json::json!({"t":"text_capability","supported":peer.text}))?,
    )?;
    let (tx, rx) = sync_channel(64);
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(msg) = serde_json::from_str::<Msg>(&line) else {
                break;
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut last = start;
    let mut ping = start;
    let mut pong = start;
    let mut buffer = vec![0; MAX_VIDEO];
    let mut first = None;
    let mut waiting = true;
    let mut hevc = false;
    let mut audio = mini_core::audio::Player::default();
    loop {
        peer.pump().context("远端连接已关闭")?;
        audio.pump(&peer);
        ensure!(
            pong.elapsed() < Duration::from_secs(6) && last.elapsed() < Duration::from_secs(8),
            "未收到心跳或画面"
        );
        if ping.elapsed() > Duration::from_millis(700) {
            peer.send(&Msg::Ping {
                ms: start.elapsed().as_millis() as u64,
            })?;
            ping = Instant::now();
        }
        for _ in 0..32 {
            let m = match rx.try_recv() {
                Ok(m) => m,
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
                Msg::View { .. } => {
                    first = None;
                    waiting = true;
                }
                Msg::Text { .. } if peer.text => (),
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
                Msg::Stop => return Ok(()),
                Msg::Pong { ms } => {
                    let rtt_ms = (start.elapsed().as_millis() as u64)
                        .saturating_sub(*ms)
                        .min(10000) as u32;
                    peer.send(&Msg::Feedback {
                        rtt_ms,
                        drops: peer.video_drops(),
                    })?;
                    packet(b'R', &rtt_ms.to_le_bytes())?;
                    pong = Instant::now();
                    continue;
                }
                Msg::Displays { list, .. } => ensure!(
                    !list.is_empty()
                        && list.len() <= 16
                        && list.iter().enumerate().all(|(i, d)| d.id as usize == i + 1),
                    "显示器列表无效"
                ),
                Msg::Ready {
                    w,
                    h,
                    first: ts,
                    hevc: codec,
                    id,
                    ..
                } => {
                    ensure!(
                        (2..=if *id == 0 { 3840 } else { 1920 }).contains(w)
                            && (2..=1080).contains(h),
                        "视频尺寸无效"
                    );
                    hevc = *codec;
                    first = Some(*ts);
                    waiting = true;
                }
                Msg::Selected { .. } | Msg::Cursor { .. } | Msg::TextResult { .. } => (),
                _ => continue,
            }
            packet(b'J', &serde_json::to_vec(&m)?)?;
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
        thread::sleep(Duration::from_millis(3));
    }
}
