use anyhow::{bail, ensure, Context, Result};
use mini_core::rtc::view::View;
use mini_core::{
    access::{self, Keys},
    audio::Player,
    chat, desktop,
    rtc::Peer,
    signaling::{self, Signal},
    storage::binding::Binding,
    Msg, Quality, TextOp,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};

/// Only loss of the data path is retryable. A remote Stop, revocation, or
/// malformed control message must never become a new login.
#[derive(Debug)]
pub struct LinkLost(pub String);
impl std::fmt::Display for LinkLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for LinkLost {}

#[derive(Deserialize)]
pub struct Login {
    ip: Ipv4Addr,
    relay: Option<String>,
    mode: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    host: String,
    #[serde(default)]
    identity: bool,
    #[serde(default)]
    utf8: bool,
    quality: Quality,
    #[serde(default)]
    video: mini_core::VideoOptions,
    #[serde(default)]
    retry: bool,
    #[serde(default)]
    hevc: bool,
    #[cfg(feature = "test-peer")]
    port: Option<u16>,
}

impl Login {
    fn authenticate(
        &self,
        attempt: &crate::android::Attempt,
    ) -> Result<(Signal, Ipv4Addr, Ipv4Addr, Option<String>)> {
        let ip = self.ip;
        ensure!(
            !self.retry || (self.mode == "trusted" && self.secret.is_empty()),
            "此连接需要重新授权"
        );
        if let Some(code) = &self.relay {
            let invitation: mini_core::relay::Invitation = code.parse()?;
            ensure!(
                invitation.ip() == ip
                    && invitation.expected == self.expected
                    && invitation.binding == self.host,
                "中继目标已更改，请重新核对设备"
            );
            let (signal, local, remote) =
                invitation.open(&self.mode, &self.secret, self.retry, |socket| {
                    attempt.track(socket, false)
                })?;
            return Ok((signal, local, remote, None));
        }
        let port = 47321;
        #[cfg(feature = "test-peer")]
        let port = self.port.unwrap_or(port);
        ensure!(
            signaling::is_device_ipv4(ip)
                && (port != 47321 || !desktop::local().addresses.contains(&ip)),
            "请输入其他设备的 IPv4 地址"
        );
        let target = (self.identity || !self.expected.is_empty()).then_some(self.expected.as_str());
        if self.mode == "request" {
            let (s, local, remote) =
                chat::request::connect_watched(ip, &self.expected, |s, waiting| {
                    attempt.track(s, waiting)
                })?;
            return Ok((s, local, remote, None));
        }
        let socket = TcpStream::connect_timeout(
            &(ip, port).into(),
            Duration::from_secs(if self.retry { 2 } else { 5 }),
        )
        .context("无法访问远控端口")?;
        attempt.track(&socket, false)?;
        let IpAddr::V4(local) = socket.local_addr()?.ip() else {
            bail!("需要 IPv4")
        };
        let mut enrolled = None;
        let signal = match self.mode.as_str() {
            "password" => access::password_login_for(socket, &self.secret, target)
                .context("密码验证失败，请检查凭据和设备身份")?,
            "trusted" => {
                let binding =
                    Binding::load(&self.host).context("本机绑定已失效，请重新申请信任")?;
                ensure!(!binding.paused, "可信设备授权已暂停");
                binding.login(socket, self.retry, target).map_err(|e| {
                    if e.is::<access::TrustDenied>() {
                        e
                    } else {
                        e.context("可信设备认证失败，请检查授权")
                    }
                })?
            }
            "enroll" => {
                let name = mini_core::device_name::enrollment(self.utf8, "Android");
                let old = if self.host.is_empty() {
                    None
                } else {
                    Some(Binding::load(&self.host)?.keys)
                };
                let keys = match old {
                    Some(k) => k,
                    None => Keys::new()?,
                };
                let (mut link, id) = if self.host.is_empty() {
                    keys.request_device(socket, &self.secret, &name, target)
                } else {
                    keys.reapply(socket, &self.host, &self.secret, &name, target)
                }
                .context("未能申请信任，请检查密码和电脑端审批")?;
                ensure!(attempt.running(), "申请已取消");
                if let Some(id) = id {
                    let record = Binding {
                        id: id.clone(),
                        keys,
                        paused: false,
                    };
                    record.save()?;
                    link.bind_identity(&record.id, &record.keys.public, true)?;
                    enrolled = Some(id);
                }
                link
            }
            _ => bail!("未知连接方式"),
        };
        Ok((signal, local, ip, enrolled))
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    InputRequest {
        epoch: u32,
        version: u32,
        action: mini_core::control::Action,
    },
    Rendered {
        epoch: u32,
    },
    Release,
    Fallback {
        epoch: u32,
    },
    View {
        id: u32,
        quality: Quality,
        #[serde(default)]
        video: mini_core::VideoOptions,
        epoch: u32,
    },
    Sound {
        volume: u8,
    },
    Mouse {
        lease: Option<u32>,
        epoch: u32,
        x: u16,
        y: u16,
        button: u8,
        down: bool,
    },
    Key {
        lease: Option<u32>,
        epoch: u32,
        scan: u16,
        down: bool,
    },
    Text {
        lease: Option<u32>,
        epoch: u32,
        action: TextOp,
        value: String,
        request: u64,
    },
}

pub struct Session {
    control: mini_core::control::Status,
    peer: Peer,
    view: View,
    preferences: mini_core::VideoOptions,
    displays: Vec<mini_core::Display>,
    seq: u64,
    audio: Player,
    start: Instant,
    ping: Instant,
    pong: Instant,
    video: Instant,
    stalled: bool,
    stats: Instant,
    rtt: u32,
    switch: Instant,
    pub event: Option<Value>,
    bytes: u64,
}
impl Session {
    pub fn connect(request: Login, attempt: &crate::android::Attempt) -> Result<(Self, Value)> {
        ensure!(attempt.running(), "连接已取消");
        let (link, local, ip, enrolled) = request.authenticate(attempt)?;
        let identity = link.identity().map(|(peer, _)| peer);
        let peer = Peer::connect_while(link, false, local, ip, || attempt.running()).context(
            if request.relay.is_some() {
                "中继视频连接失败，请检查中继服务和网络"
            } else {
                "视频连接失败，请检查两端网卡和双向 UDP"
            },
        )?;
        let now = Instant::now();
        let mut audio = Player::default();
        audio.set("follow".into(), 0);
        let mut view = View::default();
        view.quality = request.quality;
        view.allow_hevc = request.hevc;
        view.options = request
            .video
            .for_peer(peer.video_modes, peer.picture_controls);
        let result = json!({"peer":identity,"inputControl":peer.input_control,"videoModes":peer.video_modes,"pictureControls":peer.picture_controls,"text":peer.text,"clipboardKeys":peer.clipboard_keys,"enrolled":enrolled,"once":request.mode=="enroll" && enrolled.is_none()});
        Ok((
            Self {
                control: mini_core::control::Status::initial(peer.input_control, peer.view_only()),
                peer,
                view,
                preferences: request.video,
                displays: Vec::new(),
                seq: 0,
                audio,
                start: now,
                ping: now,
                pong: now,
                video: now,
                stalled: false,
                stats: now,
                rtt: 0,
                switch: now,
                event: None,
                bytes: 0,
            },
            result,
        ))
    }

    pub fn stop(self) {
        let _ = self.peer.send(&Msg::Release);
        let _ = self.peer.send(&Msg::Stop);
    }

    fn enabled(&self, epoch: u32) -> bool {
        self.view.active(epoch) && self.video.elapsed() < Duration::from_secs(1)
    }
    fn accepts_input(&self, epoch: u32, lease: Option<u32>) -> bool {
        self.enabled(epoch) && self.control.owns() && self.control.lease() == lease
    }
    pub fn command(&mut self, c: Command) -> Result<()> {
        let id = self.view.id;
        let msg = match c {
            Command::InputRequest {
                epoch,
                version,
                action,
            } if self.enabled(epoch)
                && self.control.version == version
                && self.control.allows(action) =>
            {
                Some(Msg::InputRequest {
                    epoch,
                    version,
                    action,
                })
            }
            Command::Rendered { epoch } => self.view.rendered(epoch),
            Command::Release => Some(Msg::Release),
            Command::Fallback { epoch } => {
                let msg = self.view.fallback(epoch);
                if msg.is_some() {
                    self.peer.send(&Msg::Release)?;
                    self.video = Instant::now();
                }
                msg
            }
            Command::View {
                id,
                quality,
                video,
                epoch,
            } if self.view.active(epoch) => {
                ensure!(
                    self.switch.elapsed() >= Duration::from_millis(150),
                    "切换过快，请稍候"
                );
                self.peer.send(&Msg::Release)?;
                self.switch = Instant::now();
                self.video = self.switch;
                self.preferences = video;
                self.view.options =
                    video.for_peer(self.peer.video_modes, self.peer.picture_controls);
                let quality = video.selected(quality, &self.displays, id, self.peer.video_modes);
                Some(self.view.request(id, quality)?)
            }
            Command::Sound { volume } => {
                self.audio.set("follow".into(), volume);
                None
            }
            Command::Mouse {
                lease,
                epoch,
                x,
                y,
                button,
                down,
            } if button <= 7 && self.accepts_input(epoch, lease) => {
                self.seq += 1;
                Some(Msg::Mouse {
                    lease,
                    epoch,
                    id,
                    x,
                    y,
                    seq: self.seq,
                    button,
                    down,
                })
            }
            Command::Key {
                epoch,
                lease,
                scan,
                down,
            } if self.accepts_input(epoch, lease) => Some(Msg::Key {
                lease,
                epoch,
                id,
                scan,
                down,
            }),
            Command::Text {
                lease,
                epoch,
                action,
                value,
                request,
            } if self.accepts_input(epoch, lease) => {
                ensure!(self.peer.text, "对方不支持文本操作");
                ensure!(
                    !action.shortcut() || self.peer.clipboard_keys,
                    "对方不支持跨设备复制粘贴"
                );
                ensure!(
                    action.valid_request(&value),
                    "内容为空、包含控制字符或超过 1536 字节"
                );
                Some(Msg::Text {
                    lease,
                    epoch,
                    id,
                    request,
                    op: action,
                    files: None,
                    value,
                })
            }
            _ => return Ok(()),
        };
        if let Some(msg) = msg {
            self.peer.send(&msg)?
        }
        Ok(())
    }

    fn receive(&mut self, m: Msg) -> Result<()> {
        match &m {
            Msg::Displays { list, .. } => {
                if let Some(ack) = self.view.layout(list)? {
                    self.peer.send(&ack)?;
                }
                self.peer.send(&Msg::Capabilities {
                    hevc: self.view.allow_hevc,
                })?;
                self.displays.clone_from(list);
                let q = self.preferences.selected(
                    self.view.quality,
                    list,
                    self.view.id,
                    self.peer.video_modes,
                );
                self.peer.send(&self.view.request(self.view.id, q)?)?;
                self.switch = Instant::now();
                self.video = self.switch;
            }
            Msg::Ready { .. } => {
                if !self.view.ready(&m)? {
                    return Ok(());
                }
                self.video = Instant::now();
            }
            Msg::Selected { epoch, id } if self.view.select(*epoch, *id) => {}
            Msg::InputState { status } if self.peer.input_control && status.version != 0 => {
                self.control = *status;
            }
            Msg::DesktopPending { epoch } if self.peer.handoff => {
                self.view.handoff(*epoch)?;
                self.video = Instant::now();
                self.audio = Player::default();
                self.audio.set("follow".into(), 0);
            }
            Msg::Pong { ms } => {
                self.rtt = (self.start.elapsed().as_millis() as u64)
                    .saturating_sub(*ms)
                    .min(60_000) as u32;
                self.pong = Instant::now();
                return Ok(());
            }
            Msg::AudioState { .. } => self.audio.update(&m),
            Msg::Cursor { epoch, id, .. } if self.enabled(*epoch) && *id == self.view.id => {}
            Msg::TextResult { .. } if self.peer.text => {}
            Msg::ClipboardState { .. } if self.peer.clipboard_keys => {}
            Msg::Restarting => bail!("电脑正在重启服务，请稍后重新连接"),
            Msg::Stop => bail!("对方已结束远控"),
            _ => return Ok(()),
        }
        self.event = Some(serde_json::to_value(&m)?);
        Ok(())
    }
    // A positive value describes one access unit in the caller's direct buffer.
    // -1 means a control event must be consumed before another frame.
    pub fn poll(&mut self, buf: &mut [u8]) -> Result<i32> {
        self.peer.pump()?;
        if !self.stalled
            && self.view.active(self.view.epoch)
            && self.video.elapsed() >= Duration::from_secs(1)
        {
            self.peer.send(&Msg::Release)?;
            self.stalled = true;
            self.event = Some(json!({"t":"input_stalled"}));
            return Ok(-1);
        }
        if self.pong.elapsed() > Duration::from_secs(6) {
            return Err(LinkLost("心跳超时，请检查网络".into()).into());
        }
        if self.video.elapsed() > Duration::from_secs(if self.view.switching() { 45 } else { 8 }) {
            if self.view.switching() {
                bail!("等待桌面切换超时")
            }
            return Err(LinkLost("等待远端画面超时".into()).into());
        }
        if self.ping.elapsed() >= Duration::from_millis(350) {
            self.peer.send(&Msg::Ping {
                ms: self.start.elapsed().as_millis() as u64,
            })?;
            self.ping = Instant::now();
        }
        self.audio.pump(&self.peer);
        if self.stats.elapsed() >= Duration::from_secs(1) {
            let kbps = self.bytes * 8 / self.stats.elapsed().as_millis().max(1) as u64;
            self.stats = Instant::now();
            self.bytes = 0;
            let (drops, _) = self.peer.video_drops();
            let network = self.peer.network(self.view.hevc);
            self.peer.send(&Msg::Feedback {
                rtt_ms: self.rtt,
                drops,
                network,
            })?;
            self.event = Some(json!({"t":"stats","kbps":kbps,"drops":drops,"rtt":self.rtt,
                "loss":network.map(|n|n.loss_per_mille)}));
            return Ok(-1);
        }
        for _ in 0..32 {
            let Some(m) = self.peer.receive()? else { break };
            self.receive(m)?;
            if self.event.is_some() {
                return Ok(-1);
            }
        }
        if let Some((size, ts)) = self.peer.frame(buf, self.view.hevc)? {
            if self.view.frame(ts, &buf[..size]) {
                self.stalled = false;
                self.video = Instant::now();
                self.bytes += size as u64;
                return Ok(size as i32);
            }
        }
        Ok(0)
    }
}
