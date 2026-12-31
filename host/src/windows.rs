//! Windows desktop capture and input for a single host worker.
mod input;
mod virtual_output;
use super::active;
pub(super) use crate::virtual_screen::Managed;
use anyhow::{ensure, Result};
use input::{Event, Failure, Input};
use mini_core::{Display, Quality, VideoOptions, MAX_VIDEO};
use std::{
    net::Ipv4Addr,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{sync_channel, Receiver, TryRecvError, TrySendError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
pub(super) use virtual_output::Lease;
pub use virtual_output::{open_driver_page, virtual_driver_ready};

extern "C" {
    fn win_console_open(peer: u32) -> bool;
    fn win_console_retry(peer: u32) -> bool;
    fn win_console_live() -> bool;
    fn win_console_async_frames() -> bool;
    fn win_console_stopped() -> bool;
    fn win_console_close();
    fn win_console_call(command: *const i32, buffer: *mut u8, capacity: u32) -> i32;
    fn win_available() -> bool;
    fn win_bar(
        id: u64,
        ip: u32,
        disconnect: extern "C" fn(u64),
        view_only: bool,
        relayed: bool,
    ) -> bool;
    fn win_bar_update(id: u64, connected: bool);
    fn win_bar_priority(owner: u64) -> u32;
    fn win_layout_generation() -> u32;
    fn win_monitors(out: *mut [i32; 5], count: i32) -> i32;
    fn win_cursor(x: *mut i32, y: *mut i32) -> bool;
    fn win_shell_point(x: i32, y: i32) -> bool;
    fn win_cursor_shape(out: *mut u8, previous: u64) -> i32;
    fn win_inject(kind: i32, code: u16, down: bool, x: i32, y: i32) -> bool;
    fn win_video_start(rect: *const i32, fps: u32, mbps: u32, single: bool) -> bool;
    fn win_video_adjust(percent: u32, refresh: bool);
    fn win_frame(buf: *mut u8, len: i32) -> i32;
    fn win_frame_times(fields: *mut u32);
    fn win_video_stop();
}

pub fn active_console() -> Option<u32> {
    extern "system" {
        fn WTSGetActiveConsoleSessionId() -> u32;
    }
    match unsafe { WTSGetActiveConsoleSessionId() } {
        0 | u32::MAX => None,
        id => Some(id),
    }
}

pub struct Console;
impl Console {
    pub fn retry(ip: Ipv4Addr) -> Option<Self> {
        unsafe { win_console_retry(ip.into()) }.then(|| Self)
    }
    pub fn open(ip: Ipv4Addr) -> Option<Self> {
        if unsafe { win_console_open(ip.into()) } {
            Some(Self)
        } else {
            None
        }
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        cancel_console();
    }
}
pub fn cancel_console() {
    unsafe { win_console_close() }
}
pub fn locally_stopped() -> bool {
    unsafe { win_console_stopped() }
}
fn call(args: &[i32], out: &mut [u8]) -> i32 {
    let mut request = [0i32; 10];
    request[..args.len()].copy_from_slice(args);
    unsafe { win_console_call(request.as_ptr(), out.as_mut_ptr(), out.len() as u32) }
}

pub fn available() -> bool {
    if super::unattended() {
        return unsafe { win_console_live() };
    }
    unsafe { win_available() }
}

pub(crate) fn request_driver_page() -> bool {
    if super::unattended() || !super::desktop_available() || crate::input::editing() {
        return false;
    }
    thread::Builder::new()
        .name("driver-page".into())
        .spawn(|| {
            if !open_driver_page() {
                mini_core::telemetry::log("virtual_driver_page_unavailable", serde_json::json!({}));
            }
        })
        .is_ok()
}
pub fn add_peer(id: u64, ip: Ipv4Addr, view_only: bool, relayed: bool) -> Result<()> {
    if super::unattended() {
        ensure!(
            !view_only
                && available()
                && call(
                    &[
                        8,
                        i32::try_from(id)?,
                        u32::from(ip) as i32,
                        i32::from(relayed)
                    ],
                    &mut []
                ) == 0,
            "console indicator unavailable"
        );
        return Ok(());
    }
    ensure!(
        unsafe {
            win_bar(
                id,
                u32::from(ip),
                super::access::disconnect,
                view_only,
                relayed,
            )
        },
        "cannot show local disconnect control"
    );
    Ok(())
}
pub fn connected(id: u64) {
    if super::unattended() {
        call(&[7, id as i32], &mut []);
        return;
    }
    unsafe { win_bar_update(id, true) }
}
pub fn interactive_session() -> Option<u32> {
    let mut session = [0; 4];
    (call(&[11], &mut session) == 4).then(|| u32::from_le_bytes(session))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Station {
    Pending,
    Login,
    Owner,
    LockScreen,
    UnlockPrompt,
    Other,
}
pub fn console_state() -> Option<(u32, Station)> {
    let mut state = [0; 8];
    if call(&[11, 1], &mut state) != 8 {
        return None;
    }
    let station = match u32::from_le_bytes(state[4..].try_into().ok()?) {
        0 => Station::Pending,
        1 => Station::Login,
        2 => Station::Owner,
        4 => Station::LockScreen,
        5 => Station::UnlockPrompt,
        _ => Station::Other,
    };
    Some((u32::from_le_bytes(state[..4].try_into().ok()?), station))
}
// The service's indicator runs in the console agent. Fan its notifications
// out to all sessions without a separate pipe round-trip per frame.
static CONSOLE_LAYOUT: AtomicU32 = AtomicU32::new(0);
static CONSOLE_PRIORITY: AtomicU32 = AtomicU32::new(0);
static CONSOLE_OWNER: AtomicU32 = AtomicU32::new(0);
pub fn priority(owner: u64) -> (bool, bool) {
    let flags = if super::unattended() {
        CONSOLE_OWNER.store(owner as u32, Ordering::Relaxed);
        CONSOLE_PRIORITY.load(Ordering::Relaxed)
    } else {
        unsafe { win_bar_priority(owner) }
    };
    (flags & 1 != 0, flags & 2 != 0)
}
fn layout_generation() -> u32 {
    if super::unattended() {
        CONSOLE_LAYOUT.load(Ordering::Relaxed)
    } else {
        unsafe { win_layout_generation() }
    }
}
pub fn poll_disconnect() -> Option<u64> {
    let mut data = [0; 8];
    let owner = CONSOLE_OWNER.load(Ordering::Relaxed);
    let size = call(&[10, 1, 1, owner as i32], &mut data);
    let id = u32::from_le_bytes(data[..4].try_into().unwrap());
    match size {
        8 => {
            CONSOLE_PRIORITY.store(id, Ordering::Relaxed);
            return None;
        }
        4 => (),
        _ => return None,
    }
    match id {
        0 => {
            CONSOLE_LAYOUT.fetch_add(1, Ordering::Relaxed);
            None
        }
        peer => Some(peer.into()),
    }
}
pub fn remove_peer(id: u64) {
    if super::unattended() {
        call(&[9, id as i32], &mut []);
        return;
    }
    unsafe { win_bar_update(id, false) }
}
pub struct Desktop {
    pub list: Vec<Display>,
    pub(crate) screen: crate::virtual_screen::Screen,
    input: Input,
    layout_generation: u32,
    cursor_token: u64,
    cursor_buffer: Vec<u8>,
}
impl Desktop {
    pub fn open() -> Result<Self> {
        Self::open_with_output(false)
    }
    pub(super) fn open_with_output(allow_headless: bool) -> Result<Self> {
        let mut d = Self {
            list: vec![],
            screen: Default::default(),
            input: Input::new(inject),
            layout_generation: layout_generation(),
            cursor_token: u64::MAX,
            cursor_buffer: Vec::new(),
        };
        d.list = d.monitors()?;
        if d.list.is_empty() && allow_headless {
            d.prepare_headless();
            d.list = d.monitors()?;
        }
        ensure!(!d.list.is_empty(), "no display");
        Ok(d)
    }
    pub fn layout_event(&mut self) -> Result<bool> {
        let generation = layout_generation();
        Ok(std::mem::replace(&mut self.layout_generation, generation) != generation)
    }
    pub fn monitors(&self) -> Result<Vec<Display>> {
        let mut raw = [[0i32; 5]; 16];
        let n = if super::unattended() {
            let mut bytes = [0u8; 320];
            let n = call(&[1], &mut bytes);
            ensure!(n >= 0 && n % 20 == 0, "invalid monitor list");
            for (v, b) in raw.iter_mut().flatten().zip(bytes.chunks_exact(4)) {
                *v = i32::from_le_bytes(b.try_into().unwrap());
            }
            n / 20
        } else {
            unsafe { win_monitors(raw.as_mut_ptr(), 16) }
        };
        ensure!((0..=16).contains(&n), "display enumeration failed");
        let list = &mut raw[..n as usize];
        list.sort();
        Ok(list
            .iter()
            .enumerate()
            .map(|(i, &[x, y, w, h, p])| Display {
                id: i as u32 + 1,
                x,
                y,
                w: w as u32,
                h: h as u32,
                primary: p != 0,
            })
            .collect())
    }
    pub fn dual(&self) -> bool {
        matches!(&self.list[..],[a,b] if a.y==b.y && a.w==b.w && a.h==b.h && a.x+a.w as i32==b.x)
    }
    pub fn cursor_shape(&mut self, force: bool) -> Option<crate::input::CursorSample> {
        use mini_core::cursor::{Bitmap, Shape, SIDE};
        let token = if force { u64::MAX } else { self.cursor_token };
        let b = &mut self.cursor_buffer;
        b.resize(24 + SIDE * SIDE * 4, 0);
        let n = if super::unattended() {
            call(&[2, 1, token as i32, (token >> 32) as i32], b)
        } else {
            unsafe { win_cursor_shape(b.as_mut_ptr(), token) }
        };
        // An old console agent returns just x,y for the extended request.
        if n < 20 {
            return None;
        }
        let b = b.get(..n as usize)?;
        let word = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        self.cursor_token = u64::from_le_bytes(b[12..20].try_into().unwrap());
        let kind = word(8);
        let bitmap = b.get(24..).and_then(|rgba| {
            Bitmap::new(
                b[20].into(),
                b[21].into(),
                b[22].into(),
                b[23].into(),
                rgba.to_vec(),
            )
        });
        Some(crate::input::CursorSample {
            point: (word(0), word(4)),
            change: (kind != -1).then_some((Shape::from_windows(kind), bitmap)),
        })
    }
    pub fn cursor(&self) -> Result<Option<(i32, i32)>> {
        if super::unattended() {
            let mut bytes = [0; 8];
            return Ok((call(&[2], &mut bytes) == 8).then(|| {
                (
                    i32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    i32::from_le_bytes(bytes[4..].try_into().unwrap()),
                )
            }));
        }
        let (mut x, mut y) = (0, 0);
        Ok(unsafe { win_cursor(&mut x, &mut y) }.then_some((x, y)))
    }
    pub fn key(&mut self, scan: u16, down: bool) -> Result<()> {
        if matches!(scan,1..=83|86..=88|0x11c|0x11d|0x135|0x137|0x138|0x147..=0x153|0x15b..=0x15d) {
            self.input.dispatch(Event::Key(scan, down))?;
        }
        Ok(())
    }
    pub fn mouse(
        &mut self,
        id: u32,
        x: u16,
        y: u16,
        button: u8,
        down: bool,
    ) -> Result<Option<(i32, i32)>> {
        let target = self.list[(id - 1) as usize].map(x, y);
        self.input.mouse(target, button, down)
    }
    pub fn input_held(&self) -> bool {
        self.input.held()
    }
    pub fn left_held(&self) -> bool {
        self.input.left_held()
    }
    pub fn file_surface(&self, (x, y): (i32, i32)) -> bool {
        if super::unattended() {
            // Old agents return an eight-byte cursor position. Never treat
            // that as permission to collect an Explorer selection.
            let mut bytes = [0; 8];
            call(&[2, 2, x, y], &mut bytes) == 4 && bytes[..4] == 1i32.to_le_bytes()
        } else {
            unsafe { win_shell_point(x, y) }
        }
    }
    pub fn release(&mut self) {
        let _ = self.input.release();
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        self.finish_virtual();
        self.release()
    }
}
fn inject(event: Event) -> Result<(), Failure> {
    let (kind, code, down, x, y) = match event {
        Event::Move(x, y) => (0, 0, false, x, y),
        Event::Key(scan, down) => (1, scan, down, 0, 0),
        Event::Button(button, down) => (2, button, down, 0, 0),
        Event::Wheel(button) => (3, button, true, 0, 0),
    };
    if super::unattended() {
        // InputRejected is the only recoverable error in the console protocol.
        match call(&[3, kind, code as i32, down as i32, x, y], &mut []) {
            0 => Ok(()),
            -3 => Err(Failure::Rejected),
            _ => Err(Failure::Unavailable),
        }
    } else if unsafe { win_inject(kind, code, down, x, y) } {
        Ok(())
    } else if available() {
        Err(Failure::Rejected)
    } else {
        Err(Failure::Unavailable)
    }
}
// Op 12 originally returned only the count and two mean durations. An old
// agent ignores the extended request flag and still returns 12 bytes.
fn parse_frame_times(data: &[u8]) -> Option<([u32; 8], bool)> {
    if !matches!(data.len(), 12 | 32) {
        return None;
    }
    let mut fields = [0; 8];
    for (word, bytes) in fields.iter_mut().zip(data.chunks_exact(4)) {
        *word = u32::from_le_bytes(bytes.try_into().unwrap());
    }
    Some((fields, data.len() == 32))
}

fn frame_times(service: bool, id: u32) -> Option<([u32; 8], bool)> {
    if service {
        let mut data = [0u8; 32];
        let n = call(&[12, 1, 0, 0, 0, 0, 0, 0, 0, id as i32], &mut data);
        parse_frame_times(data.get(..usize::try_from(n).ok()?)?)
    } else {
        let mut fields = [0; 8];
        unsafe { win_frame_times(fields.as_mut_ptr()) };
        Some((fields, true))
    }
}

#[derive(Default)]
struct Pickup {
    samples: u32,
    total: Duration,
    longest: Duration,
}
pub struct Video {
    frames: Receiver<(Instant, Vec<u8>)>,
    pickup: Arc<Mutex<Pickup>>,
    pub ready: mini_core::rtc::wake::FrameReady,
    pub w: u32,
    pub h: u32,
    stop: Arc<AtomicBool>,
    fps: Arc<AtomicU32>,
    bitrate: Arc<AtomicU32>,
    refresh: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Video {
    pub fn try_frame(&self) -> Result<Vec<u8>, TryRecvError> {
        // Reset before checking the channel: an enqueue after an empty
        // check must still wake subscribers as they enter their wait.
        self.ready.reset();
        let (queued, bytes) = self.frames.try_recv()?;
        let age = queued.elapsed();
        let mut timing = self.pickup.lock().unwrap();
        timing.samples += 1;
        timing.total += age;
        timing.longest = timing.longest.max(age);
        Ok(bytes)
    }

    pub fn set_bitrate(&mut self, percent: u32) -> Result<()> {
        ensure!((25..=100).contains(&percent));
        self.bitrate.store(percent, Ordering::Release);
        Ok(())
    }
    pub fn request_keyframe(&mut self) -> Result<()> {
        self.refresh.store(true, Ordering::Release);
        Ok(())
    }
    pub fn set_fps(&mut self, fps: u32) -> Result<()> {
        self.fps.store(fps, Ordering::Release);
        Ok(())
    }
}
impl Drop for Video {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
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
pub struct Backend;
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
        ensure!(!hevc);
        let d = &list[id.saturating_sub(1) as usize];
        let (w, h) = options.size(d.w, d.h, id == 0);
        ensure!(w >= 64 && h >= 64);
        let rect = [
            d.x,
            d.y,
            (d.w * if id == 0 { 2 } else { 1 }) as i32,
            d.h as i32,
            w as i32,
            h as i32,
        ];
        let (tx, frames) = sync_channel(2);
        let pickup = Arc::new(Mutex::new(Pickup::default()));
        let reported = pickup.clone();
        let ready = mini_core::rtc::wake::FrameReady::create();
        let wake = ready.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let end = stop.clone();
        let fps = Arc::new(AtomicU32::new(fps));
        let rate = fps.clone();
        let bitrate = Arc::new(AtomicU32::new(100));
        let target = bitrate.clone();
        let refresh = Arc::new(AtomicBool::new(false));
        let force = refresh.clone();
        let worker = thread::spawn(move || {
            let mut buf = vec![0; MAX_VIDEO];
            let machine = super::unattended();
            let fps = rate.load(Ordering::Acquire);
            let started = if machine {
                let mut command = [4; 10];
                command[9] = id as i32;
                command[1..7].copy_from_slice(&rect);
                command[7] = fps as i32;
                command[8] = quality.target_mbps(w, h) as i32;
                call(&command, &mut []) == 0
            } else {
                unsafe { win_video_start(rect.as_ptr(), fps, quality.target_mbps(w, h), id != 0) }
            };
            if !started {
                return;
            }

            let mut timing = Instant::now();
            let (mut work, mut queue) = (Duration::ZERO, Duration::ZERO);
            let mut deadline = std::time::Instant::now();
            'encode: while !end.load(Ordering::Acquire) && active() {
                let interval = Duration::from_secs_f64(1. / rate.load(Ordering::Acquire) as f64);
                let percent = target.load(Ordering::Acquire);
                let idr = force.swap(false, Ordering::AcqRel);
                let frame_start = Instant::now();
                let n = if machine {
                    call(
                        &[5, percent as i32, idr as i32, 0, 0, 0, 0, 0, 0, id as i32],
                        &mut buf,
                    )
                } else {
                    unsafe {
                        win_video_adjust(percent, idr);
                        win_frame(buf.as_mut_ptr(), buf.len() as i32)
                    }
                };
                if n < 0 {
                    break;
                }
                work += frame_start.elapsed();
                let queued = Instant::now();
                if n > 0 {
                    let mut frame = buf[..n as usize].to_vec();
                    loop {
                        // Timestamp only the successful attempt. Backpressure
                        // before enqueue is already counted in queue_ms.
                        match tx.try_send((Instant::now(), frame)) {
                            Ok(()) => {
                                wake.signal();
                                break;
                            }
                            Err(TrySendError::Full((_, bytes)))
                                if !end.load(Ordering::Acquire) && active() =>
                            {
                                frame = bytes;
                                thread::sleep(Duration::from_millis(2));
                            }
                            _ => break 'encode,
                        }
                    }
                }
                queue += queued.elapsed();
                if timing.elapsed() >= Duration::from_secs(5) {
                    if let Some((fields, extended)) =
                        frame_times(machine, id).filter(|x| x.0[0] > 0)
                    {
                        let [frames, capture, encode, backend, updates, repeats, idle, error] =
                            fields;
                        let capture = f64::from(capture) / 1000.;
                        let encode = f64::from(encode) / 1000.;
                        let ms = 1000. / f64::from(frames);
                        let mut stats = serde_json::json!({
                            "view":id,"frames":frames,"service":machine,
                            "target_fps":rate.load(Ordering::Acquire),
                            "frame_ms":timing.elapsed().as_secs_f64()*ms,
                            "capture_ms":capture,"encode_ms":encode,
                            "overhead_ms":(work.as_secs_f64()*ms-capture-encode).max(0.),
                            "queue_ms":queue.as_secs_f64()*ms
                        });
                        let delivery = std::mem::take(&mut *reported.lock().unwrap());
                        if delivery.samples > 0 {
                            stats["pickup_ms"] = (delivery.total.as_secs_f64() * 1000.
                                / f64::from(delivery.samples))
                            .into();
                            stats["pickup_max_ms"] =
                                (delivery.longest.as_secs_f64() * 1000.).into();
                        }
                        if machine {
                            stats["async_frames"] = unsafe { win_console_async_frames() }.into();
                        }
                        if extended {
                            stats["capture_backend"] = match backend {
                                0 => "gdi",
                                1 => "dxgi_bgra",
                                2 => "dxgi_nv12",
                                _ => "unknown",
                            }
                            .into();
                            stats["dxgi_updates"] = updates.into();
                            stats["dxgi_repeats"] = repeats.into();
                            stats["idle_polls"] = idle.into();
                            if error != 0 {
                                stats["dxgi_error"] = format!("0x{error:08X}").into();
                            }
                        }
                        mini_core::telemetry::log("video_pipeline", stats);
                    }
                    timing = Instant::now();
                    (work, queue) = (Duration::ZERO, Duration::ZERO);
                }
                // Missed slots are skipped before capture. Never burst to catch up or
                // discard an encoded reference picture from the bounded channel.
                let now = Instant::now();
                deadline = (deadline + interval).max(now);
                thread::sleep(deadline.saturating_duration_since(now));
            }
            if machine {
                call(&[6, 0, 0, 0, 0, 0, 0, 0, 0, id as i32], &mut []);
            } else {
                unsafe { win_video_stop() }
            }
        });
        Ok(Video {
            frames,
            pickup,
            ready,
            w,
            h,
            stop,
            fps,
            bitrate,
            refresh,
            worker: Some(worker),
        })
    }
}

#[cfg(test)]
mod capture_tests;
