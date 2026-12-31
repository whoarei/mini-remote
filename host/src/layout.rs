//! Re-enumerate the same, still authorized desktop without creating a new peer.
use super::{access, active, layout_changed, wait_desktop, Desktop, Peer, Timeline};
use anyhow::{ensure, Result};
use mini_core::{telemetry::log, Display};
use serde_json::json;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const SETTLE: Duration = Duration::from_millis(300);
const PROBE: Duration = Duration::from_millis(50);
const CAPTURE_GRACE: Duration = Duration::from_secs(1);
const RECOVERY_LIMIT: Duration = Duration::from_secs(8);

pub(super) enum End {
    Closed,
    Changed,
    Capture(anyhow::Error),
}

pub(super) struct Session<'a> {
    pub member: Option<super::control::Member>,
    // Fixed across each layout barrier. The original admission is immutable.
    pub scope: access::DesktopState,
    pub timeline: &'a mut Timeline,
    pub ping: Instant,
    pub deadline: Option<Instant>,
    pub audio: Option<mini_core::audio::Sender>,
    #[cfg(windows)]
    pub console: Option<u32>,
    #[cfg(windows)]
    pub interactive: Option<super::system::Media>,
}

// A login transition must still go through the platform's authorization path.
pub(super) fn check_recovery(
    control: &access::Control,
    scope: access::DesktopState,
    deadline: Instant,
) -> Result<()> {
    ensure!(Instant::now() < deadline, "layout recovery timed out");
    let state = access::desktop_state();
    // Only the supervised LightDM worker has an origin. It stops being
    // active as soon as handoff begins. A lock on a user desktop, a change
    // of login, or a revoked permission still ends recovery.
    #[cfg(unix)]
    let greeter = control.origin.is_some()
        && control.lock_allowed.load(Ordering::Acquire)
        && Desktop::virtual_supported();
    #[cfg(windows)]
    let greeter = false;
    ensure!(
        active()
            && !control.cancelled.load(Ordering::Acquire)
            && (!state.locked || greeter)
            && !state.transitioning
            && state == scope
            && (scope == control.admission || control.lock_allowed.load(Ordering::Acquire)),
        "desktop changed during layout recovery"
    );
    Ok(())
}

#[derive(Default)]
struct StableLayout {
    sample: Option<(Vec<Display>, Instant)>,
}

impl StableLayout {
    fn observe(&mut self, current: Vec<Display>, now: Instant) -> Option<Vec<Display>> {
        if !(1..=16).contains(&current.len()) || current.iter().any(|m| m.w == 0 || m.h == 0) {
            self.sample = None;
        } else if let Some((_, since)) = self.sample.as_ref().filter(|(list, _)| *list == current) {
            if now.duration_since(*since) >= SETTLE {
                return Some(current);
            }
        } else {
            self.sample = Some((current, now));
        }
        None
    }
}

impl Session<'_> {
    // Do not use the layout path to cross a lock, a desktop handoff, or
    // a change of the Windows interactive console.
    fn check_owner(&self) -> Result<()> {
        #[cfg(windows)]
        if super::unattended() {
            ensure!(
                self.console.is_some() && self.console == super::windows::interactive_session(),
                "console not on original user desktop"
            );
        }
        Ok(())
    }

    pub fn recover(
        &mut self,
        peer: &Peer,
        d: &mut Desktop,
        control: &access::Control,
        interactive: bool,
        end: End,
    ) -> Result<bool> {
        let mut fault = match end {
            End::Capture(e) => Some(e),
            End::Changed => None,
            End::Closed => return Ok(false),
        };
        if !interactive || !peer.handoff || self.timeline.epoch == 0 {
            return Err(
                fault.unwrap_or_else(|| anyhow::anyhow!("layout changed; reconnect to authorize"))
            );
        }
        let start = Instant::now();
        // Keep the existing login-screen policy for resolution changes and
        // read errors. Only loss of the last output may start this recovery.
        #[cfg(unix)]
        if self.scope.locked {
            ensure!(d.monitors()?.is_empty(), "login layout changed");
        }
        // Repeated changes before first-frame acknowledgement share one budget.
        let deadline = *self.deadline.get_or_insert(start + RECOVERY_LIMIT);
        check_recovery(control, self.scope, deadline)?;
        self.check_owner()?;
        if let Some(audio) = self.audio.as_mut() {
            audio.pause();
        }
        let mut stable = StableLayout::default();
        let mut probe = start;
        let mut tried_headless = false;
        if fault.is_none() {
            self.timeline.pause(peer)?;
        }
        loop {
            check_recovery(control, self.scope, deadline)?;
            if !wait_desktop(peer, &mut self.ping)? {
                return Ok(false);
            }
            #[cfg(unix)]
            d.maintain_display();
            let now = Instant::now();
            if now >= probe {
                probe = now + PROBE;
                if d.check_virtual(|version| {
                    self.member
                        .as_ref()
                        .is_some_and(|m| m.permit(Some(version)).is_some())
                }) {
                    stable = StableLayout::default();
                    if fault.take().is_some() {
                        self.timeline.pause(peer)?;
                    }
                }
                // An RK framebuffer can shrink before RandR reports the new
                // monitor origins. Do not restart on unrelated encoder errors.
                let sample = d.monitors();
                // Give ordinary modesets time to finish. Only an explicit empty
                // RandR reply on this authorized desktop may request an output.
                if !tried_headless
                    && start.elapsed() >= CAPTURE_GRACE
                    && matches!(&sample, Ok(displays) if displays.is_empty())
                {
                    tried_headless = true;
                    d.prepare_headless();
                }
                let current = sample.unwrap_or_default();
                match fault {
                    Some(_) if layout_changed(&d.list, &current, "capture") => {
                        self.timeline.pause(peer)?;
                        fault = None;
                    }
                    Some(error) if start.elapsed() >= CAPTURE_GRACE => return Err(error),
                    Some(_) => continue,
                    None => {}
                }
                if let Some(list) = stable
                    .observe(current, now)
                    .filter(|list| super::shared::layout_drained(list))
                {
                    self.check_owner()?;
                    check_recovery(control, self.scope, deadline)?;
                    #[cfg(unix)]
                    if !self.scope.locked {
                        if let Err(e) = d.reconcile_virtual() {
                            mini_core::telemetry::failure("virtual_relayout_failed", &e);
                        } else if d.monitors()? != list {
                            stable = StableLayout::default();
                            continue;
                        }
                    }
                    log(
                        "layout_stable",
                        json!({"elapsed_ms":start.elapsed().as_millis(),"displays":list}),
                    );
                    d.list = list;
                    return Ok(true);
                }
            }
            peer.wait(10, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_only_after_consecutive_valid_samples_of_the_final_layout() {
        let mut monitor = StableLayout::default();
        let start = Instant::now();
        let sample = |width| {
            vec![
                Display {
                    id: 1,
                    x: 0,
                    y: 0,
                    w: width,
                    h: 2160,
                    primary: false,
                },
                Display {
                    id: 2,
                    x: width as i32,
                    y: 0,
                    w: 1920,
                    h: 1080,
                    primary: true,
                },
            ]
        };
        let at = |ms| start + Duration::from_millis(ms);
        assert!(monitor.observe(sample(4096), at(0)).is_none());
        assert!(monitor.observe(sample(3840), at(220)).is_none());
        assert!(monitor.observe(sample(3840), at(300)).is_none());
        assert!(monitor.observe(vec![], at(400)).is_none());
        assert!(monitor.observe(sample(0), at(500)).is_none());
        assert!(monitor.observe(sample(3840), at(600)).is_none());
        assert!(monitor.observe(sample(3840), at(899)).is_none());
        assert_eq!(monitor.observe(sample(3840), at(900)), Some(sample(3840)));
    }
}
