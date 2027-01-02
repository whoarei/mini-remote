use anyhow::Result;
use mini_core::{desktop::config_dir, telemetry::log, Display, Quality, VideoOptions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::ErrorKind, net::Ipv4Addr, path::Path};

pub const AUTO: i32 = 4;
const MAX_PROFILES: usize = 128;

// Same 14 words as desktop::Preferences. Quality 4 is a local choice, never a wire profile.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
#[repr(C)]
pub struct Preferences {
    pub width: i32,
    pub height: i32,
    pub maximized: i32,
    pub zoom_permille: i32,
    pub sharpness: i32,
    pub pinned: i32,
    pub quality: i32,
    pub volume: i32,
    pub x: i32,
    pub y: i32,
    pub native_video: i32,
    pub frame_rate: i32,
    pub mouse_delay: i32,
    pub zoom_shortcuts: i32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            width: 1120,
            height: 680,
            maximized: 0,
            zoom_permille: 0,
            sharpness: 2,
            pinned: 0,
            quality: AUTO,
            volume: 70,
            x: i32::MIN,
            y: i32::MIN,
            native_video: 1,
            frame_rate: 60,
            mouse_delay: 300,
            zoom_shortcuts: 1,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct DeviceProfile {
    #[serde(default = "default_delay")]
    mouse_delay: i32,
    #[serde(default = "default_zoom_shortcuts")]
    zoom_shortcuts: i32,
    zoom_permille: i32,
    sharpness: i32,
    quality: i32,
    native_video: i32,
    frame_rate: i32,
    used: u64,
}
fn default_delay() -> i32 {
    300
}
fn default_zoom_shortcuts() -> i32 {
    1
}
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    #[serde(flatten)]
    window: Preferences,
    #[serde(default)]
    devices: BTreeMap<String, DeviceProfile>,
}

impl Saved {
    fn read(dir: &Path) -> Result<Self> {
        let path = dir.join("viewer.json");
        if let Some(v) = mini_core::storage::read_file(&path) {
            if let Ok(s) = serde_json::from_value(v) {
                return Ok(s);
            }
        }
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    // A pre-0.34 viewer.json has window geometry and global video settings but
    // no information about which peer used them. Do not copy these to every PC.
    fn for_device(&self, key: &str) -> Preferences {
        let base = self.window;
        let mut p = Preferences {
            width: base.width,
            height: base.height,
            x: base.x,
            y: base.y,
            maximized: base.maximized,
            pinned: base.pinned,
            volume: base.volume,
            ..Preferences::default()
        };
        if let Some(d) = self.devices.get(key) {
            p.mouse_delay = d.mouse_delay;
            p.zoom_shortcuts = d.zoom_shortcuts;
            p.zoom_permille = d.zoom_permille;
            p.sharpness = d.sharpness;
            p.quality = d.quality;
            p.native_video = d.native_video;
            p.frame_rate = d.frame_rate;
        }
        p.validated()
    }
}

pub fn device_key(peer: Option<&str>, binding: &str, ip: Ipv4Addr) -> String {
    // Identity survives DHCP. A binding is the next best stable label for an
    // older host. The IP fallback is a display preference, never a grant.
    let label = if let Some(id) = peer.filter(|p| !p.is_empty()) {
        format!("device/{id}")
    } else if !binding.is_empty() {
        format!("binding/{binding}")
    } else {
        format!("address/{ip}")
    };
    format!("{:x}", Sha256::digest(label.as_bytes()))
}

impl Preferences {
    pub fn options(self) -> VideoOptions {
        VideoOptions::picture(
            self.native_video == 1,
            self.frame_rate as u32,
            self.quality == AUTO,
        )
    }
    pub fn profile(self, list: &[Display], id: u32, native: bool) -> Quality {
        let manual = Quality::ALL
            .get(self.quality as usize)
            .copied()
            .unwrap_or_default();
        self.options().selected(manual, list, id, native)
    }
    fn validated(mut self) -> Self {
        let initial = Self::default();
        if !matches!(self.mouse_delay, -1 | 0 | 300 | 500) {
            self.mouse_delay = initial.mouse_delay;
        }
        self.zoom_shortcuts = i32::from(self.zoom_shortcuts != 0);
        if !(552..=16384).contains(&self.width) {
            self.width = initial.width
        }
        if !(310..=16384).contains(&self.height) {
            self.height = initial.height
        }
        if !(100..=4000).contains(&self.zoom_permille) {
            self.zoom_permille = 0
        }
        if !(0..=3).contains(&self.sharpness) {
            self.sharpness = initial.sharpness
        }
        self.maximized = i32::from(self.maximized == 1);
        self.pinned = i32::from(self.pinned == 1);
        if !(0..=AUTO).contains(&self.quality) {
            self.quality = AUTO
        }
        if !matches!(self.native_video, 0 | 1) {
            self.native_video = initial.native_video
        }
        if !matches!(self.frame_rate, 15 | 30 | 60) {
            self.frame_rate = initial.frame_rate
        }
        self.volume = self.volume.clamp(0, 100);
        self
    }
    pub fn load(key: &str) -> Self {
        config_dir()
            .and_then(|dir| Saved::read(&dir))
            .map(|s| s.for_device(key))
            .unwrap_or_else(|_| {
                log("viewer_settings_error", json!({"action":"load"}));
                Self::default()
            })
    }
    pub fn save(self, key: &str) -> Result<()> {
        self.save_to(&config_dir()?, key)
    }
    fn save_to(self, dir: &Path, key: &str) -> Result<()> {
        fs::create_dir_all(dir)?;
        // Concurrent viewer processes can exit together. Merge under a file lock.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("viewer.lock"))?;
        lock.lock()?;
        let mut saved = Saved::read(dir)?;
        let p = self.validated();
        saved.window = p;
        let used = saved
            .devices
            .values()
            .map(|d| d.used)
            .max()
            .unwrap_or_default()
            .saturating_add(1);
        saved.devices.insert(
            key.to_owned(),
            DeviceProfile {
                mouse_delay: p.mouse_delay,
                zoom_shortcuts: p.zoom_shortcuts,
                zoom_permille: p.zoom_permille,
                sharpness: p.sharpness,
                quality: p.quality,
                native_video: p.native_video,
                frame_rate: p.frame_rate,
                used,
            },
        );
        while saved.devices.len() > MAX_PROFILES {
            let oldest = saved
                .devices
                .iter()
                .min_by_key(|(_, d)| d.used)
                .unwrap()
                .0
                .clone();
            saved.devices.remove(&oldest);
        }
        let temp = dir.join(format!("viewer.{}.tmp", std::process::id()));
        fs::write(&temp, serde_json::to_vec_pretty(&saved)?)?;
        fs::rename(temp, dir.join("viewer.json"))?;
        let _ = mini_core::storage::mirror(&dir.join("viewer.json"));
        Ok(())
    }
}

/// Merge rapid changes without blocking the media/heartbeat loop. Delay a
/// second request while the previous format is still awaiting its first frame.
#[derive(Default)]
pub struct Edits(Option<(std::time::Instant, Preferences)>);
impl Edits {
    pub fn record(
        &mut self,
        base: Preferences,
        native: i32,
        fps: i32,
        quality: i32,
        now: std::time::Instant,
    ) {
        if matches!(native, 0 | 1) && matches!(fps, 15 | 30 | 60) && (0..=AUTO).contains(&quality) {
            self.0 = Some((
                now,
                Preferences {
                    native_video: native,
                    frame_rate: fps,
                    quality,
                    ..base
                },
            ));
        }
    }
    pub fn take_if_due(&mut self, now: std::time::Instant, switch: bool) -> Option<Preferences> {
        let (at, _) = self.0?;
        if switch || now.duration_since(at) >= std::time::Duration::from_millis(250) {
            self.0.take().map(|(_, p)| p)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_coalesce_and_invalid_choices_are_ignored() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let p = Preferences::default();
        let mut edits = Edits::default();
        edits.record(p, 0, 60, 4, now);
        edits.record(p, 0, 15, 2, now + Duration::from_millis(140));
        edits.record(p, 0, 150, 2, now + Duration::from_millis(200));
        assert!(edits
            .take_if_due(now + Duration::from_millis(280), false)
            .is_none());
        let q = edits
            .take_if_due(now + Duration::from_millis(395), false)
            .unwrap();
        assert_eq!((q.quality, q.frame_rate, q.native_video), (2, 15, 0));
        assert!(edits.take_if_due(now, true).is_none());
    }
    #[test]
    fn video_defaults_and_legacy_window() {
        let s:Saved=serde_json::from_value(json!({"width":920,"volume":0,"zoom_permille":1500,"quality":2,"fps60":0,"native_video":0})).unwrap();
        let p = s.for_device("A");
        assert_eq!(
            p,
            Preferences {
                volume: 0,
                width: 920,
                ..Default::default()
            }
        );
        assert_eq!(p.options(), VideoOptions::picture(true, 60, true));
        assert_eq!(std::mem::size_of::<Preferences>(), 56);
        let previous: Saved = serde_json::from_value(json!({"devices":{"A":{
            "zoom_permille":1500,"sharpness":2,"quality":4,"native_video":1,"frame_rate":60,"used":1
        }}}))
        .unwrap();
        assert_eq!(previous.for_device("A").zoom_shortcuts, 1);
        assert_eq!(previous.for_device("A").zoom_permille, 1500);
        let d = [Display {
            id: 1,
            x: 0,
            y: 0,
            w: 2880,
            h: 1800,
            primary: true,
        }];
        assert_eq!(p.profile(&d, 1, true), Quality::Ultra);
        assert_eq!(p.profile(&d, 1, false), Quality::High);
        let bad = Preferences {
            quality: 99,
            sharpness: 4,
            width: 0,
            frame_rate: 25,
            native_video: -1,
            zoom_permille: -1,
            ..p
        };
        assert_eq!(
            bad.validated(),
            Preferences {
                volume: 0,
                ..Default::default()
            }
        );
    }

    #[test]
    fn picture_and_zoom_are_per_device_even_with_concurrent_writers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let a = device_key(Some("alpha"), "", [10, 1, 1, 2].into());
        let b = device_key(Some("beta"), "", [10, 1, 1, 2].into());
        assert_ne!(a, b);
        assert_eq!(a, device_key(Some("alpha"), "", [10, 2, 3, 4].into()));
        let one = Preferences {
            mouse_delay: -1,
            zoom_shortcuts: 0,
            native_video: 0,
            zoom_permille: 1000,
            quality: 1,
            frame_rate: 15,
            ..Default::default()
        };
        let two = Preferences {
            mouse_delay: 500,
            quality: 3,
            frame_rate: 30,
            ..Default::default()
        };
        std::thread::scope(|scope| {
            scope.spawn(|| one.save_to(dir, &a).unwrap());
            scope.spawn(|| two.save_to(dir, &b).unwrap());
        });
        let s = Saved::read(dir).unwrap();
        assert_eq!(s.for_device(&a), one);
        assert_eq!(s.for_device(&b), two);
        assert_eq!(s.for_device("new"), Preferences::default());
        assert_eq!(one.profile(&[], 1, true), Quality::Standard);
    }
}
