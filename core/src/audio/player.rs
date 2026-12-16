use super::{codec::Decoder, mr_audio_write, Device, Stream};
use crate::{rtc::Peer, Msg};
use std::{
    sync::{Arc, Mutex, Weak},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Buffer {
    packets: Vec<(u32, Vec<u8>)>,
    expected: Option<u32>,
    volume: u8,
}
impl Buffer {
    fn push(&mut self, seq: u32, bytes: &[u8]) {
        if let Some(next) = self.expected {
            let delta = seq.wrapping_sub(next) as i32;
            if delta < 0 {
                return;
            }
            if delta > 6 {
                self.expected = None;
                self.packets.clear();
            }
        }
        if self.packets.iter().any(|(n, _)| *n == seq) {
            return;
        }
        if self.packets.len() >= 6
            || self
                .packets
                .first()
                .is_some_and(|(first, _)| (seq.wrapping_sub(*first) as i32).unsigned_abs() > 6)
        {
            self.packets.clear();
            self.expected = None
        }
        self.packets.push((seq, bytes.to_vec()));
    }
    fn pop(&mut self) -> Option<Vec<u8>> {
        if self.packets.is_empty() {
            self.expected = None;
            return None;
        }
        let seq = if let Some(next) = self.expected {
            next
        } else {
            if self.packets.len() < 2 {
                return None;
            }
            let first = self.packets[0].0;
            self.packets
                .iter()
                .map(|p| p.0)
                .min_by_key(|seq| seq.wrapping_sub(first) as i32)?
        };
        self.expected = Some(seq.wrapping_add(1));
        // An empty payload requests one missing frame from Opus PLC.
        Some(
            self.packets
                .iter()
                .position(|p| p.0 == seq)
                .map(|i| self.packets.swap_remove(i).1)
                .unwrap_or_default(),
        )
    }
}
fn playback(weak: Weak<Mutex<Buffer>>) -> Option<()> {
    let mut decoder = Decoder::new()?;
    let output = Stream::open(None)?;
    let mut next = Instant::now();
    while weak.strong_count() > 0 {
        if Instant::now() < next {
            thread::sleep(next - Instant::now());
        }
        let packet = weak.upgrade()?.lock().unwrap().pop();
        let Some(data) = packet else {
            thread::sleep(Duration::from_millis(3));
            next = Instant::now();
            continue;
        };
        let mut pcm = decoder.decode(&data);
        let volume = weak.upgrade()?.lock().unwrap().volume;
        for n in &mut pcm {
            *n = (i32::from(*n) * i32::from(volume) / 100) as i16;
        }
        next += Duration::from_millis(20);
        if next < Instant::now() {
            next = Instant::now()
        }
        loop {
            if weak.strong_count() == 0 {
                return None;
            }
            match unsafe { mr_audio_write(output.0, pcm.as_ptr()) } {
                1 => break,
                0 if Instant::now() < next => thread::sleep(Duration::from_millis(2)),
                0 => break,
                _ => return None,
            }
        }
    }
    Some(())
}
fn worker(volume: u8) -> Arc<Mutex<Buffer>> {
    let queue = Arc::new(Mutex::new(Buffer {
        volume,
        ..Default::default()
    }));
    let weak = Arc::downgrade(&queue);
    thread::spawn(move || {
        while weak.strong_count() > 0 {
            playback(weak.clone());
            if weak.strong_count() > 0 {
                thread::sleep(Duration::from_secs(1))
            }
        }
    });
    queue
}
pub struct Player {
    pub devices: Vec<Device>,
    pub current: String,
    pub mode: String,
    pub volume: u8,
    pub supported: bool,
    epoch: u32,
    dirty: bool,
    queue: Option<Arc<Mutex<Buffer>>>,
}
impl Default for Player {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            current: "对方未提供声音".into(),
            mode: "follow".into(),
            volume: 70,
            supported: false,
            epoch: 0,
            dirty: true,
            queue: None,
        }
    }
}
impl Player {
    pub fn set(&mut self, mode: String, volume: u8) {
        if mode.len() > 32 {
            return;
        }
        let changed = mode != self.mode;
        self.dirty |= changed || (volume == 0) != (self.volume == 0);
        self.volume = volume.min(100);
        self.mode = mode;
        if changed || self.volume == 0 {
            self.queue = None
        }
        if let Some(q) = &self.queue {
            q.lock().unwrap().volume = self.volume
        }
    }
    pub fn update(&mut self, msg: &Msg) {
        if let Msg::AudioState {
            devices,
            current,
            epoch,
        } = msg
        {
            if devices.len() > 16
                || devices.iter().any(|d| {
                    d.id.len() != 32
                        || !d.id.bytes().all(|c| c.is_ascii_hexdigit())
                        || d.name.len() > 256
                })
                || current.len() > 256
            {
                return;
            }
            if self.epoch != *epoch {
                self.queue = None;
                self.epoch = *epoch;
            }
            self.supported = true;
            self.devices.clone_from(devices);
            self.current.clone_from(current);
        }
    }
    pub fn pump(&mut self, peer: &Peer) {
        if !self.supported {
            return;
        }
        if self.dirty {
            // Only the on/off state leaves the viewer. Gain is local to this listener.
            self.dirty = peer
                .send(&Msg::AudioSelect {
                    mode: self.mode.clone(),
                    volume: u8::from(self.volume != 0),
                })
                .is_err();
        }
        let mut data = [0; 1100];
        for _ in 0..6 {
            let n = peer.receive_audio(&mut data);
            if n < 9 {
                break;
            }
            if self.volume == 0 || self.epoch == 0 || data[..4] != self.epoch.to_le_bytes() {
                continue;
            }
            let seq = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let queue = self.queue.get_or_insert_with(|| worker(self.volume));
            queue.lock().unwrap().push(seq, &data[8..n]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prebuffer_reorder_loss_wrap_and_limit() {
        let mut q = Buffer::default();
        q.push(0, &[2]);
        assert!(q.pop().is_none());
        q.push(u32::MAX, &[1]);
        assert_eq!(q.pop().unwrap(), [1]);
        assert_eq!(q.pop().unwrap(), [2]);
        q.push(2, &[4]);
        q.push(2, &[4]);
        assert!(q.pop().unwrap().is_empty());
        assert_eq!(q.pop().unwrap(), [4]);
        for i in 3..100 {
            q.push(i, &[1]);
        }
        assert!(q.packets.len() <= 6);
    }
}
