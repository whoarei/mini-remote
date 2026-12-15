//! Per-invitation Windows worker. No unattended access, one fresh local decision per session.
use super::{active, STOP};
use anyhow::{ensure, Result};
use mini_core::{Display, Quality, MAX_VIDEO};
use std::{
    collections::BTreeSet,
    io::BufRead,
    net::Ipv4Addr,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{sync_channel, Receiver, TrySendError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

extern "C" {
    fn win_available() -> bool;
    fn win_bar(ip: *const u16) -> bool;
    fn win_monitors(out: *mut [i32; 5], count: i32) -> i32;
    fn win_cursor(x: *mut i32, y: *mut i32) -> bool;
    fn win_inject(kind: i32, code: u16, down: bool, x: i32, y: i32) -> bool;
    fn win_video_start(rect: *const i32, fps: u32, mbps: u32) -> bool;
    fn win_frame(buf: *mut u8, len: i32) -> i32;
    fn win_video_stop();
}

static APPROVAL: AtomicU8 = AtomicU8::new(0);
pub fn available() -> bool {
    unsafe { win_available() }
}
pub fn watch() {
    thread::spawn(|| {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line != "YES"
                || APPROVAL
                    .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
            {
                break;
            }
        }
        STOP.store(true, Ordering::SeqCst);
    });
}
pub fn approve(request: &str) -> Result<()> {
    APPROVAL.store(1, Ordering::SeqCst);
    println!("APPROVE {request}");
    let now = Instant::now();
    while active() && now.elapsed() < Duration::from_secs(45) {
        if APPROVAL.load(Ordering::SeqCst) == 2 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(40));
    }
    anyhow::bail!("未获本机授权")
}
pub fn show_bar(ip: Ipv4Addr) -> Result<()> {
    let label: Vec<_> = format!("正在被控  ·  {ip}     |     断开连接\0")
        .encode_utf16()
        .collect();
    ensure!(
        unsafe { win_bar(label.as_ptr()) },
        "cannot show local disconnect control"
    );
    Ok(())
}
pub struct Desktop {
    pub list: Vec<Display>,
    held: BTreeSet<(i32, u16)>,
}
impl Desktop {
    pub fn open() -> Result<Self> {
        let mut d = Self {
            list: vec![],
            held: BTreeSet::new(),
        };
        d.list = d.monitors()?;
        Ok(d)
    }
    pub fn monitors(&self) -> Result<Vec<Display>> {
        let mut raw = [[0; 5]; 16];
        let n = unsafe { win_monitors(raw.as_mut_ptr(), 16) };
        ensure!((1..=16).contains(&n), "display enumeration failed");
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
    pub fn cursor(&self) -> Result<Option<(u32, u16, u16)>> {
        let (mut x, mut y) = (0, 0);
        if !unsafe { win_cursor(&mut x, &mut y) } {
            return Ok(None);
        }
        for d in &self.list {
            let (rx, ry) = ((x - d.x) as u32, (y - d.y) as u32);
            if rx < d.w && ry < d.h {
                return Ok(Some((
                    d.id,
                    (rx * 65535 / (d.w - 1).max(1)) as u16,
                    (ry * 65535 / (d.h - 1).max(1)) as u16,
                )));
            }
        }
        Ok(None)
    }
    fn toggle(&mut self, kind: i32, code: u16, down: bool) -> Result<()> {
        if self.held.contains(&(kind, code)) == down {
            return Ok(());
        }
        ensure!(
            unsafe { win_inject(kind, code, down, 0, 0) },
            "input unavailable"
        );
        if down {
            self.held.insert((kind, code));
        } else {
            self.held.remove(&(kind, code));
        }
        Ok(())
    }
    pub fn key(&mut self, scan: u16, down: bool) -> Result<()> {
        if matches!(scan,1..=83|86..=88|0x11c|0x11d|0x135|0x137|0x138|0x147..=0x153|0x15b..=0x15d) {
            self.toggle(1, scan, down)?;
        }
        Ok(())
    }
    pub fn mouse(&mut self, id: u32, x: u16, y: u16, button: u8, down: bool) -> Result<()> {
        let (x, y) = self.list[(id - 1) as usize].map(x, y);
        ensure!(
            unsafe { win_inject(0, 0, false, x, y) },
            "pointer unavailable"
        );
        match button {
            1..=3 => self.toggle(2, button.into(), down)?,
            4..=7 => ensure!(
                unsafe { win_inject(3, button.into(), true, 0, 0) },
                "wheel unavailable"
            ),
            _ => {}
        }
        Ok(())
    }
    pub fn release(&mut self) {
        for (k, c) in std::mem::take(&mut self.held) {
            unsafe {
                win_inject(k, c, false, 0, 0);
            }
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        self.release()
    }
}
pub struct Video {
    pub frames: Receiver<Vec<u8>>,
    pub w: u32,
    pub h: u32,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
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
    fn start(&self, list: &[Display], id: u32, quality: Quality) -> Result<Video>;
}
pub struct Backend;
impl VideoBackend for Backend {
    fn start(&self, list: &[Display], id: u32, quality: Quality) -> Result<Video> {
        let d = &list[id.saturating_sub(1) as usize];
        let (w, h) = mini_core::output_size(d.w, d.h, id == 0);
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
        let stop = Arc::new(AtomicBool::new(false));
        let end = stop.clone();
        let worker = thread::spawn(move || {
            let mut buf = vec![0; MAX_VIDEO];
            if !unsafe { win_video_start(rect.as_ptr(), quality.fps(), quality.mbps()) } {
                return;
            }
            let interval = Duration::from_secs_f64(1. / quality.fps() as f64);
            'encode: while !end.load(Ordering::Acquire) && active() {
                let now = Instant::now();
                let n = unsafe { win_frame(buf.as_mut_ptr(), buf.len() as i32) };
                if n < 0 {
                    break;
                }
                if n > 0 {
                    let mut frame = buf[..n as usize].to_vec();
                    loop {
                        match tx.try_send(frame) {
                            Ok(()) => break,
                            Err(TrySendError::Full(bytes))
                                if !end.load(Ordering::Acquire) && active() =>
                            {
                                frame = bytes;
                                thread::sleep(Duration::from_millis(2));
                            }
                            _ => break 'encode,
                        }
                    }
                }
                thread::sleep(interval.saturating_sub(now.elapsed()));
            }
            unsafe { win_video_stop() }
        });
        Ok(Video {
            frames,
            w,
            h,
            stop,
            worker: Some(worker),
        })
    }
}
