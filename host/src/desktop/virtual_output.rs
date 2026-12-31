//! A mode trial belongs to the controller that started it. Keep the original
//! RandR mode attached until the new first frame and an explicit confirmation.
use super::Desktop;
use anyhow::{ensure, Context, Result};
use mini_core::{rtc::Peer, telemetry, DisplayMode, Msg};
mod lifecycle;
pub(crate) use lifecycle::Lease;
use serde_json::json;
use std::{
    fs,
    os::fd::AsRawFd,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};
use x11rb::protocol::{
    randr::{self, ModeFlag, ModeInfo},
    xproto::ConnectionExt,
};

const CONFIRM: Duration = Duration::from_secs(15);
static CHANGING: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub(super) struct State {
    #[cfg(test)]
    xvfb_drm: Option<std::path::PathBuf>,
    trial: Option<Trial>,
    sent: Option<(u32, Option<DisplayMode>, bool)>,
    probe: Option<(Instant, u32, Option<u32>)>,
    last_request: Option<Instant>,
    failed: bool,
}

impl State {
    fn can_decide(&self, epoch: u32, version: u32) -> bool {
        self.trial
            .as_ref()
            .is_some_and(|t| t.version == version && matches!(t.phase, Phase::Confirm(_)))
            && matches!(self.sent, Some((e, Some(_), true)) if e == epoch)
    }

    fn observe(&mut self, probe: Result<Option<Output>>) -> Result<Option<DisplayMode>> {
        let current = match probe {
            Ok(output) => output,
            Err(error) if self.trial.is_some() => return Err(error),
            Err(_) => None,
        };
        if self
            .trial
            .as_ref()
            .is_some_and(|t| current.as_ref().is_none_or(|o| !t.matches(o)))
        {
            // A real monitor or local modeset supersedes the trial.
            self.trial = None;
        }
        Ok(current.map(|o| dimensions(&o.mode)))
    }
}

struct Trial {
    _exclusive: MutexGuard<'static, ()>,
    before: Output,
    after: u32,
    created: bool,
    version: u32,
    phase: Phase,
}

#[derive(Clone, Copy)]
enum Phase {
    WaitingForFrame,
    Confirm(Instant),
    Restoring(Instant),
}

impl Trial {
    fn acknowledge(&mut self, now: Instant) {
        if matches!(self.phase, Phase::WaitingForFrame) {
            self.phase = Phase::Confirm(now + CONFIRM);
        }
    }

    fn restore_due(&self, owner: Option<u32>, now: Instant) -> bool {
        match self.phase {
            Phase::Restoring(retry) => now >= retry,
            Phase::Confirm(until) if now >= until => true,
            _ => owner != Some(self.version),
        }
    }

    fn matches(&self, current: &Output) -> bool {
        self.before.same_connector(current) && current.mode.id == self.after
    }
}

struct Output {
    id: u32,
    crtc: u32,
    stamp: u32,
    mode: ModeInfo,
    available: Vec<u32>,
    modes: Vec<ModeInfo>,
    ours: bool,
}

impl Output {
    fn same_connector(&self, other: &Self) -> bool {
        self.id == other.id && self.crtc == other.crtc
    }
}

fn mode_name(mode: DisplayMode) -> String {
    format!("mini-remote-{}x{}-{}", mode.w, mode.h, mode.hz)
}

fn dimensions(m: &ModeInfo) -> DisplayMode {
    let total = u32::from(m.htotal) * u32::from(m.vtotal);
    let hz = (u64::from(m.dot_clock) + u64::from(total / 2)) / u64::from(total.max(1));
    DisplayMode {
        w: m.width,
        h: m.height,
        hz: hz as u16,
    }
}

fn millimeters(pixels: u16) -> u32 {
    (u32::from(pixels) * 254 + 480) / 960
}

// The wire carries only dimensions and refresh rate. Build all timings locally.
// Fixed HDMI timings for presets, reduced horizontal blanking for custom sizes.
fn timing(request: DisplayMode) -> Result<ModeInfo> {
    ensure!(request.valid(), "invalid scanout dimensions");
    let DisplayMode { w, h, hz } = request;
    let (front, sync, htotal, vfront, vsync, vtotal, polarity) = match (w, h) {
        (1280, 720) => (110, 40, 1650, 5, 5, 750, ModeFlag::VSYNC_POSITIVE),
        (1920, 1080) => (88, 44, 2200, 4, 5, 1125, ModeFlag::VSYNC_POSITIVE),
        (3840, 2160) => (176, 88, 4400, 8, 10, 2250, ModeFlag::VSYNC_POSITIVE),
        _ => {
            let interval = 460 * u32::from(hz);
            let blank = (u32::from(h) * interval)
                .div_ceil(1_000_000 - interval)
                .max(15);
            (
                48,
                32,
                w + 160,
                3,
                5,
                h + blank as u16,
                ModeFlag::VSYNC_NEGATIVE,
            )
        }
    };
    let clock = u32::from(htotal) * u32::from(vtotal) * u32::from(hz);
    Ok(ModeInfo {
        width: w,
        height: h,
        dot_clock: clock,
        hsync_start: w + front,
        hsync_end: w + front + sync,
        htotal,
        vsync_start: h + vfront,
        vsync_end: h + vfront + vsync,
        vtotal,
        mode_flags: ModeFlag::HSYNC_POSITIVE | polarity,
        ..ModeInfo::default()
    })
}

// "connected" alone is inconclusive. The privileged headless holder locks
// HDMI-A-1/status for the duration of its override. A physically connected
// output (even disabled), a new EDID or an unknown state always wins.
#[derive(Debug, PartialEq, Eq)]
enum Connector {
    Forced,
    Retained,
    External,
}

fn connector(drm: &Path) -> Result<Connector> {
    let mut first = None;
    for entry in fs::read_dir(drm)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card0-") || name.starts_with("card0-Writeback-") {
            continue;
        }
        let path = entry.path();
        let status = fs::read_to_string(path.join("status"))?;
        let enabled = fs::read_to_string(path.join("enabled"))?;
        ensure!(matches!(enabled.trim(), "enabled" | "disabled"));
        ensure!(matches!(status.trim(), "connected" | "disconnected"));
        if name != "card0-HDMI-A-1" {
            if status.trim() == "connected" || enabled.trim() == "enabled" {
                return Ok(Connector::External);
            }
            continue;
        }
        if !fs::read(path.join("edid"))?.is_empty() {
            return Ok(Connector::External);
        }
        first = Some(if status.trim() == "disconnected" {
            Connector::Retained
        } else {
            let f = fs::File::open(path.join("status"))?;
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
                return Ok(Connector::External);
            }
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(error.into());
            }
            Connector::Forced
        });
    }
    first.context("missing HDMI-A-1")
}

impl Desktop {
    pub(crate) fn rk_trial(&self) -> bool {
        self.output.trial.is_some()
    }

    pub(crate) fn hardware_output(&self) -> bool {
        #[cfg(test)]
        if self.output.xvfb_drm.is_some() {
            return true;
        }
        Self::headless_supported()
    }

    fn hdmi(&self) -> Result<(Connector, &'static [u8])> {
        #[cfg(test)]
        if let Some(drm) = &self.output.xvfb_drm {
            return Ok((connector(drm)?, b"screen"));
        }
        ensure!(Self::headless_supported());
        Ok((connector(Path::new("/sys/class/drm"))?, b"HDMI-1"))
    }

    // Ok(None) is positive evidence of a different layout. A read error or
    // a stale RandR timestamp must never silently commit a trial.
    fn probe_output(&self) -> Result<Option<Output>> {
        let (connector, name) = self.hdmi()?;
        if connector == Connector::External {
            return Ok(None);
        }
        let r = randr::get_screen_resources_current(&self.x, self.root)?.reply()?;
        let mut found = None;
        for &id in &r.outputs {
            let info = randr::get_output_info(&self.x, id, r.config_timestamp)?.reply()?;
            ensure!(info.status == randr::SetConfig::SUCCESS);
            if info.crtc == 0 {
                continue;
            }
            if found.is_some() || info.name != name {
                return Ok(None);
            }
            let c = randr::get_crtc_info(&self.x, info.crtc, r.config_timestamp)?.reply()?;
            ensure!(c.status == randr::SetConfig::SUCCESS);
            if c.x != 0 || c.y != 0 || c.rotation != randr::Rotation::ROTATE0 || c.outputs != [id] {
                return Ok(None);
            }
            let index = r
                .modes
                .iter()
                .position(|m| m.id == c.mode)
                .context("no scanout")?;
            let mode = r.modes[index];
            let offset: usize = r.modes[..index]
                .iter()
                .map(|m| usize::from(m.name_len))
                .sum();
            let ours = r
                .names
                .get(offset..offset + usize::from(mode.name_len))
                .is_some_and(|name| name == mode_name(dimensions(&mode)).as_bytes());
            found = Some(Output {
                id,
                crtc: info.crtc,
                stamp: r.config_timestamp,
                mode,
                available: info.modes,
                modes: r.modes.clone(),
                ours,
            });
        }
        Ok(Some(found.context("no active scanout")?))
    }

    fn virtual_output(&self) -> Result<Output> {
        self.probe_output()?.context("not a virtual display")
    }

    fn resize_root(&self, w: u16, h: u16) -> Result<()> {
        randr::set_screen_size(&self.x, self.root, w, h, millimeters(w), millimeters(h))?
            .check()?;
        Ok(())
    }

    fn set_scanout(&self, out: &Output, mode: &ModeInfo) -> Result<()> {
        let check = || -> Result<u32> {
            let current = self.virtual_output()?;
            ensure!(
                out.same_connector(&current) && current.mode.id == out.mode.id,
                "output changed before modeset"
            );
            Ok(current.stamp)
        };
        let mut stamp = check()?;
        let geometry = self.x.get_geometry(self.root)?.reply()?;
        // Keep a valid CRTC throughout mixed growth/shrink transitions.
        let max = (
            mode.width.max(geometry.width),
            mode.height.max(geometry.height),
        );
        if max != (geometry.width, geometry.height) {
            self.resize_root(max.0, max.1)?;
            stamp = check()?;
        }
        if mode.id != out.mode.id {
            let result = randr::set_crtc_config(
                &self.x,
                out.crtc,
                x11rb::CURRENT_TIME,
                stamp,
                0,
                0,
                mode.id,
                randr::Rotation::ROTATE0,
                &[out.id],
            )?
            .reply()?;
            ensure!(
                result.status == randr::SetConfig::SUCCESS,
                "driver refused mode"
            );
        }
        let current = self.virtual_output()?;
        ensure!(out.same_connector(&current) && current.mode.id == mode.id);
        if max != (mode.width, mode.height) {
            self.resize_root(mode.width, mode.height)?;
        }
        Ok(())
    }

    fn remove_mode(&self, output: u32, mode: u32) {
        if let Ok(cookie) = randr::delete_output_mode(&self.x, output, mode) {
            let _ = cookie.check();
        }
        if let Ok(cookie) = randr::destroy_mode(&self.x, mode) {
            let _ = cookie.check();
        }
    }

    fn try_output<P>(
        &mut self,
        request: DisplayMode,
        version: u32,
        authorize: impl FnOnce() -> Option<P>,
    ) -> Result<()> {
        let mut target = timing(request)?;
        ensure!(self.list.len() == 1);
        let guard = CHANGING.try_lock().ok().context("another display change")?;
        let mut out = self.virtual_output()?;
        ensure!(dimensions(&out.mode) != request);
        // With a retained, disconnected CRTC, RandR can change the pixel
        // dimensions while DDE leaves panels outside the smaller framebuffer.
        // Reacquire the normal short-lived DRM override and refresh Xorg's
        // connector cache before selecting a mode or saving its rollback ID.
        if self.hdmi()?.0 == Connector::Retained {
            super::headless::request_output()?;
            randr::get_screen_resources(&self.x, self.root)?.reply()?;
            let refreshed = self.virtual_output()?;
            ensure!(
                self.hdmi()?.0 == Connector::Forced
                    && refreshed.same_connector(&out)
                    && dimensions(&refreshed.mode) == dimensions(&out.mode),
                "output changed while attaching"
            );
            out = refreshed;
        }
        // The capture worker may have taken a second to answer. Only hold
        // the input permit for the actual changes to this X11 session.
        let _permit = authorize().context("display control revoked")?;
        ensure!(self.hdmi()?.0 == Connector::Forced);
        // An X server can keep a disconnected CRTC while forgetting all
        // connector modes. Attach its current mode so rollback stays possible.
        if !out.available.contains(&out.mode.id) {
            randr::add_output_mode(&self.x, out.id, out.mode.id)?.check()?;
        }
        let existing = out
            .modes
            .iter()
            .find(|m| out.available.contains(&m.id) && dimensions(m) == request);
        if let Some(existing) = existing {
            target = *existing;
        } else {
            let name = mode_name(request);
            target.name_len = name.len() as u16;
            target.id = randr::create_mode(&self.x, self.root, target, name.as_bytes())?
                .reply()?
                .mode;
            let attach = || -> Result<()> {
                randr::add_output_mode(&self.x, out.id, target.id)?.check()?;
                Ok(())
            };
            if let Err(e) = attach() {
                self.remove_mode(out.id, target.id);
                return Err(e);
            }
        }
        let created = existing.is_none();
        self.output.trial = Some(Trial {
            _exclusive: guard,
            before: out,
            after: target.id,
            created,
            version,
            phase: Phase::WaitingForFrame,
        });
        let trial = self.output.trial.as_ref().unwrap();
        self.set_scanout(&trial.before, &target)?;
        ensure!(trial.matches(&self.virtual_output()?));
        telemetry::log("virtual_apply", json!(request));
        Ok(())
    }

    fn restore(&self, trial: &Trial) -> Result<bool> {
        let Some(current) = self.probe_output()? else {
            return Ok(false);
        };
        let original = &trial.before;
        if !original.same_connector(&current)
            || (current.mode.id != trial.after && current.mode.id != original.mode.id)
        {
            return Ok(false);
        }
        // Also shrink a framebuffer enlarged before a rejected CRTC request.
        self.set_scanout(&current, &original.mode)?;
        if trial.created {
            self.remove_mode(original.id, trial.after);
        }
        Ok(true)
    }

    pub(crate) fn rollback_output(&mut self) -> bool {
        let Some(trial) = self.output.trial.as_ref() else {
            return false;
        };
        self.output.probe = None;
        match self.restore(trial) {
            Ok(restored) => {
                self.output.trial = None;
                telemetry::log("virtual_restore", json!({"ok":restored}));
                restored
            }
            Err(error) => {
                if !matches!(trial.phase, Phase::Restoring(_)) {
                    telemetry::failure("virtual_restore_retry", &error);
                }
                self.output.trial.as_mut().unwrap().phase =
                    Phase::Restoring(Instant::now() + Duration::from_millis(250));
                false
            }
        }
    }

    pub(super) fn finish_output(&mut self) {
        // No event loop remains on disconnect. Bound the final retries.
        for delay in [0, 50, 150] {
            if self.output.trial.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(delay));
            self.rollback_output();
        }
        if self.output.trial.is_some() {
            telemetry::log("virtual_restore", json!({"ok":false}));
        }
    }

    pub(crate) fn acknowledge_output(&mut self) {
        if let Some(t) = &mut self.output.trial {
            t.acknowledge(Instant::now());
        }
    }

    pub(crate) fn check_trial(&mut self, owns: impl FnOnce(u32) -> bool) -> bool {
        let Some(t) = &self.output.trial else {
            return false;
        };
        let owner = owns(t.version).then_some(t.version);
        t.restore_due(owner, Instant::now()) && self.rollback_output()
    }

    fn report_output(&mut self, peer: &Peer, epoch: u32, mode: Option<DisplayMode>) -> Result<()> {
        let trial = mode.is_some()
            && self
                .output
                .trial
                .as_ref()
                .is_some_and(|t| matches!(t.phase, Phase::Confirm(_)));
        let next = (epoch, mode, trial);
        let failed = std::mem::take(&mut self.output.failed);
        if self.output.sent != Some(next) || failed {
            peer.send(&Msg::VirtualState {
                epoch,
                mode,
                trial,
                failed,
                lifecycle: None,
            })?;
            self.output.sent = Some(next);
        }
        Ok(())
    }

    // Always enforce an existing deadline, even when a new encoding format
    // is waiting for another frame acknowledgement. Only publish on live video.
    pub(crate) fn poll_output(
        &mut self,
        peer: &Peer,
        epoch: u32,
        owner: Option<u32>,
        enabled: bool,
    ) -> Result<bool> {
        if !peer.virtual_display || !Self::headless_supported() {
            return Ok(false);
        }
        if self.check_trial(|version| owner == Some(version)) {
            return Ok(true);
        }
        if !enabled {
            return Ok(false);
        }
        let now = Instant::now();
        if self
            .output
            .probe
            .is_some_and(|(due, e, previous)| now < due && e == epoch && previous == owner)
        {
            return Ok(false);
        }
        self.output.probe = Some((now + Duration::from_millis(750), epoch, owner));
        let mode = if owner.is_some()
            && self.list.len() == 1
            && !matches!(
                self.output.trial.as_ref().map(|t| t.phase),
                Some(Phase::Restoring(_))
            ) {
            let Ok(mode) = self.output.observe(self.probe_output()) else {
                return Ok(false);
            };
            mode
        } else {
            None
        };
        self.report_output(peer, epoch, mode)?;
        Ok(false)
    }

    pub(crate) fn change_output(
        &mut self,
        version: u32,
        request: DisplayMode,
        authorize: impl FnOnce() -> Option<crate::control::Permit>,
    ) -> bool {
        if self.output.trial.is_some()
            || self
                .output
                .last_request
                .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return false;
        }
        self.output.last_request = Some(Instant::now());
        if let Err(error) = self.try_output(request, version, authorize) {
            telemetry::failure("virtual_refused", &error);
            self.output.failed = true;
            self.output.probe = None;
            return self.rollback_output();
        }
        true
    }

    pub(crate) fn decide_output(&mut self, epoch: u32, version: u32, keep: bool) -> bool {
        let Some(t) = self.output.trial.as_ref() else {
            return false;
        };
        if !self.output.can_decide(epoch, version) {
            return false;
        }
        if !keep
            || !self.virtual_output().is_ok_and(|o| t.matches(&o))
            || t.restore_due(Some(version), Instant::now())
        {
            return self.rollback_output();
        }
        let t = self.output.trial.take().unwrap();
        if let Err(error) = self.commit_headless_mode(&t.before, t.after) {
            telemetry::failure("virtual_record_failed", &error);
        }
        if t.before.ours {
            self.remove_mode(t.before.id, t.before.mode.id);
        }
        telemetry::log("virtual_kept", json!({}));
        self.output.probe = None;
        false
    }
}

#[cfg(test)]
mod tests;
