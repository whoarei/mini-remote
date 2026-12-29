//! Arbitration for the one desktop served by this host. Each connection has
//! its own view/epoch. Only this lock serializes input across connections.
use crate::{input, Desktop, Peer};
use anyhow::Result;
use mini_core::{
    control::{Action, Mode, Status},
    Msg,
};
use std::{
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(5);
static ROOM: LazyLock<Mutex<Room>> = LazyLock::new(|| Mutex::new(Room::new()));

struct Room {
    members: usize,
    version: u32,
    owner: u64,
    last: Instant,
    held: bool,
    // Revocation is immediate. Don't grant anyone else control until the
    // previous desktop handle has released its physically held keys.
    draining: Option<u64>,
    local: bool,
    manual: bool,
    policy: bool,
}

impl Room {
    fn new() -> Self {
        Self {
            members: 0,
            version: 1,
            owner: 0,
            last: Instant::now(),
            held: false,
            draining: None,
            local: false,
            manual: false,
            policy: false,
        }
    }
    fn change(&mut self, owner: u64, now: Instant) {
        if self.held {
            self.draining = Some(self.owner);
        }
        self.owner = owner;
        self.last = now;
        self.held = false;
        self.version = self.version.wrapping_add(1).max(1);
    }
    fn priority(&mut self, local: bool, manual: bool, policy: bool, now: Instant) {
        if (self.local, self.manual, self.policy) != (local, manual, policy) {
            self.local = local;
            self.manual = manual;
            self.policy = policy;
            // An approval temporarily suspends the current operator. Actual
            // local input or a manual pause explicitly takes control away.
            self.change(if local || manual { 0 } else { self.owner }, now);
        }
    }
    fn join(&mut self, user: u64, now: Instant) {
        if self.members == 0 && !self.local && !self.manual {
            self.change(user, now);
        }
        self.members += 1;
    }
    fn released(&mut self, user: u64) {
        if self.owner == user {
            self.held = false;
        }
        if self.draining == Some(user) {
            self.draining = None;
        }
    }
    fn leave(&mut self, user: u64, now: Instant) {
        self.released(user);
        if self.owner == user {
            self.change(0, now);
        }
        self.members -= 1;
    }
    fn status(&self, user: u64, now: Instant) -> Status {
        let mode = if self.manual || self.policy {
            Mode::Paused
        } else if self.local {
            Mode::Local
        } else if self.draining.is_some() {
            Mode::Held
        } else if self.owner == 0 {
            Mode::Free
        } else if user == self.owner {
            Mode::Owner
        } else if self.held {
            Mode::Held
        } else if now.saturating_duration_since(self.last) >= IDLE {
            Mode::Idle
        } else {
            Mode::Busy
        };
        Status {
            version: self.version,
            mode,
            owner: self.owner,
        }
    }
    fn request(&mut self, user: u64, version: u32, action: Action, now: Instant) {
        if self.version == version && self.status(user, now).allows(action) {
            self.change(if action == Action::Yield { 0 } else { user }, now);
        }
    }
    fn accepts(&self, user: u64, lease: Option<u32>, negotiated: bool) -> bool {
        user != 0
            && self.owner == user
            && !self.manual
            && !self.local
            && !self.policy
            && self.draining.is_none()
            && lease == negotiated.then_some(self.version)
    }
}

fn current() -> MutexGuard<'static, Room> {
    let mut room = ROOM.lock().unwrap();
    #[cfg(windows)]
    let (local, manual) = crate::windows::priority(room.owner);
    #[cfg(unix)]
    let (local, manual) = crate::physical::priority();
    let policy = *input::PAUSED.lock().unwrap()
        || input::editing()
        || crate::access::desktop_state().transitioning;
    room.priority(local, manual, policy, Instant::now());
    room
}

pub(super) struct Member {
    user: u64,
    negotiated: bool,
    sent: Option<Status>,
    #[cfg(unix)]
    _monitor: crate::physical::Monitor,
}

pub(super) struct Permit(MutexGuard<'static, Room>);
impl Permit {
    #[cfg(windows)]
    pub fn version(&self) -> u32 {
        self.0.version
    }
    pub fn record(&mut self, d: &Desktop) {
        self.0.last = Instant::now();
        self.0.held = d.input_held();
    }
}

// The Windows service may have queued a request for the interactive agent
// before a transfer. Check the service's own version even for a legacy peer.
#[cfg(windows)]
pub(crate) fn pending_text_allowed(user: u64, version: u32) -> bool {
    current().accepts(user, Some(version), true)
}

impl Member {
    pub fn join(user: u64, peer: &Peer) -> Self {
        #[cfg(unix)]
        let monitor = crate::physical::Monitor::start();
        current().join(user, Instant::now());
        Self {
            user,
            negotiated: peer.input_control,
            sent: None,
            #[cfg(unix)]
            _monitor: monitor,
        }
    }
    pub fn permit(&self, lease: Option<u32>) -> Option<Permit> {
        let room = current();
        room.accepts(self.user, lease, self.negotiated)
            .then_some(Permit(room))
    }
    pub fn request(&mut self, version: u32, action: Action) {
        if self.negotiated {
            current().request(self.user, version, action, Instant::now());
            // Even a denied click gets a fresh authoritative response.
            self.sent = None;
        }
    }
    pub fn release(&self, d: &mut Desktop) {
        let mut room = ROOM.lock().unwrap();
        d.release();
        if !d.input_held() {
            room.released(self.user);
        }
    }
    pub fn poll(&mut self, peer: &Peer, d: &mut Desktop) -> Result<Status> {
        let status = {
            let mut room = current();
            if room.draining == Some(self.user) {
                d.release();
                if !d.input_held() {
                    room.released(self.user);
                }
            }
            room.status(self.user, Instant::now())
        };
        if self.sent != Some(status) {
            #[cfg(unix)]
            if self.sent.map(|s| (s.owner, s.version)) != Some((status.owner, status.version)) {
                println!(
                    "INPUT {} {} {}",
                    status.version, status.owner, status.mode as i32
                );
            }
            if self.negotiated {
                peer.send(&Msg::InputState { status })?;
            }
            self.sent = Some(status);
        }
        Ok(status)
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        ROOM.lock().unwrap().leave(self.user, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_timeout_preemption_and_stale_races() {
        let t = Instant::now();
        let mut r = Room::new();
        r.join(1, t);
        r.join(2, t);
        r.join(3, t);
        let v = r.version;
        assert!(r.accepts(1, Some(v), true));
        assert!(!r.accepts(2, Some(v), true));
        assert!(!r.accepts(1, None, true));
        assert!(r.accepts(1, None, false));
        r.request(2, v, Action::Claim, t + IDLE - Duration::from_millis(1));
        assert_eq!(r.owner, 1);
        assert_eq!(r.status(2, t + IDLE).mode, Mode::Idle);
        r.request(2, v, Action::Claim, t + IDLE);
        r.request(3, v, Action::Take, t + IDLE);
        assert_eq!(r.owner, 2);
        assert!(!r.accepts(1, Some(v), true));
        r.request(1, r.version, Action::Take, t + IDLE);
        assert_eq!(r.owner, 1);
        assert!(!r.accepts(1, Some(v), true));
        r.request(1, r.version, Action::Yield, t + IDLE);
        assert_eq!(r.status(2, t + IDLE).mode, Mode::Free);
        r.request(3, r.version, Action::Claim, t + IDLE);
        r.leave(3, t + IDLE);
        assert_eq!(r.owner, 0);
    }

    #[test]
    fn local_and_policy_override_drag_then_require_fresh_click() {
        let now = Instant::now();
        let mut r = Room::new();
        r.join(7, now);
        r.join(9, now);
        r.held = true;
        let t = now + IDLE;
        r.request(9, r.version, Action::Take, t);
        assert_eq!(r.status(9, t).mode, Mode::Held);
        r.priority(true, false, false, t);
        assert_eq!(r.status(7, t).mode, Mode::Local);
        r.request(9, r.version, Action::Take, t);
        assert_eq!(r.owner, 0);
        r.priority(false, true, false, t);
        assert_eq!(r.status(9, t).mode, Mode::Paused);
        r.priority(false, false, false, t);
        r.request(9, r.version, Action::Claim, t);
        assert_eq!(r.owner, 0);
        r.released(7);
        r.request(9, r.version, Action::Claim, t);
        let v = r.version;
        assert!(r.accepts(9, Some(v), true));
        r.priority(false, false, true, t);
        assert!(!r.accepts(9, Some(v), true));
        r.priority(false, false, false, t);
        assert!(!r.accepts(9, Some(v), true));
        assert!(r.accepts(9, Some(r.version), true));
    }
}
