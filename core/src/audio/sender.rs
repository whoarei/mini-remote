use super::{codec::Encoder, config, devices, mr_audio_read, Device, Settings, Stream};
use crate::{rtc::Peer, Msg};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

// Keep OS endpoint IDs local. Only opaque handles from the current allowlist can be selected.
fn key(id: &str) -> String {
    hex::encode(&Sha256::digest(id.as_bytes())[..16])
}
impl Settings {
    fn allowed(&self, d: &Device) -> bool {
        self.config.enabled && self.config.allowed.contains(&d.id)
    }
    fn shared(&self) -> Vec<Device> {
        self.devices
            .iter()
            .filter(|d| self.allowed(d))
            .take(16)
            .map(|d| Device {
                id: key(&d.id),
                name: d.name.clone(),
            })
            .collect()
    }
    fn route(&self, display: u32, mode: &str) -> Result<&Device, &'static str> {
        if !self.config.enabled {
            return Err("被控端未开启声音共享");
        }
        let follow = mode == "follow";
        let id = if follow {
            self.config
                .mapping
                .get(&display)
                .map_or("default", String::as_str)
        } else {
            mode
        };
        let d = if id == "default" {
            self.devices.first()
        } else if follow {
            self.devices.iter().find(|d| d.id == id)
        } else {
            self.devices
                .iter()
                .filter(|d| self.allowed(d))
                .take(16)
                .find(|d| key(&d.id) == id)
        };
        d.filter(|d| self.allowed(d)).ok_or("音源未共享或已离线")
    }
}

type Catalog = Mutex<Arc<Settings>>;
fn catalog() -> Arc<Catalog> {
    static CURRENT: Mutex<Weak<Catalog>> = Mutex::new(Weak::new());
    let mut slot = CURRENT.lock().unwrap();
    if let Some(existing) = slot.upgrade() {
        return existing;
    }
    let state = Arc::new(Mutex::new(Arc::new(Settings::default())));
    *slot = Arc::downgrade(&state);
    let weak = slot.clone();
    // Enumerating a disconnected sound server may take seconds. Never block a session thread.
    thread::spawn(move || {
        let mut scan = Instant::now();
        let mut snapshot = Settings::default();
        while weak.strong_count() > 0 {
            let cfg = config();
            let changed = cfg != snapshot.config;
            if changed {
                snapshot.config = cfg;
                snapshot.devices.clear();
                if let Some(c) = weak.upgrade() {
                    *c.lock().unwrap() = Arc::new(snapshot.clone());
                }
            }
            if snapshot.config.enabled && (changed || Instant::now() >= scan) {
                let list = devices();
                scan = Instant::now() + Duration::from_secs(2);
                if list != snapshot.devices && config() == snapshot.config {
                    snapshot.devices = list;
                    if let Some(c) = weak.upgrade() {
                        *c.lock().unwrap() = Arc::new(snapshot.clone());
                    }
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
    });
    state
}
#[derive(Default)]
struct Feed {
    frames: VecDeque<(u32, Vec<u8>)>,
    failed: bool,
    seq: u32,
}
type Shared = Arc<Mutex<Feed>>;
fn capture(id: &str, feed: &Weak<Mutex<Feed>>) -> Option<()> {
    let mut encoder = Encoder::new()?;
    let input = Stream::open(Some(id))?;
    let mut pcm = [0; 1920];
    while feed.strong_count() > 0 {
        match unsafe { mr_audio_read(input.0, pcm.as_mut_ptr()) } {
            1 => {
                let data = encoder.encode(&pcm)?;
                let feed = feed.upgrade()?;
                let mut f = feed.lock().unwrap();
                f.seq = f.seq.wrapping_add(1);
                let seq = f.seq;
                f.failed = false;
                if f.frames.len() >= 4 {
                    f.frames.pop_front();
                }
                f.frames.push_back((seq, data));
            }
            0 => thread::sleep(Duration::from_millis(3)),
            _ => return None,
        }
    }
    Some(())
}
fn subscribe(id: &str) -> Shared {
    static FEEDS: LazyLock<Mutex<HashMap<String, Weak<Mutex<Feed>>>>> =
        LazyLock::new(Mutex::default);
    let mut feeds = FEEDS.lock().unwrap();
    if let Some(old) = feeds.get(id).and_then(Weak::upgrade) {
        return old;
    }
    feeds.retain(|_, f| f.strong_count() > 0);
    let feed = Shared::default();
    let weak = Arc::downgrade(&feed);
    feeds.insert(id.to_owned(), weak.clone());
    let id = id.to_owned();
    thread::spawn(move || {
        while weak.strong_count() > 0 {
            capture(&id, &weak);
            if let Some(feed) = weak.upgrade() {
                let mut f = feed.lock().unwrap();
                f.frames.clear();
                f.failed = true;
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
    feed
}

pub struct Sender {
    catalog: Arc<Catalog>,
    settings: Arc<Settings>,
    selected: u32,
    mode: String,
    listen: bool,
    source: Option<String>,
    feed: Option<Shared>,
    last: u32,
    epoch: u32,
    dirty: bool,
    failed: bool,
    next_update: Instant,
}
impl Default for Sender {
    fn default() -> Self {
        Self {
            catalog: catalog(),
            settings: Arc::default(),
            selected: 0,
            mode: "follow".into(),
            listen: false,
            source: None,
            feed: None,
            last: 0,
            epoch: 0,
            dirty: true,
            failed: false,
            next_update: Instant::now(),
        }
    }
}
impl Sender {
    /// Drop the capture subscription without forgetting the viewer's choice.
    pub fn pause(&mut self) {
        if self.feed.take().is_some() {
            self.source = None;
            self.dirty = true;
        }
    }

    pub fn select(&mut self, mode: String, volume: u8) {
        if mode.len() <= 32 && (self.mode != mode || self.listen != (volume > 0)) {
            self.mode = mode;
            self.listen = volume > 0;
            self.dirty = true;
        }
    }
    pub fn pump(&mut self, peer: &Peer, selected: u32) {
        self.emit(
            selected,
            |msg| peer.send(&msg).is_ok(),
            |packet| peer.send_audio(&packet),
        )
    }

    // Capture and device selection always run under the interactive account.
    pub fn emit(
        &mut self,
        selected: u32,
        mut state: impl FnMut(Msg) -> bool,
        mut send: impl FnMut(Vec<u8>),
    ) {
        let settings = self.catalog.lock().unwrap().clone();
        if self.selected != selected || !Arc::ptr_eq(&settings, &self.settings) {
            self.settings = settings;
            self.selected = selected;
            self.dirty = true;
        }
        if self.dirty {
            if Instant::now() < self.next_update {
                return;
            }
            self.next_update = Instant::now() + Duration::from_millis(60);
            let route = self.settings.route(selected, &self.mode);
            let id = route
                .ok()
                .filter(|_| self.listen && selected != 0)
                .map(|d| d.id.clone());
            if self.source != id {
                self.feed = id.as_deref().map(subscribe);
                self.last = self.feed.as_ref().map_or(0, |f| f.lock().unwrap().seq);
                self.source = id;
                self.epoch = self.epoch.wrapping_add(1);
                self.failed = false;
            }
            let current = if self.failed {
                "音源暂不可用"
            } else {
                route.map_or_else(|e| e, |d| &d.name)
            };
            let msg = Msg::AudioState {
                devices: self.settings.shared(),
                current: current.to_owned(),
                epoch: self.epoch,
            };
            self.dirty = !state(msg);
            if self.dirty {
                return;
            }
        }
        let Some(feed) = &self.feed else { return };
        let mut packets = Vec::new();
        {
            let f = feed.lock().unwrap();
            if f.failed != self.failed {
                self.dirty = true;
                self.failed = f.failed;
                return;
            }
            for (seq, data) in &f.frames {
                if (*seq).wrapping_sub(self.last) as i32 <= 0 {
                    continue;
                }
                self.last = *seq;
                let mut packet = Vec::with_capacity(data.len() + 8);
                packet.extend_from_slice(&self.epoch.to_le_bytes());
                packet.extend_from_slice(&seq.to_le_bytes());
                packet.extend_from_slice(data);
                packets.push(packet);
            }
        }
        for packet in packets {
            send(packet)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_mapping_default_manual_and_revocation() {
        let mut s = Settings::default();
        for id in ["a", "b", "private"] {
            s.devices.push(Device {
                id: id.into(),
                name: id.into(),
            });
        }
        s.config.allowed = vec!["a".into(), "b".into()];
        s.config.mapping.insert(2, "b".into());
        assert!(s.route(2, "follow").is_err());
        s.config.enabled = true;
        assert_eq!(s.route(1, "follow").unwrap().id, "a");
        assert_eq!(s.route(2, "follow").unwrap().id, "b");
        assert_eq!(s.route(2, "default").unwrap().id, "a");
        assert_eq!(s.route(1, &key("b")).unwrap().id, "b");
        assert!(s.route(1, &key("private")).is_err());
        assert!(!s.shared().iter().any(|d| d.name == "private"));
        s.config.allowed.pop();
        assert!(s.route(2, "follow").is_err());
        assert!(s.route(1, &key("b")).is_err());
        s.devices.remove(0);
        assert!(s.route(1, "default").is_err());
    }
}
