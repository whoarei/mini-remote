//! One encoder and a bounded, reference-counted frame history per active view.
//! Subscribers poll independently. No network send occurs under a view lock.
use super::{Backend, Video, VideoBackend};
use anyhow::{bail, ensure, Result};
use mini_core::{
    keyframe, rtc::Network, telemetry::log, Display, Quality, VideoFormat, VideoOptions,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{mpsc::TryRecvError, Arc, Mutex, Weak},
    time::{Duration, Instant},
};

type Views = BTreeMap<u32, Weak<Mutex<Stream>>>;
static VIEWS: Mutex<Views> = Mutex::new(BTreeMap::new());
const HISTORY: usize = 6;

fn encoder_supports_hevc() -> bool {
    #[cfg(unix)]
    return Backend.supports_hevc();
    #[cfg(windows)]
    false
}

// A console encoder is keyed by view ID. Wait for all users of the previous
// geometry to release it, including peers relying on the 500 ms layout poll.
pub(super) fn layout_drained(displays: &[Display]) -> bool {
    VIEWS.lock().unwrap().values().all(|slot| {
        slot.upgrade()
            .is_none_or(|stream| stream.try_lock().is_ok_and(|s| s.displays == displays))
    })
}

struct Viewer {
    hevc: bool,
    options: VideoOptions,
    requested: u32,
    report: Option<(Instant, u32, u32)>,
    network: Option<Network>,
}
struct Stream {
    id: u32,
    displays: Vec<Display>,
    viewers: BTreeMap<u64, Viewer>,
    quality: Quality,
    automatic: bool,
    hevc: bool,
    failed_hevc: bool,
    active: VideoOptions,
    failed: VideoOptions,
    upgrade_since: Option<Instant>,
    video: Option<Video>,
    generation: u64,
    frames: VecDeque<(Arc<Vec<u8>>, bool)>,
    sequence: u64,
    last_frame: Instant,
    #[cfg(unix)]
    last_x11_restart: Option<Instant>,
    tick: Instant,
    rate: Rate,
    bitrate: Bitrate,
    last_refresh: Option<Instant>,
}

// A view has just one encoder. A controller opting out keeps that encoder
// on the selected profile. Never count the same report as two bad samples.
struct Bitrate {
    percent: u32,
    bad: u32,
    good: u32,
    sampled: Option<Instant>,
}
impl Default for Bitrate {
    fn default() -> Self {
        Self {
            percent: 100,
            bad: 0,
            good: 0,
            sampled: None,
        }
    }
}
impl Bitrate {
    fn step(&mut self, viewers: &BTreeMap<u64, Viewer>) -> u32 {
        let mut bad = 0;
        let mut severe = 0;
        let mut fresh = 0;
        let mut latest = self.sampled;
        for viewer in viewers.values() {
            let Some(net) = viewer.network else { continue };
            if !net.adaptive {
                *self = Self::default();
                return 100;
            }
            let Some((at, rtt, _)) = viewer.report else {
                continue;
            };
            if at.elapsed() > Duration::from_secs(3) || self.sampled.is_some_and(|t| at <= t) {
                continue;
            }
            latest = latest.max(Some(at));
            fresh += 1;
            bad += u32::from(net.loss_per_mille >= 10 || rtt >= 150);
            severe += u32::from(net.loss_per_mille >= 40 || rtt >= 450);
        }
        self.sampled = latest;
        if fresh == 0 {
            if viewers.values().all(|v| v.network.is_none()) {
                *self = Self::default();
            }
            return self.percent;
        }
        if bad > 0 {
            self.good = 0;
            self.bad += 1;
            if self.bad >= 2 {
                let n = viewers.len() as u32;
                let floor = if bad * 2 < n { 75 } else { 25 };
                let step = if severe * 2 >= n { 25 } else { 15 };
                self.percent = self.percent.saturating_sub(step).max(floor);
                self.bad = 0;
            }
        } else {
            self.bad = 0;
            self.good += 1;
            if self.good >= 3 {
                self.percent = (self.percent + 10).min(100);
                self.good = 0;
            }
        }
        self.percent
    }
}

#[derive(Default)]
struct Rate {
    fps: u32,
    bad: u32,
    good: u32,
}
impl Rate {
    fn step(&mut self, viewers: &BTreeMap<u64, Viewer>, ceiling: u32) -> u32 {
        let min = viewers
            .values()
            .map(|v| v.requested)
            .min()
            .unwrap_or(15)
            .min(ceiling);
        let max = viewers
            .values()
            .map(|v| v.requested)
            .max()
            .unwrap_or(30)
            .min(ceiling);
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
            automatic: false,
            hevc: false,
            failed_hevc: false,
            active: VideoOptions::default(),
            failed: VideoOptions::default(),
            upgrade_since: None,
            video: None,
            generation: 0,
            frames: VecDeque::new(),
            sequence: 0,
            last_frame: now,
            #[cfg(unix)]
            last_x11_restart: None,
            tick: now,
            rate: Rate::default(),
            bitrate: Bitrate::default(),
            last_refresh: None,
        }
    }
    fn common_options(&self) -> VideoOptions {
        if self.viewers.is_empty() {
            return VideoOptions::default();
        }
        let single = self.id != 0;
        let d = &self.displays[self.id.saturating_sub(1) as usize];
        let native = single
            && !self.failed.native
            && (d.w > 1920 || d.h > 1080)
            && self.viewers.values().all(|v| v.options.native);
        if self.viewers.values().any(|v| v.options.picture.is_some()) {
            // A shared encoder must fit every negotiated ceiling. A legacy
            // subscriber can still restrict Smooth to 15 fps.
            let cap = if !single || self.failed.fps60 { 30 } else { 60 };
            let fps = self
                .viewers
                .values()
                .map(|v| v.options.fps(self.quality))
                .min()
                .unwrap_or(30)
                .min(cap);
            return VideoOptions::picture(native, fps, self.automatic);
        }
        VideoOptions {
            native,
            fps60: single
                && !self.failed.fps60
                && self.quality != Quality::Smooth
                && self.viewers.values().any(|v| v.requested == 60)
                && self.viewers.values().all(|v| v.options.fps60),
            picture: None,
        }
    }
    fn resolved_quality(&self, options: VideoOptions) -> Quality {
        if !self.automatic {
            return self.quality;
        }
        let d = &self.displays[self.id.saturating_sub(1) as usize];
        let (w, h) = options.size(d.w, d.h, self.id == 0);
        Quality::recommended(w, h)
    }
    fn format_for(&self, user: u64, w: u32, h: u32) -> VideoFormat {
        let mut fps = self.active.fps(self.quality);
        // 0.33 validates the old profile ceiling. A lower operating speed is
        // still legal, but its Ready must retain the legacy wire value.
        if self.viewers[&user].options.picture.is_none() && fps < self.quality.fps() {
            fps = self.quality.fps();
        }
        VideoFormat {
            fps,
            mbps: self.quality.target_mbps(w, h),
        }
    }
    fn can_upgrade(&self) -> bool {
        self.active != self.common_options()
            || (!self.hevc
                && !self.failed_hevc
                && self.viewers.values().all(|v| v.hevc)
                && encoder_supports_hevc())
    }
    fn can_fallback(&self) -> bool {
        self.hevc || self.active.fps60 || self.active.native
    }
    fn restart(&mut self) -> Result<()> {
        self.upgrade_since = None;
        self.video = None;
        self.frames.clear();
        self.generation += 1;
        self.bitrate = Bitrate::default();
        self.last_refresh = None;
        self.hevc =
            !self.failed_hevc && self.viewers.values().all(|v| v.hevc) && encoder_supports_hevc();
        self.active = self.common_options();
        self.quality = self.resolved_quality(self.active);
        self.rate = Rate {
            fps: self
                .viewers
                .values()
                .map(|v| v.requested)
                .max()
                .unwrap_or(30)
                .min(self.active.fps(self.quality)),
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
            self.active,
        );
        if self.can_fallback() && result.is_err() {
            return self.fallback("start");
        }
        self.video = Some(result?);
        // A fresh encoder gets its own first-frame budget. A slow final frame
        // from the retired stream must not cause an immediate second fallback.
        self.last_frame = Instant::now();
        log(
            "encoder_start",
            json!({"view":self.id,"users":self.viewers.len(),"hevc":self.hevc,"quality":self.quality,"fps":self.rate.fps}),
        );
        Ok(())
    }
    fn fallback(&mut self, reason: &str) -> Result<()> {
        if self.hevc {
            log("avc_fallback", json!({"view":self.id,"reason":reason}));
            self.failed_hevc = true;
        } else if self.active.fps60 {
            self.failed.fps60 = true;
            log(
                "video_fallback",
                json!({"view":self.id,"reason":reason,"max_fps":30}),
            );
        } else if self.active.native {
            self.failed.native = true;
            log(
                "video_fallback",
                json!({"view":self.id,"reason":reason,"max_height":1080}),
            );
        } else {
            bail!("no compatible video profile");
        }
        self.restart()
    }
    #[cfg(unix)]
    fn can_restart_x11(&self, now: Instant) -> bool {
        // A worker must first have delivered a valid keyframe. Share a
        // single recovery budget across all subscribers and all restarts.
        !self.frames.is_empty()
            && self
                .last_x11_restart
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
    }
    #[cfg(unix)]
    fn x11_timeout(&mut self) -> Result<()> {
        // Only a local read deadline is recoverable. The new worker checks
        // the current login and starts a new Ready/Ack cycle with no history.
        let now = Instant::now();
        ensure!(
            self.can_restart_x11(now) && !super::access::desktop_state().transitioning,
            "X11 capture stalled"
        );
        if self.can_fallback() {
            return self.fallback("X11 timeout");
        }
        self.last_x11_restart = Some(now);
        log("x11_stall_restart", json!({"view":self.id}));
        self.restart()
    }
    fn pump(&mut self) -> Result<()> {
        if self
            .upgrade_since
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.upgrade_since = None;
            if self.can_upgrade() {
                self.restart()?;
            }
        }
        let recoverable = self.can_fallback();
        let v = self
            .video
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("encoder unavailable"))?;
        // X11 closes its private socket on a failed session check. Never
        // retry that as a codec failure, including on the command channel.
        #[cfg(unix)]
        if v.x11_timed_out() {
            return self.x11_timeout();
        }
        #[cfg(unix)]
        let retry_io = recoverable && !v.is_x11();
        #[cfg(windows)]
        let retry_io = recoverable;
        if self.tick.elapsed() >= Duration::from_secs(1) {
            self.tick = Instant::now();
            let previous = self.bitrate.percent;
            let percent = self.bitrate.step(&self.viewers);
            if previous != percent {
                if let Err(e) = v.set_bitrate(percent) {
                    if retry_io {
                        return self.fallback("bitrate");
                    }
                    return Err(e);
                }
                log(
                    "video_bitrate",
                    json!({"view":self.id, "percent":percent,
                    "profile_mbps":self.quality.target_mbps(v.w,v.h), "users":self.viewers.len()}),
                );
            }
            let next = self.rate.step(&self.viewers, self.active.fps(self.quality));
            if next != self.rate.fps {
                if let Err(e) = v.set_fps(next) {
                    if retry_io {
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
        match v.try_frame() {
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
            #[cfg(unix)]
            Err(_) if v.x11_timed_out() => return self.x11_timeout(),
            Err(_) if retry_io => return self.fallback("encoder"),
            Err(_) => bail!("capture disconnected"),
        }
        if recoverable && self.last_frame.elapsed() > Duration::from_secs(2) {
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
        format: VideoFormat,
    },
    Frame(Arc<Vec<u8>>, bool),
    Wait,
}

pub struct Subscription {
    pub ready: mini_core::rtc::wake::FrameReady,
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
        options: VideoOptions,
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
            ready: Default::default(),
            stream,
            user,
            generation: 0,
            next: 0,
            waiting: true,
        };
        {
            let mut s = sub.stream.lock().unwrap();
            ensure!(s.displays == displays, "layout changed");
            if s.viewers.is_empty() {
                s.automatic = options.automatic();
            }
            s.viewers.insert(
                user,
                Viewer {
                    hevc,
                    options,
                    requested: options.fps(quality),
                    report: None,
                    network: None,
                },
            );
            if s.video.is_none() || (s.hevc && !hevc) || s.active != s.common_options() {
                s.restart()?;
            }
            log(
                "subscribe",
                json!({"view":id,"users":s.viewers.len(),"hevc":s.hevc}),
            );
        }
        Ok(sub)
    }
    pub fn change(&mut self, quality: Quality, options: VideoOptions) -> Result<()> {
        let mut s = self.stream.lock().unwrap();
        let member = s.viewers.get_mut(&self.user).unwrap();
        member.requested = options.fps(quality);
        member.options = options;
        let previous = s.quality;
        s.automatic = options.automatic();
        s.quality = quality;
        let selected = s.common_options();
        s.quality = s.resolved_quality(selected);
        if s.quality != previous || s.active != selected {
            s.restart()?;
        }
        self.generation = 0;
        Ok(())
    }
    pub fn feedback(&self, rtt: u32, drops: u32, network: Option<Network>) {
        let mut s = self.stream.lock().unwrap();
        let v = s.viewers.get_mut(&self.user).unwrap();
        if v.report
            .is_none_or(|(at, _, _)| at.elapsed() >= Duration::from_millis(400))
        {
            v.report = Some((Instant::now(), rtt.min(10000), drops.min(10000)));
            v.network = network;
        }
    }
    pub fn refresh(&self) -> Result<()> {
        let mut s = self.stream.lock().unwrap();
        if self.generation == s.generation
            && s.last_refresh
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(300))
        {
            if let Some(video) = s.video.as_mut() {
                video.request_keyframe()?;
                s.last_refresh = Some(Instant::now());
                log("video_refresh", json!({"view":s.id,"hevc":s.hevc}));
            }
        }
        Ok(())
    }
    pub fn fallback(&self) -> Result<()> {
        let mut s = self.stream.lock().unwrap();
        if s.can_fallback() && s.generation == self.generation {
            if s.hevc {
                s.viewers.get_mut(&self.user).unwrap().hevc = false;
            }
            s.fallback("decoder")?;
        }
        Ok(())
    }
    /// Only members still authorized by the desktop transition may call
    /// this. Reopen the user worker once per shared view with the new scope.
    #[cfg(unix)]
    pub fn desktop_changed(&self, locked: bool) -> Result<()> {
        let mut stream = self.stream.lock().unwrap();
        if stream
            .video
            .as_ref()
            .is_some_and(|v| v.needs_new_scope(locked))
        {
            stream.restart()?;
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Result<Update> {
        let mut s = self.stream.lock().unwrap();
        s.pump()?;
        let first = s.sequence - s.frames.len() as u64;
        if self.generation != s.generation {
            self.generation = s.generation;
            // A viewer joining mid-GOP must not wait for the next periodic keyframe.
            // Defer the request until the encoder has actually emitted video.
            self.next = first;
            self.waiting = true;
            let v = s.video.as_ref().unwrap();
            self.ready = v.ready.clone();
            return Ok(Update::Format {
                w: v.w,
                h: v.h,
                hevc: s.hevc,
                quality: s.quality,
                fps: s.rate.fps,
                format: s.format_for(self.user, v.w, v.h),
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
        if self.waiting && !s.frames.is_empty() {
            drop(s);
            self.refresh()?;
        }
        Ok(Update::Wait)
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        let mut s = self.stream.lock().unwrap();
        s.viewers.remove(&self.user);
        if !s.viewers.is_empty() && s.can_upgrade() {
            s.upgrade_since = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn x11_stall_recovery_is_bounded_and_requires_prior_video() {
        let mut stream = Stream::new(1, &[], Quality::High);
        let now = Instant::now();
        assert!(!stream.can_restart_x11(now));
        stream.frames.push_back((Arc::new(vec![1]), true));
        assert!(stream.can_restart_x11(now));
        stream.last_x11_restart = Some(now);
        assert!(!stream.can_restart_x11(now + Duration::from_secs(59)));
        assert!(stream.can_restart_x11(now + Duration::from_secs(60)));
        stream.frames.clear();
        assert!(!stream.can_restart_x11(now + Duration::from_secs(61)));
    }

    #[test]
    fn single_screen_options_need_every_viewer_and_allow_fallback() {
        let d = Display {
            id: 1,
            primary: true,
            x: 0,
            y: 0,
            w: 3840,
            h: 2160,
        };
        let mut s = Stream::new(1, &[d], Quality::Ultra);
        let both = VideoOptions {
            native: true,
            fps60: true,
            picture: None,
        };
        let viewer = |options: VideoOptions| Viewer {
            hevc: true,
            requested: options.fps(Quality::Ultra),
            options,
            report: None,
            network: None,
        };
        s.viewers.insert(1, viewer(both));
        assert_eq!(s.common_options(), both);
        s.viewers.insert(2, viewer(VideoOptions::default()));
        assert_eq!(s.common_options(), VideoOptions::default());
        s.viewers.remove(&2);
        s.failed.fps60 = true;
        assert_eq!(
            s.common_options(),
            VideoOptions {
                native: true,
                fps60: false,
                picture: None,
            }
        );
        s.failed = VideoOptions::default();
        s.quality = Quality::Smooth;
        assert!(!s.common_options().fps60);
        s.id = 0;
        assert_eq!(s.common_options(), VideoOptions::default());
    }
    #[test]
    fn auto_tracks_actual_dimensions_and_honors_shared_or_legacy_limits() {
        let d = Display {
            id: 1,
            x: 0,
            y: 0,
            w: 3840,
            h: 2160,
            primary: true,
        };
        let mut s = Stream::new(1, &[d], Quality::High);
        s.automatic = true;
        let viewer = |options: VideoOptions| Viewer {
            options,
            requested: options.fps(Quality::High),
            report: None,
            network: None,
            hevc: false,
        };
        s.viewers
            .insert(1, viewer(VideoOptions::picture(true, 60, true)));
        let resolve = |s: &mut Stream| {
            s.active = s.common_options();
            s.quality = s.resolved_quality(s.active);
        };
        resolve(&mut s);
        assert_eq!(
            s.format_for(1, 3840, 2160),
            VideoFormat { fps: 60, mbps: 60 }
        );
        s.failed.native = true;
        resolve(&mut s);
        assert_eq!(s.quality, Quality::High);
        s.failed.native = false;
        s.viewers.insert(2, viewer(VideoOptions::default()));
        resolve(&mut s);
        assert_eq!(
            s.format_for(1, 1920, 1080),
            VideoFormat { fps: 30, mbps: 16 }
        );
        s.viewers.get_mut(&1).unwrap().options = VideoOptions::picture(true, 15, true);
        resolve(&mut s);
        assert_eq!(s.format_for(1, 1920, 1080).fps, 15);
        assert_eq!(s.format_for(2, 1920, 1080).fps, 30);
        s.automatic = false;
        s.quality = Quality::Smooth;
        s.viewers.remove(&2);
        s.viewers
            .insert(1, viewer(VideoOptions::picture(true, 60, false)));
        resolve(&mut s);
        assert_eq!(
            s.format_for(1, 3840, 2160),
            VideoFormat { fps: 60, mbps: 4 }
        );
        s.id = 0;
        resolve(&mut s);
        assert_eq!(s.format_for(1, 3840, 1080).fps, 30);
        assert!(!s.active.native);
    }
    #[test]
    fn sixty_fps_has_a_hard_cap_and_can_slow_down() {
        let mut viewers = BTreeMap::new();
        viewers.insert(
            1,
            Viewer {
                options: VideoOptions {
                    fps60: true,
                    native: true,
                    picture: None,
                },
                hevc: false,
                requested: 60,
                report: Some((Instant::now(), 500, 9)),
                network: None,
            },
        );
        let mut rate = Rate {
            fps: 60,
            ..Default::default()
        };
        assert_eq!(rate.step(&viewers, 60), 60);
        rate.fps = rate.step(&viewers, 60);
        assert_eq!(rate.fps, 55);
        // Sustained congestion can reduce the result further than the cap.
        assert_eq!(rate.step(&viewers, 30), 25);
        viewers.get_mut(&1).unwrap().report = None;
        assert_eq!(rate.step(&viewers, 30), 30);
        for _ in 0..9 {
            rate.fps = rate.step(&viewers, 60);
        }
        assert_eq!(rate.fps, 60);
    }
    #[test]
    fn bitrate_requires_new_reports_and_respects_opt_out() {
        let mut rate = Bitrate::default();
        let mut viewers = BTreeMap::new();
        let mut at = Instant::now();
        let mut report = |viewers: &mut BTreeMap<u64, Viewer>, id, adaptive, loss_per_mille| {
            at += Duration::from_micros(1);
            viewers.insert(
                id,
                Viewer {
                    options: VideoOptions::default(),
                    requested: 30,
                    hevc: true,
                    report: Some((at, 8, 0)),
                    network: Some(Network {
                        adaptive,
                        loss_per_mille,
                    }),
                },
            );
        };
        report(&mut viewers, 1, true, 20);
        assert_eq!(rate.step(&viewers), 100);
        assert_eq!(rate.step(&viewers), 100);
        report(&mut viewers, 1, true, 20);
        assert_eq!(rate.step(&viewers), 85);
        for _ in 0..8 {
            report(&mut viewers, 1, true, 50);
            rate.step(&viewers);
        }
        assert_eq!(rate.percent, 25);
        for _ in 0..3 {
            report(&mut viewers, 1, true, 0);
            rate.step(&viewers);
        }
        assert_eq!(rate.percent, 35);
        report(&mut viewers, 2, false, 0);
        assert_eq!(rate.step(&viewers), 100);
        report(&mut viewers, 2, true, 0);
        report(&mut viewers, 3, true, 0);
        for _ in 0..8 {
            report(&mut viewers, 1, true, 80);
            rate.step(&viewers);
        }
        assert_eq!(rate.percent, 75);
    }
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
                    options: VideoOptions::default(),
                    requested,
                    report: Some((Instant::now(), rtt, 0)),
                    network: None,
                },
            );
        }
        assert_eq!(rate.step(&users, 30), 30);
        for _ in 0..5 {
            rate.fps = rate.step(&users, 30);
        }
        assert_eq!(rate.fps, 22);
        for v in users.values_mut() {
            v.report = Some((Instant::now(), 600, 0));
        }
        for _ in 0..5 {
            rate.fps = rate.step(&users, 30);
        }
        assert_eq!(rate.fps, 10);
        for v in users.values_mut() {
            v.report = Some((Instant::now(), 10, 0));
        }
        for _ in 0..3 {
            rate.fps = rate.step(&users, 30);
        }
        assert_eq!(rate.fps, 13);
        for v in users.values_mut() {
            v.requested = 30;
            v.report = Some((Instant::now(), 200, 0));
        }
        rate.fps = 30;
        for _ in 0..4 {
            rate.fps = rate.step(&users, 30);
        }
        assert_eq!(rate.fps, 25);
    }
}
