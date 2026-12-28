use anyhow::{ensure, Result};
use mini_core::{Display, Quality, VideoOptions, MAX_VIDEO};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        mpsc::{sync_channel, Receiver, TryRecvError},
        OnceLock,
    },
    time::{Duration, Instant},
};
// One worker belongs to one login. Only a managed, unattended listener sets
// this from its local launcher; no network message can supply a session ID.
static LOGIN_SESSION: OnceLock<String> = OnceLock::new();
pub fn login_session() -> Option<&'static str> {
    LOGIN_SESSION.get().map(String::as_str)
}

pub fn set_login_session(id: String) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= 64 && id.is_ascii(),
        "invalid login session"
    );
    ensure!(LOGIN_SESSION.set(id).is_ok(), "login session already set");
    Ok(())
}

pub struct Video {
    frames: Receiver<(Instant, Vec<u8>)>,
    delivery: Delivery,
    pub ready: mini_core::rtc::wake::FrameReady,
    socket: UnixStream,
    pub w: u32,
    pub h: u32,
}
pub trait VideoBackend {
    fn start(
        &self,
        list: &[Display],
        id: u32,
        quality: Quality,
        hevc: bool,
        fps: u32,
        options: VideoOptions,
    ) -> Result<Video>;
}
pub struct Rockchip;
impl VideoBackend for Rockchip {
    fn start(
        &self,
        list: &[Display],
        id: u32,
        quality: Quality,
        hevc: bool,
        fps: u32,
        options: VideoOptions,
    ) -> Result<Video> {
        let d = &list[id.saturating_sub(1) as usize];
        let sw = if id == 0 { d.w * 2 } else { d.w };
        let (w, h) = options.size(d.w, d.h, id == 0);
        ensure!(
            d.x >= 0 && d.y >= 0 && w >= 64 && h >= 64,
            "layout unsupported"
        );
        let path = std::env::var("MINI_CAPTURE_SOCKET")
            .unwrap_or_else(|_| "/run/mini-remote/capture.sock".into());
        let mut socket = UnixStream::connect(path)?;
        socket.set_write_timeout(Some(Duration::from_millis(150)))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        let desktop = super::access::desktop_state();
        let locked_session = LOGIN_SESSION
            .get()
            .filter(|_| desktop.locked && !desktop.transitioning);
        // Bit 0 selects the codec. Bit 1 adds a length-prefixed login session
        // for a lock-screen stream; ordinary capture keeps its existing layout.
        let flags = u32::from(hevc) | (u32::from(locked_session.is_some()) << 1);
        for u in [
            d.x as u32,
            d.y as u32,
            sw,
            d.h,
            w,
            h,
            fps,
            quality.target_mbps(w, h),
            flags,
        ] {
            socket.write_all(&u.to_le_bytes())?;
        }
        if let Some(session) = locked_session {
            socket.write_all(&[session.len() as u8])?;
            socket.write_all(session.as_bytes())?;
        }
        let mut pipe = socket.try_clone()?;
        let (tx, frames) = sync_channel(2);
        let ready = mini_core::rtc::wake::FrameReady::create();
        let notify = ready.clone();
        std::thread::spawn(move || {
            let mut len = [0; 4];
            while pipe.read_exact(&mut len).is_ok() {
                let n = u32::from_le_bytes(len) as usize;
                if n == 0 || n > MAX_VIDEO {
                    break;
                }
                let mut buf = vec![0; n];
                if pipe.read_exact(&mut buf).is_err() || tx.send((Instant::now(), buf)).is_err() {
                    break;
                }
                notify.signal();
            }
        });
        Ok(Video {
            delivery: Delivery::new(id),
            ready,
            frames,
            socket,
            w,
            h,
        })
    }
}
// This includes a producer blocked on the bounded queue, but excludes
// reading the compressed frame from the capture socket.
struct Delivery {
    view: u32,
    since: Instant,
    samples: u32,
    total: Duration,
    longest: Duration,
}
impl Delivery {
    fn new(view: u32) -> Self {
        Self {
            view,
            since: Instant::now(),
            samples: 0,
            total: Duration::ZERO,
            longest: Duration::ZERO,
        }
    }
    fn record(&mut self, elapsed: Duration) {
        self.samples += 1;
        self.total += elapsed;
        self.longest = self.longest.max(elapsed);
        if self.since.elapsed() >= Duration::from_secs(5) {
            mini_core::telemetry::log(
                "video_queue",
                serde_json::json!({
                    "view":self.view,"frames":self.samples,
                    "delivery_ms": self.total.as_secs_f64() * 1000. / f64::from(self.samples),
                    "delivery_max_ms": self.longest.as_secs_f64() * 1000.
                }),
            );
            *self = Self::new(self.view);
        }
    }
}

impl Video {
    pub fn try_frame(&mut self) -> Result<Vec<u8>, TryRecvError> {
        let (since, frame) = self.frames.try_recv()?;
        self.delivery.record(since.elapsed());
        Ok(frame)
    }

    pub fn request_keyframe(&mut self) -> Result<()> {
        self.socket.write_all(&[0])?;
        Ok(())
    }
    pub fn set_bitrate(&mut self, percent: u32) -> Result<()> {
        ensure!((25..=100).contains(&percent));
        self.socket.write_all(&[0x80 | percent as u8])?;
        Ok(())
    }
    pub fn set_fps(&mut self, fps: u32) -> Result<()> {
        self.socket.write_all(&[fps as u8])?;
        Ok(())
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}
