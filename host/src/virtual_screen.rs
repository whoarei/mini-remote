//! Windows indirect monitors and X11 software monitors share the same
//! controller lease, first-frame barrier and confirmation deadline. The RK
//! scanout backend also has to retain RandR mode IDs for a safe rollback.
use crate::{control::Permit, desktop::Lease, Desktop, Peer};
use anyhow::{ensure, Context, Result};
use mini_core::{
    telemetry, DisplayMode, Msg, VirtualAction, VirtualKind, VirtualLifecycle, MAX_VIRTUAL,
};
use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

static CHANGING: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Managed {
    Unchanged,
    Changed,
    Disconnect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub mode: Option<DisplayMode>,
    pub lifecycle: VirtualLifecycle,
    // Local identity of the reserved monitor. Never accepted over the wire.
    pub identity: u64,
    pub scanout: bool,
}

impl Snapshot {
    pub fn available() -> Self {
        Self {
            mode: None,
            lifecycle: VirtualLifecycle {
                kind: VirtualKind::Available,
                keep: false,
                slot: 0,
                present: 0,
                can_create: true,
                display: 0,
                paced: false,
            },
            identity: 0,
            scanout: false,
        }
    }

    fn same_mode(self, other: Self) -> bool {
        self.identity == other.identity
            && self.lifecycle.slot == other.lifecycle.slot
            && self.mode == other.mode
            && self.scanout == other.scanout
    }
}

struct Trial {
    _guard: MutexGuard<'static, ()>,
    before: Snapshot,
    after: Snapshot,
    version: u32,
    expires: Option<Instant>,
    retry: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Screen {
    slot: u8,
    focus: bool,
    sent: Option<(u32, Option<Snapshot>, bool)>,
    probe: Option<(Instant, u32, Option<u32>)>,
    trial: Option<Trial>,
    failed: bool,
    #[cfg(windows)]
    last_page: Option<Instant>,
}

impl Screen {
    #[cfg(windows)]
    pub(crate) fn driver_request(
        &mut self,
        epoch: u32,
        action: VirtualAction,
        open: impl FnOnce() -> bool,
    ) -> Option<mini_core::DriverResult> {
        use mini_core::DriverResult;
        let (e, Some(status), false) = self.sent? else {
            return None;
        };
        if e != epoch
            || self.trial.is_some()
            || status.lifecycle.kind != VirtualKind::Available
            || status.lifecycle.can_create
        {
            return None;
        }
        self.probe = None;
        if crate::virtual_driver_ready() {
            return Some(DriverResult::Ready);
        }
        if action == VirtualAction::RecheckDriver {
            return Some(DriverResult::Missing);
        }
        if action != VirtualAction::OpenDriver
            || self
                .last_page
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return None;
        }
        self.last_page = Some(Instant::now());
        Some(if open() {
            DriverResult::Requested
        } else {
            DriverResult::Unavailable
        })
    }
    fn reported(&self, epoch: u32, current: Snapshot) -> bool {
        self.trial.is_none() && self.sent == Some((epoch, Some(current), false))
    }

    fn failed(&mut self, error: anyhow::Error) {
        telemetry::failure("virtual_refused", &error);
        self.failed = true;
        self.probe = None;
    }
}

impl Desktop {
    pub(crate) fn take_virtual_focus(&mut self) -> Option<u8> {
        if !std::mem::take(&mut self.screen.focus) {
            return None;
        }
        let target = self.screen_status(self.screen.slot).ok()?;
        (target.lifecycle.slot == self.screen.slot && target.lifecycle.display != 0)
            .then_some(target.lifecycle.display)
    }

    pub(crate) fn poll_virtual(
        &mut self,
        peer: &Peer,
        epoch: u32,
        owner: Option<u32>,
        enabled: bool,
    ) -> Result<bool> {
        #[cfg(unix)]
        if self.rk_trial() || (self.hardware_output() && !peer.virtual_lifecycle) {
            self.screen.sent = None;
            self.screen.probe = None;
            return self.poll_output(peer, epoch, owner, enabled);
        }
        if !peer.virtual_lifecycle || !Self::virtual_supported() {
            return Ok(false);
        }
        if self.check_virtual(|version| owner == Some(version)) {
            return Ok(true);
        }
        let now = Instant::now();
        if !enabled
            || self
                .screen
                .probe
                .is_some_and(|(due, e, v)| now < due && e == epoch && owner == v)
        {
            return Ok(false);
        }
        self.screen.probe = Some((now + Duration::from_millis(750), epoch, owner));
        let mut current = None;
        if owner.is_some() {
            match self.screen_status(self.screen.slot) {
                Ok(status) if status.lifecycle.valid() => {
                    self.screen.slot = status.lifecycle.slot;
                    current = Some(status);
                }
                Ok(_) => (),
                Err(_) if self.screen.trial.is_some() => return Ok(false),
                Err(_) => (),
            }
        }
        if let Some(t) = &self.screen.trial {
            if t.retry.is_some() {
                return Ok(false);
            }
            if !current.is_some_and(|s| s.same_mode(t.after)) {
                // A local change wins. Do not undo a different screen.
                self.screen.trial = None;
            }
        }
        let trial = self
            .screen
            .trial
            .as_ref()
            .is_some_and(|t| t.expires.is_some());
        let next = (epoch, current, trial);
        if self.screen.sent != Some(next) || self.screen.failed {
            peer.send(&Msg::VirtualState {
                epoch,
                mode: current.and_then(|s| s.mode),
                lifecycle: current.map(|s| s.lifecycle),
                trial,
                failed: self.screen.failed,
            })?;
            self.screen.sent = Some(next);
            self.screen.failed = false;
        }
        Ok(false)
    }

    pub(crate) fn manage_virtual(
        &mut self,
        epoch: u32,
        slot: u8,
        action: VirtualAction,
        lease: &Lease,
    ) -> Managed {
        self.screen.probe = None;
        let mut apply = || -> Result<Managed> {
            let _guard = CHANGING.try_lock().ok().context("display busy")?;
            let current = self.screen_status(self.screen.slot)?;
            ensure!(self.screen.reported(epoch, current) && self.list == self.monitors()?);
            let state = current.lifecycle;
            match action {
                VirtualAction::Select => {
                    ensure!(
                        (1..=MAX_VIRTUAL).contains(&slot) && state.present & (1 << (slot - 1)) != 0
                    );
                    self.screen.slot = slot;
                    return Ok(Managed::Unchanged);
                }
                VirtualAction::Create => {
                    ensure!(
                        slot == 0
                            && state.can_create
                            && state.present.count_ones() < u32::from(MAX_VIRTUAL)
                    );
                    self.screen.slot = self.create_screen()?;
                    self.screen.focus = true;
                    return Ok(Managed::Changed);
                }
                _ => ensure!(slot != 0 && slot == state.slot),
            }
            match action {
                VirtualAction::Keep | VirtualAction::AutoDestroy => {
                    self.set_retention(current, action == VirtualAction::Keep)?;
                    Ok(Managed::Unchanged)
                }
                VirtualAction::Destroy
                    if state.kind == VirtualKind::Extension && self.list.len() > 1 =>
                {
                    self.destroy_screen(current)?;
                    Ok(Managed::Changed)
                }
                VirtualAction::DestroyAndDisconnect
                    if state.kind == VirtualKind::Headless && self.list.len() == 1 =>
                {
                    lease.exclusive(|| self.destroy_screen(current))?;
                    Ok(Managed::Disconnect)
                }
                _ => anyhow::bail!("stale virtual request"),
            }
        };
        apply().unwrap_or_else(|e| {
            self.screen.failed(e);
            Managed::Unchanged
        })
    }

    fn start_trial<P>(
        &mut self,
        epoch: u32,
        version: u32,
        mode: DisplayMode,
        authorize: impl FnOnce() -> Option<P>,
    ) -> Result<()> {
        let guard = CHANGING.try_lock().ok().context("display busy")?;
        ensure!(mode.valid());
        let before = self.screen_status(self.screen.slot)?;
        ensure!(
            self.screen.reported(epoch, before)
                && before.mode.is_some()
                && before.mode != Some(mode)
        );
        ensure!(self.list == self.monitors()?);
        let _permit = authorize().context("display control revoked")?;
        let after = Snapshot {
            mode: Some(mode),
            ..before
        };
        self.screen.trial = Some(Trial {
            _guard: guard,
            before,
            after,
            version,
            expires: None,
            retry: None,
        });
        self.set_screen_mode(before, mode)?;
        ensure!(
            self.screen_status(self.screen.slot)?.same_mode(after),
            "driver refused mode"
        );
        Ok(())
    }

    pub(crate) fn request_virtual(
        &mut self,
        epoch: u32,
        version: u32,
        slot: Option<u8>,
        mode: DisplayMode,
        authorize: impl FnOnce() -> Option<Permit>,
    ) -> bool {
        if let Some(slot) = slot {
            if slot == 0 || slot != self.screen.slot {
                return false;
            }
        }
        #[cfg(unix)]
        if self.hardware_output()
            && self.list.len() == 1
            && (slot.is_none()
                || self.screen.sent.is_some_and(|(e, status, trial)| {
                    e == epoch
                        && !trial
                        && status.is_some_and(|s| s.scanout && Some(s.lifecycle.slot) == slot)
                }))
        {
            let changed = self.change_output(version, mode, authorize);
            if !changed {
                self.screen.failed = true;
                self.screen.probe = None;
            }
            return changed;
        }
        if self.screen.trial.is_some() || slot.is_none() {
            return false;
        }
        if let Err(e) = self.start_trial(epoch, version, mode, authorize) {
            self.screen.failed(e);
            return self.rollback_virtual();
        }
        self.screen.focus = true;
        true
    }

    pub(crate) fn acknowledge_virtual(&mut self) {
        #[cfg(unix)]
        if self.rk_trial() {
            return self.acknowledge_output();
        }
        if let Some(t) = &mut self.screen.trial {
            t.expires
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(15));
        }
    }

    pub(crate) fn confirm_virtual(&mut self, epoch: u32, version: u32, keep: bool) -> bool {
        #[cfg(unix)]
        if self.rk_trial() {
            return self.decide_output(epoch, version, keep);
        }
        let Some(t) = &self.screen.trial else {
            return false;
        };
        if t.version != version
            || t.retry.is_some()
            || !matches!(self.screen.sent,Some((e,Some(s),true)) if e == epoch && s.same_mode(t.after))
        {
            return false;
        }
        if !keep
            || t.expires.is_none_or(|until| Instant::now() >= until)
            || !self
                .screen_status(t.after.lifecycle.slot)
                .is_ok_and(|current| current.same_mode(t.after))
        {
            return self.rollback_virtual();
        }
        self.screen.trial = None;
        self.screen.probe = None;
        false
    }

    pub(crate) fn check_virtual(&mut self, owns: impl FnOnce(u32) -> bool) -> bool {
        #[cfg(unix)]
        if self.rk_trial() {
            return self.check_trial(owns);
        }
        let Some(t) = &self.screen.trial else {
            return false;
        };
        let now = Instant::now();
        let due = match t.retry {
            Some(at) => now >= at,
            None => !owns(t.version) || t.expires.is_some_and(|at| now >= at),
        };
        due && self.rollback_virtual()
    }

    pub(crate) fn rollback_virtual(&mut self) -> bool {
        #[cfg(unix)]
        if self.rk_trial() {
            return self.rollback_output();
        }
        let Some(mut t) = self.screen.trial.take() else {
            return false;
        };
        self.screen.probe = None;
        let result = self
            .screen_status(t.after.lifecycle.slot)
            .and_then(|current| {
                if !current.same_mode(t.after) {
                    return Ok(false);
                }
                self.set_screen_mode(current, t.before.mode.context("missing original mode")?)?;
                Ok(true)
            });
        result.unwrap_or_else(|e| {
            if t.retry.is_none() {
                telemetry::failure("virtual_restore_retry", &e);
            }
            t.retry = Some(Instant::now() + Duration::from_millis(250));
            self.screen.trial = Some(t);
            false
        })
    }

    pub(crate) fn finish_virtual(&mut self) {
        for delay in [0, 50, 150] {
            if self.screen.trial.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(delay));
            self.rollback_virtual();
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) fn exercise_controls(d: &mut Desktop, lease: &Lease) -> Result<()> {
    use VirtualAction::*;
    let reported = |d: &mut Desktop, epoch, trial| -> Result<Snapshot> {
        d.list = d.monitors()?;
        let status = d.screen_status(d.screen.slot)?;
        d.screen.sent = Some((epoch, Some(status), trial));
        d.screen.failed = false;
        Ok(status)
    };
    d.screen.slot = 1;
    reported(d, 1, false)?;
    for (slot, action) in [
        (0, Create),
        (4, Select),
        (2, Destroy),
        (1, DestroyAndDisconnect),
    ] {
        assert_eq!(d.manage_virtual(1, slot, action, lease), Managed::Unchanged);
        assert!(d.screen.failed);
        reported(d, 1, false)?;
    }
    d.manage_virtual(1, 2, Select, lease);
    assert_eq!(d.screen.slot, 2);
    let before = reported(d, 1, false)?;
    let mode = DisplayMode {
        w: 1280,
        h: 720,
        hz: 30,
    };
    assert!(d.start_trial(1, 7, mode, || None::<()>).is_err());
    d.start_trial(1, 7, mode, || Some(()))?;
    assert_eq!(d.screen_status(2)?.mode, Some(mode));
    d.acknowledge_virtual();
    let after = reported(d, 2, true)?;
    assert!(!d.confirm_virtual(1, 7, true));
    assert!(!d.confirm_virtual(2, 8, true));
    assert!(d.screen.trial.is_some());
    assert!(d.confirm_virtual(2, 7, false));
    assert_eq!(reported(d, 3, false)?, before);
    d.start_trial(3, 7, mode, || Some(()))?;
    assert!(d.check_virtual(|_| false));
    assert_eq!(reported(d, 4, false)?, before);
    d.start_trial(4, 7, mode, || Some(()))?;
    d.acknowledge_virtual();
    d.screen.trial.as_mut().unwrap().expires = Some(Instant::now());
    assert!(d.check_virtual(|_| true));
    assert_eq!(reported(d, 5, false)?, before);
    assert_ne!(after.mode, before.mode);
    Ok(())
}
