//! One physical desktop, with separate ownership of held keys and buttons.
use anyhow::Result;
use mini_core::cursor::{Bitmap, Sender, Shape};
use mini_core::{Display, CURSOR_ECHO_WINDOW};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
    time::{Duration, Instant},
};

type Control = (bool, u16);
static OWNERS: Mutex<BTreeMap<Control, usize>> = Mutex::new(BTreeMap::new());

// Block remote clicks/keystrokes while the local user decides on a request.
pub static PAUSED: Mutex<bool> = Mutex::new(false);

// The editor waits for the input loops to drain before enabling any controls.
pub fn editing() -> bool {
    thread_local! {
        static CACHE: std::cell::Cell<Option<(Instant, bool)>> = const { std::cell::Cell::new(None) };
    }
    CACHE.with(|state| {
        if let Some((at, value)) = state.get() {
            if at.elapsed() < Duration::from_millis(20) {
                return value;
            }
        }
        let value = mini_core::local_edit::Signal::Editing.present();
        state.set(Some((Instant::now(), value)));
        value
    })
}

pub struct CursorSample {
    pub point: (i32, i32),
    pub change: Option<(Shape, Option<Bitmap>)>,
}

// Do not share the position echo timer: the controlling viewer needs shape
// feedback most while it is injecting motion, including after the last move.
pub struct Shapes {
    epoch: u32,
    next: Instant,
    active: Instant,
    refresh: Instant,
    sender: Sender,
}
impl Shapes {
    pub fn new(now: Instant) -> Self {
        Self {
            epoch: 0,
            next: now,
            active: now,
            refresh: now,
            sender: Sender::default(),
        }
    }
    pub fn motion(&mut self, now: Instant) {
        if self.active <= now {
            self.next = now;
        }
        self.active = now + Duration::from_millis(400);
    }
    fn due(&mut self, now: Instant, epoch: u32) -> bool {
        if epoch != self.epoch {
            *self = Self::new(now);
            self.epoch = epoch;
        }
        if now < self.next {
            return false;
        }
        self.next = now + Duration::from_millis(if now < self.active { 24 } else { 100 });
        true
    }
    pub fn poll(
        &mut self,
        now: Instant,
        epoch: u32,
        d: &mut crate::Desktop,
        peer: &mini_core::rtc::Peer,
    ) -> Result<()> {
        if !self.due(now, epoch) {
            return Ok(());
        }
        let force = now >= self.refresh;
        if let Some(sample) = d.cursor_shape(force) {
            if force {
                self.refresh = now + Duration::from_secs(2);
            }
            let (x, y) = sample.point;
            let id = d
                .list
                .iter()
                .find(|m| (x.wrapping_sub(m.x) as u32) < m.w && (y.wrapping_sub(m.y) as u32) < m.h)
                .map_or(0, |m| m.id);
            for msg in self.sender.update(epoch, id, sample.change) {
                peer.send(&msg)?;
            }
        }
        Ok(())
    }
}

// Each connection has its own baseline. Other viewers still sample the shared
// desktop while this connection drives the mouse.
pub struct CursorFeedback {
    injected: Option<(i32, i32)>,
    sent: Option<(i32, i32)>,
    poll_at: Instant,
}
impl CursorFeedback {
    pub fn new(now: Instant) -> Self {
        Self {
            injected: None,
            sent: None,
            poll_at: now,
        }
    }
    pub fn injected(&mut self, now: Instant, target: (i32, i32)) {
        // Compare desktop pixels before normalization. When the window expires,
        // even a single move by somebody else during the pause is observable.
        self.injected = Some(target);
        self.sent = None;
        self.poll_at = now + CURSOR_ECHO_WINDOW;
    }
    pub fn reset_view(&mut self) {
        // Repaint a remote pointer after decoder setup, never our own input.
        self.sent = None;
    }
    pub fn due(&mut self, now: Instant) -> bool {
        if now < self.poll_at {
            return false;
        }
        self.poll_at = now + Duration::from_millis(65);
        true
    }
    pub fn sample(
        &mut self,
        point: Option<(i32, i32)>,
        displays: &[Display],
    ) -> Option<(u32, u16, u16)> {
        let (x, y) = point?;
        if self.injected == point || self.sent == point {
            return None;
        }
        self.injected = None;
        self.sent = point;
        for d in displays {
            let (rx, ry) = ((x - d.x) as u32, (y - d.y) as u32);
            if rx < d.w && ry < d.h {
                return Some((
                    d.id,
                    (rx * 65535 / (d.w - 1).max(1)) as u16,
                    (ry * 65535 / (d.h - 1).max(1)) as u16,
                ));
            }
        }
        None
    }
}

#[derive(Default)]
pub struct Held(BTreeSet<Control>);
impl Held {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn has_button(&self, button: u8) -> bool {
        self.0.contains(&(false, button.into()))
    }
    pub fn toggle<E>(
        &mut self,
        control: Control,
        down: bool,
        inject: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        if self.0.contains(&control) == down {
            return Ok(());
        }
        let mut owners = OWNERS.lock().unwrap();
        if down {
            if !owners.contains_key(&control) {
                inject()?;
            }
            *owners.entry(control).or_default() += 1;
            self.0.insert(control);
        } else {
            let count = owners.get_mut(&control).unwrap();
            if *count == 1 {
                // Keep the last owner until the system accepts the release.
                inject()?;
                owners.remove(&control);
            } else {
                *count -= 1;
            }
            self.0.remove(&control);
        }
        Ok(())
    }
    pub fn controls(&self) -> BTreeSet<Control> {
        self.0.clone()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // Desktop::drop has already attempted the physical releases. A dead
        // backend must not leave references that suppress the next press.
        for control in self.controls() {
            let _ = self.toggle(control, false, || Ok::<(), ()>(()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shape_updates_survive_injected_motion_and_view_switches() {
        let start = Instant::now();
        let mut shapes = Shapes::new(start);
        let mut positions = CursorFeedback::new(start);
        assert!(shapes.due(start, 1));
        for frame in 1..=30 {
            let now = start + Duration::from_millis(frame * 25);
            positions.injected(now, (frame as i32, 0));
            shapes.motion(now);
            assert!(!positions.due(now));
            assert!(shapes.due(now, 1));
            assert!(!shapes.due(now, 1));
        }
        let idle = start + Duration::from_secs(2);
        assert!(shapes.due(idle, 1));
        assert!(!shapes.due(idle + Duration::from_millis(90), 1));
        assert!(shapes.due(idle + Duration::from_millis(100), 1));
        assert!(shapes.due(idle + Duration::from_millis(101), 2));
    }
    #[test]
    fn cursor_feedback_is_per_connection_and_survives_view_reset() {
        let displays = [Display {
            id: 1,
            primary: true,
            x: -1920,
            y: 0,
            w: 1920,
            h: 1080,
        }];
        let start = Instant::now();
        let mut driver = CursorFeedback::new(start);
        let mut observer = CursorFeedback::new(start);
        for frame in 0..30 {
            let now = start + Duration::from_millis(frame * 1000 / 30);
            let pos = (-1920 + (frame * 500 / 30) as i32, 540);
            driver.injected(now, pos);
            assert!(!driver.due(now));
            if observer.due(now) {
                assert!(observer.sample(Some(pos), &displays).is_some());
            }
        }
        let now = start + Duration::from_secs(1);
        let edge = (-1, 1079);
        driver.injected(now, edge);
        driver.reset_view();
        assert!(!driver.due(now + Duration::from_millis(299)));
        assert!(driver.due(now + Duration::from_millis(300)));
        assert_eq!(driver.sample(Some(edge), &displays), None);
        let other = Some((-1920, 0));
        assert_eq!(driver.sample(other, &displays), Some((1, 0, 0)));
        assert_eq!(driver.sample(other, &displays), None);
        driver.reset_view();
        assert_eq!(driver.sample(other, &displays), Some((1, 0, 0)));
        assert_eq!(
            driver.sample(Some(edge), &displays),
            Some((1, 65535, 65535))
        );
    }

    #[test]
    fn release_only_after_last_owner() -> Result<()> {
        let (mut a, mut b) = (Held::default(), Held::default());
        for key in [(true, 29), (false, 1)] {
            let mut events = vec![];
            for (owner, down) in [
                (0, true),
                (0, true),
                (1, true),
                (0, false),
                (0, false),
                (1, false),
            ] {
                let held = if owner == 0 { &mut a } else { &mut b };
                held.toggle(key, down, || {
                    events.push((owner, down));
                    Ok::<(), anyhow::Error>(())
                })?;
            }
            assert_eq!(events, [(0, true), (1, false)]);
        }
        Ok(())
    }
}
