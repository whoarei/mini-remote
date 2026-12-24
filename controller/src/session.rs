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

#[derive(Deserialize)]
pub struct Login {
    ip: Ipv4Addr,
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
    #[cfg(feature = "test-peer")]
    port: Option<u16>,
}

impl Login {
    fn authenticate(&self) -> Result<(Signal, Ipv4Addr, Ipv4Addr, Option<String>)> {
        let ip = self.ip;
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
            let (s, local, remote) = chat::request::connect(ip, &self.expected)?;
            return Ok((s, local, remote, None));
        }
        let socket = TcpStream::connect_timeout(&(ip, port).into(), Duration::from_secs(5))
            .context("无法访问远控端口")?;
        let IpAddr::V4(local) = socket.local_addr()?.ip() else {
            bail!("需要 IPv4")
        };
        let mut enrolled = None;
        let signal = match self.mode.as_str() {
            "password" => access::password_login_for(socket, &self.secret, target)
                .context("密码验证失败，请检查凭据和设备身份")?,
            "trusted" => Binding::load(&self.host)?
                .login(socket, false, target)
                .context("可信设备认证失败，请检查授权")?,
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
    Rendered {
        epoch: u32,
    },
    Release,
    View {
        id: u32,
        quality: Quality,
        epoch: u32,
    },
    Sound {
        volume: u8,
    },
    Mouse {
        epoch: u32,
        x: u16,
        y: u16,
        button: u8,
        down: bool,
    },
    Key {
        epoch: u32,
        scan: u16,
        down: bool,
    },
    Text {
        epoch: u32,
        action: TextOp,
        value: String,
        request: u64,
    },
}

pub struct Session {
    peer: Peer,
    view: View,
    seq: u64,
    audio: Player,
    start: Instant,
    ping: Instant,
    pong: Instant,
    video: Instant,
    stats: Instant,
    rtt: u32,
    switch: Instant,
    pub event: Option<Value>,
}
impl Session {
    pub fn connect(request: Login, running: impl Fn() -> bool) -> Result<(Self, Value)> {
        let (link, local, ip, enrolled) = request.authenticate()?;
        let peer = Peer::connect_while(link, false, local, ip, running)
            .context("视频连接失败，请检查两端网卡和双向 UDP")?;
        let now = Instant::now();
        let mut audio = Player::default();
        audio.set("follow".into(), 0);
        let mut view = View::default();
        view.quality = request.quality;
        let result = json!({"text":peer.text,"enrolled":enrolled,"once":request.mode=="enroll" && enrolled.is_none()});
        Ok((
            Self {
                peer,
                view,
                seq: 0,
                audio,
                start: now,
                ping: now,
                pong: now,
                video: now,
                stats: now,
                rtt: 0,
                switch: now,
                event: None,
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
    pub fn command(&mut self, c: Command) -> Result<()> {
        let id = self.view.id;
        let msg = match c {
            Command::Rendered { epoch } => self.view.rendered(epoch),
            Command::Release => Some(Msg::Release),
            Command::View { id, quality, epoch } if self.view.active(epoch) => {
                ensure!(
                    self.switch.elapsed() >= Duration::from_millis(150),
                    "切换过快，请稍候"
                );
                self.peer.send(&Msg::Release)?;
                self.switch = Instant::now();
                self.video = self.switch;
                Some(self.view.request(id, quality)?)
            }
            Command::Sound { volume } => {
                self.audio.set("follow".into(), volume);
                None
            }
            Command::Mouse {
                epoch,
                x,
                y,
                button,
                down,
            } if button <= 7 && self.enabled(epoch) => {
                self.seq += 1;
                Some(Msg::Mouse {
                    epoch,
                    id,
                    x,
                    y,
                    seq: self.seq,
                    button,
                    down,
                })
            }
            Command::Key { epoch, scan, down } if self.enabled(epoch) => Some(Msg::Key {
                epoch,
                id,
                scan,
                down,
            }),
            Command::Text {
                epoch,
                action,
                value,
                request,
            } if self.enabled(epoch) => {
                ensure!(self.peer.text, "对方不支持文本操作");
                ensure!(
                    if action == TextOp::Pull {
                        value.is_empty()
                    } else {
                        mini_core::valid_text(&value)
                    },
                    "内容为空、包含控制字符或超过 1536 字节"
                );
                Some(Msg::Text {
                    epoch,
                    id,
                    request,
                    op: action,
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
                self.peer.send(&Msg::Capabilities { hevc: false })?;
                self.peer
                    .send(&self.view.request(self.view.id, self.view.quality)?)?;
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
        if self.pong.elapsed() > Duration::from_secs(6) {
            bail!("心跳超时，请检查网络并重新连接")
        }
        if self.video.elapsed() > Duration::from_secs(if self.view.switching() { 45 } else { 8 }) {
            bail!("等待远端画面超时")
        }
        if self.ping.elapsed() >= Duration::from_millis(350) {
            self.peer.send(&Msg::Ping {
                ms: self.start.elapsed().as_millis() as u64,
            })?;
            self.ping = Instant::now();
        }
        self.audio.pump(&self.peer);
        if self.stats.elapsed() >= Duration::from_secs(1) {
            self.stats = Instant::now();
            let (drops, _) = self.peer.video_drops();
            self.peer.send(&Msg::Feedback {
                rtt_ms: self.rtt,
                drops,
                network: self.peer.network(false),
            })?;
        }
        for _ in 0..32 {
            let Some(m) = self.peer.receive()? else { break };
            self.receive(m)?;
            if self.event.is_some() {
                return Ok(-1);
            }
        }
        if let Some((size, ts)) = self.peer.frame(buf, false)? {
            if self.view.frame(ts, &buf[..size]) {
                self.video = Instant::now();
                return Ok(size as i32);
            }
        }
        Ok(0)
    }
}
