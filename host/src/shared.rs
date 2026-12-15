//! One encoder and a bounded, reference-counted frame history per active view.
//! Subscribers poll independently. No network send occurs under a view lock.
use super::{Backend, Video, VideoBackend};
use anyhow::{bail, ensure, Result};
use mini_core::{keyframe, telemetry::log, Display, Quality};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{mpsc::TryRecvError, Arc, Mutex, Weak},
    time::{Duration, Instant},
};

type Views = BTreeMap<u32, Weak<Mutex<Stream>>>;
static VIEWS: Mutex<Views> = Mutex::new(BTreeMap::new());
const HISTORY: usize = 6;

struct Viewer {
    hevc: bool,
    requested: u32,
    report: Option<(Instant, u32, u32)>,
}
struct Stream {
    id: u32,
    displays: Vec<Display>,
    viewers: BTreeMap<u64, Viewer>,
    quality: Quality,
    hevc: bool,
    failed_hevc: bool,
    upgrade_since: Option<Instant>,
    video: Option<Video>,
    generation: u64,
    frames: VecDeque<(Arc<Vec<u8>>, bool)>,
    sequence: u64,
    last_frame: Instant,
    tick: Instant,
    rate: Rate,
}

#[derive(Default)]
struct Rate {
    fps: u32,
    bad: u32,
    good: u32,
}
impl Rate {
    fn step(&mut self, viewers: &BTreeMap<u64, Viewer>) -> u32 {
        let min = viewers.values().map(|v| v.requested).min().unwrap_or(15);
        let max = viewers.values().map(|v| v.requested).max().unwrap_or(30);
        let mut bad = 0;
        let mut severe = 0;
        for v in viewers.values() {
            if let Some((at, rtt, drops)) = v.report {
                if at.elapsed() > Duration::from_secs(3) {
                    continue;
                }
                bad += u32::from(rtt >= 150 || drops > 0);
                severe += u32::from(rtt >= 450 || drops >= 8);
            }
        }
        let n = viewers.len() as u32;
        let mut fps = self.fps.min(max);
        if bad > 0 {
            self.good = 0;
            self.bad += 1;
            if self.bad >= 2 {
                let floor = if severe * 2 >= n {
                    10
                } else if min == max && bad * 2 >= n && self.bad >= 4 {
                    // Equal requests leave no headroom during persistent congestion.
                    min.min(15)
                } else {
                    min
                };
                // A minority of slow peers can trim the rate, but cannot pin it to the floor.
                let target = max - ((max - floor) * bad).div_ceil(n);
                if fps > target {
                    fps = fps.saturating_sub(5).max(target);
                }
            }
        } else {
            self.bad = 0;
            self.good += 1;
            if self.good >= 3 {
                fps = (fps + 3).min(max);
                self.good = 0;
            }
        }
        fps
    }
}

impl Stream {
    fn new(id: u32, displays: &[Display], quality: Quality) -> Self {
        let now = Instant::now();
        Self {
            id,
            displays: displays.to_vec(),
            viewers: BTreeMap::new(),
            quality,
            hevc: false,
            failed_hevc: false,
            upgrade_since: None,
            video: None,
            generation: 0,
            frames: VecDeque::new(),
            sequence: 0,
            last_frame: now,
            tick: now,
            rate: Rate::default(),
        }
    }
    fn restart(&mut self) -> Result<()> {
        self.upgrade_since = None;
        self.video = None;
        self.frames.clear();
        self.generation += 1;
        self.hevc = cfg!(unix) && !self.failed_hevc && self.viewers.values().all(|v| v.hevc);
        self.rate = Rate {
            fps: self
                .viewers
                .values()
                .map(|v| v.requested)
                .max()
                .unwrap_or(30),
            ..Default::default()
        };
        self.tick = Instant::now();
        self.last_frame = self.tick;
        let result = Backend.start(
            &self.displays,
            self.id,
            self.quality,
            self.hevc,
            self.rate.fps,
        );
        if self.hevc && result.is_err() {
            return self.fallback("start");
        }
        self.video = Some(result?);
        log(
            "encoder_start",
            json!({"view":self.id,"users":self.viewers.len(),"hevc":self.hevc,"quality":self.quality,"fps":self.rate.fps}),
        );
        Ok(())
    }
    fn fallback(&mut self, reason: &str) -> Result<()> {
        log("avc_fallback", json!({"view":self.id,"reason":reason}));
        self.failed_hevc = true;
        self.restart()
    }
    fn pump(&mut self) -> Result<()> {
        if self
            .upgrade_since
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.upgrade_since = None;
            if self.viewers.values().all(|v| v.hevc) {
                self.restart()?;
            }
        }
        let v = self
            .video
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("encoder unavailable"))?;
        if self.tick.elapsed() >= Duration::from_secs(1) {
            self.tick = Instant::now();
            let next = self.rate.step(&self.viewers);
            if next != self.rate.fps {
                if let Err(e) = v.set_fps(next) {
                    if self.hevc {
                        return self.fallback("rate");
                    }
                    return Err(e);
                }
                log(
                    "frame_rate",
                    json!({"view":self.id,"users":self.viewers.len(),"fps":next,"previous":self.rate.fps,"congested":self.rate.bad>0}),
                );
                self.rate.fps = next;
            }
        }
        match v.frames.try_recv() {
            Ok(bytes) => {
                let key = keyframe(&bytes, self.hevc);
                if key || !self.frames.is_empty() {
                    if self.frames.len() == HISTORY {
                        self.frames.pop_front();
                    }
                    self.frames.push_back((Arc::new(bytes), key));
                    self.sequence += 1;
                    self.last_frame = Instant::now();
                }
            }
            Err(TryRecvError::Empty) => (),
            Err(_) if self.hevc => return self.fallback("encoder"),
            Err(_) => bail!("capture disconnected"),
        }
        if self.hevc && self.last_frame.elapsed() > Duration::from_secs(2) {
            return self.fallback("no video");
        }
        Ok(())
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        log("encoder_stop", json!({"view":self.id}));
    }
}

pub enum Update {
    Format {
        w: u32,
        h: u32,
        hevc: bool,
        quality: Quality,
        fps: u32,
    },
    Frame(Arc<Vec<u8>>, bool),
    Wait,
}

pub struct Subscription {
    stream: Arc<Mutex<Stream>>,
    user: u64,
    generation: u64,
    next: u64,
    waiting: bool,
}
impl Subscription {
    pub fn join(
        displays: &[Display],
        id: u32,
        user: u64,
        quality: Quality,
        hevc: bool,
    ) -> Result<Self> {
        let stream = {
            let mut registry = VIEWS.lock().unwrap();
            let slot = registry.entry(id).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let stream = Arc::new(Mutex::new(Stream::new(id, displays, quality)));
                *slot = Arc::downgrade(&stream);
                stream
            })
        };
        let sub = Self {
            stream,
            user,
            generation: 0,
            next: 0,
            waiting: true,
        };
        {
            let mut s = sub.stream.lock().unwrap();
            ensure!(s.displays == displays, "layout changed");
            s.viewers.insert(
                user,
                Viewer {
                    hevc,
                    requested: quality.fps(),
                    report: None,
                },
            );
            if s.video.is_none() || (s.hevc && !hevc) {
                s.restart()?;
            }
            log(
                "subscribe",
                json!({"view":id,"users":s.viewers.len(),"hevc":s.hevc}),
            );
        }
        Ok(sub)
    }
    pub fn change(&mut self, quality: Quality) -> Result<()> {
        let mut s = self.stream.lock().unwrap();
        s.viewers.get_mut(&self.user).unwrap().requested = quality.fps();
        if quality != s.quality {
            s.quality = quality;
            s.restart()?;
        }
        self.generation = 0;
        Ok(())
    }
    pub fn feedback(&self, rtt: u32, drops: u32) {
        let mut s = self.stream.lock().unwrap();
        let v = s.viewers.get_mut(&self.user).unwrap();
        if v.report
            .is_none_or(|(at, _, _)| at.elapsed() >= Duration::from_millis(400))
        {
            v.report = Some((Instant::now(), rtt.min(10000), drops.min(10000)));
        }
    }
    pub fn fallback(&self) -> Result<()> {
        let mut s = self.stream.lock().unwrap();
        if s.hevc && s.generation == self.generation {
            s.viewers.get_mut(&self.user).unwrap().hevc = false;
            s.fallback("decoder")?;
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Result<Update> {
        let mut s = self.stream.lock().unwrap();
        s.pump()?;
        let first = s.sequence - s.frames.len() as u64;
        if self.generation != s.generation {
            self.generation = s.generation;
            self.next = first;
            self.waiting = true;
            let v = s.video.as_ref().unwrap();
            return Ok(Update::Format {
                w: v.w,
                h: v.h,
                hevc: s.hevc,
                quality: s.quality,
                fps: s.rate.fps,
            });
        }
        if self.next < first {
            self.waiting = true;
            self.next = first;
        }
        while self.next < s.sequence {
            let (bytes, key) = &s.frames[(self.next - first) as usize];
            self.next += 1;
            if self.waiting && !key {
                continue;
            }
            self.waiting = false;
            return Ok(Update::Frame(bytes.clone(), s.hevc));
        }
        Ok(Update::Wait)
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        let mut s = self.stream.lock().unwrap();
        s.viewers.remove(&self.user);
        if !s.viewers.is_empty()
            && !s.hevc
            && cfg!(unix)
            && !s.failed_hevc
            && s.viewers.values().all(|v| v.hevc)
        {
            s.upgrade_since = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rate_follows_persistent_congestion_and_recovers_slowly() {
        let mut rate = Rate {
            fps: 30,
            ..Default::default()
        };
        let mut users = BTreeMap::new();
        for (id, requested, rtt) in [(1, 15, 200), (2, 30, 10)] {
            users.insert(
                id,
                Viewer {
                    hevc: false,
                    requested,
                    report: Some((Instant::now(), rtt, 0)),
                },
            );
        }
        assert_eq!(rate.step(&users), 30);
        for _ in 0..5 {
            rate.fps = rate.step(&users);
        }
        assert_eq!(rate.fps, 22);
        for v in users.values_mut() {
            v.report = Some((Instant::now(), 600, 0));
        }
        for _ in 0..5 {
            rate.fps = rate.step(&users);
        }
        assert_eq!(rate.fps, 10);
        for v in users.values_mut() {
            v.report = Some((Instant::now(), 10, 0));
        }
        for _ in 0..3 {
            rate.fps = rate.step(&users);
        }
        assert_eq!(rate.fps, 13);
        for v in users.values_mut() {
            v.requested = 30;
            v.report = Some((Instant::now(), 200, 0));
        }
        rate.fps = 30;
        for _ in 0..4 {
            rate.fps = rate.step(&users);
        }
        assert_eq!(rate.fps, 25);
    }
}
