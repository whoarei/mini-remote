use anyhow::{ensure, Result};
use mini_core::{Display, Quality, VideoOptions, MAX_VIDEO};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{io::OwnedFd, net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver, TryRecvError},
        Arc, OnceLock,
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

struct X11Worker {
    locked: bool,
    timed_out: AtomicBool,
}

pub struct Video {
    refresh_limit: u32,
    frames: Receiver<(Instant, Vec<u8>)>,
    delivery: Delivery,
    x11: Option<Arc<X11Worker>>,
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
/// Only the local installation may select the privileged RK capture socket.
/// A denied request must never be retried on a different desktop or backend.
enum Source {
    Socket(PathBuf),
    X11,
}

impl Source {
    fn local() -> Self {
        if let Some(path) = std::env::var_os("MINI_CAPTURE_SOCKET") {
            return Self::Socket(path.into());
        }
        let path = PathBuf::from("/run/mini-remote/capture.sock");
        if cfg!(target_arch = "aarch64") && path.exists() {
            Self::Socket(path)
        } else {
            Self::X11
        }
    }

    fn open(self) -> Result<(UnixStream, Option<Worker>)> {
        match self {
            Self::Socket(path) => Ok((UnixStream::connect(path)?, None)),
            Self::X11 => {
                // Never pass the network socket, credentials or X authority to
                // a system service. The child inherits this user's X11 session.
                let helper = std::env::current_exe()?.with_file_name("x11_capture.py");
                let (local, remote) = UnixStream::pair()?;
                let child = Command::new("/usr/bin/python3")
                    .arg("-I")
                    .arg(helper)
                    .stdin(Stdio::from(OwnedFd::from(remote)))
                    .stdout(Stdio::null())
                    .spawn()?;
                Ok((local, Some(Worker(child))))
            }
        }
    }
}

// Drop on the reader thread after EOF, a stalled encoder, or the last
// subscriber closing the socket. Also reap a child on a failed handshake.
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn read_frame(pipe: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    pipe.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX_VIDEO {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut frame = vec![0; n];
    pipe.read_exact(&mut frame)?;
    Ok(frame)
}

pub struct Backend;
impl Backend {
    pub(crate) fn software(self) -> bool {
        matches!(Source::local(), Source::X11)
    }

    pub fn supports_hevc(self) -> bool {
        matches!(Source::local(), Source::Socket(_))
    }
}

impl VideoBackend for Backend {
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
        // Output-less RandR monitors have no hardware vblank. Pace their
        // source frames, independently of the requested encoding profile.
        let refresh_limit = if id != 0 {
            crate::Desktop::logical_rate(d).unwrap_or(60)
        } else {
            60
        };
        let fps = fps.min(refresh_limit);
        let (w, h) = options.size(d.w, d.h, id == 0);
        ensure!(
            d.x >= 0 && d.y >= 0 && w >= 64 && h >= 64,
            "layout unsupported"
        );
        let source = Source::local();
        let software = matches!(source, Source::X11);
        ensure!(!software || !hevc, "X11 software capture requires H.264");
        let desktop = super::access::desktop_state();
        let locked_session = LOGIN_SESSION
            .get()
            .filter(|_| desktop.locked && !desktop.transitioning);
        ensure!(
            !software || !desktop.locked || locked_session.is_some(),
            "X11 session is not authorized for capture"
        );
        let (mut socket, worker) = source.open()?;
        socket.set_write_timeout(Some(Duration::from_millis(150)))?;
        // ximagesrc may be stalled while holding a server grab. The session
        // thread can then be blocked on an unrelated X query. Reap the child
        // independently, before the four-second session video deadline.
        let timeout = if software { 2500 } else { 3000 };
        socket.set_read_timeout(Some(Duration::from_millis(timeout)))?;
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
        let x11 = software.then(|| {
            Arc::new(X11Worker {
                locked: locked_session.is_some(),
                timed_out: AtomicBool::new(false),
            })
        });
        let watch = x11.clone();
        std::thread::spawn(move || {
            loop {
                match read_frame(&mut pipe) {
                    Ok(frame) => {
                        if tx.send((Instant::now(), frame)).is_err() {
                            return;
                        }
                        notify.signal();
                    }
                    Err(error) => {
                        // EOF is normal when changing views. Record timeouts
                        // separately from a layout or authorization change.
                        let reason = match error.kind() {
                            io::ErrorKind::UnexpectedEof => break,
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                                if let Some(state) = &watch {
                                    state.timed_out.store(true, Ordering::Release);
                                }
                                "timeout"
                            }
                            io::ErrorKind::InvalidData => "frame_size",
                            _ => "io",
                        };
                        mini_core::telemetry::log(
                            "capture_read_failed",
                            serde_json::json!({"view":id,"software":software,"reason":reason}),
                        );
                        break;
                    }
                }
            }
            drop(worker);
            drop(tx);
            notify.signal();
        });
        mini_core::telemetry::log(
            "capture_source",
            serde_json::json!({"view":id,"backend":if software {"x11"} else {"socket"}}),
        );
        Ok(Video {
            refresh_limit,
            delivery: Delivery::new(id),
            x11,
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
    pub fn is_x11(&self) -> bool {
        self.x11.is_some()
    }

    pub fn x11_timed_out(&self) -> bool {
        self.x11
            .as_ref()
            .is_some_and(|state| state.timed_out.load(Ordering::Acquire))
    }

    pub fn needs_new_scope(&self, locked: bool) -> bool {
        self.x11
            .as_ref()
            .is_some_and(|state| state.locked != locked)
    }

    pub fn try_frame(&mut self) -> Result<Vec<u8>, TryRecvError> {
        let (since, frame) = self.frames.try_recv()?;
        self.delivery.record(since.elapsed());
        Ok(frame)
    }

    pub fn request_keyframe(&mut self) -> Result<()> {
        // The next poll handles the timeout and disposes of this channel.
        if self.x11_timed_out() {
            return Ok(());
        }
        self.socket.write_all(&[0])?;
        Ok(())
    }
    pub fn set_bitrate(&mut self, percent: u32) -> Result<()> {
        ensure!((25..=100).contains(&percent));
        self.socket.write_all(&[0x80 | percent as u8])?;
        Ok(())
    }
    pub fn set_fps(&mut self, fps: u32) -> Result<()> {
        self.socket
            .write_all(&[fps.min(self.refresh_limit) as u8])?;
        Ok(())
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_protocol_rejects_truncated_or_oversized_frames() -> Result<()> {
        for (len, kind) in [
            (0, io::ErrorKind::InvalidData),
            (MAX_VIDEO + 1, io::ErrorKind::InvalidData),
            (8, io::ErrorKind::UnexpectedEof),
        ] {
            let (mut stream, mut worker) = UnixStream::pair()?;
            worker.write_all(&(len as u32).to_le_bytes())?;
            worker.write_all(&[1, 2, 3])?;
            drop(worker);
            assert_eq!(read_frame(&mut stream).unwrap_err().kind(), kind);
        }
        let (mut stream, mut worker) = UnixStream::pair()?;
        worker.write_all(&[3, 0, 0, 0, 1, 2, 3])?;
        assert_eq!(read_frame(&mut stream)?, [1, 2, 3]);
        Ok(())
    }
}
