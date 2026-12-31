//! A virtual monitor belongs to the X desktop, not to one encoder or viewer.
//! Store its identity and exit choice on the root window so they also survive
//! a restart of the user agent, but never a restart of X.
use super::*;
use crate::virtual_screen::Snapshot;
use mini_core::{VirtualKind, VirtualLifecycle, MAX_VIRTUAL};
use std::os::unix::fs::OpenOptionsExt;
use x11rb::{
    protocol::xproto::{AtomEnum, PropMode},
    wrapper::ConnectionExt as _,
};

const PROPERTY: &[u8] = b"_MINI_REMOTE_VIRTUAL_V2";
const COUNT: usize = MAX_VIRTUAL as usize;
const NAMES: [&[u8]; COUNT] = [b"MINI-REMOTE-1", b"MINI-REMOTE-2", b"MINI-REMOTE-3"];

// One shared lock per admitted control connection, including the handshake.
// The last one upgrades to exclusive before cleanup. A concurrent admission
// must get its snapshot either entirely before or entirely after removal.
pub(crate) struct Lease(fs::File);

impl Lease {
    pub(crate) fn acquire() -> Result<Option<Self>> {
        if !Desktop::virtual_supported() {
            return Ok(None);
        }
        let dir = mini_core::desktop::config_dir()?;
        fs::create_dir_all(&dir)?;
        Ok(Some(Self::open(&dir.join(".virtual-display.lock"))?))
    }

    fn open(path: &Path) -> Result<Self> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        file.lock_shared()?;
        Ok(Self(file))
    }

    fn last(&self) -> bool {
        self.0.unlock().is_ok() && self.0.try_lock().is_ok()
    }

    pub(crate) fn exclusive(&self, remove: impl FnOnce() -> Result<()>) -> Result<()> {
        // A failed flock upgrade may also drop our shared lock on Linux.
        // Keep new admissions out until the last screen has been disabled.
        let result = self
            .0
            .try_lock()
            .context("another remote connection")
            .and_then(|_| remove());
        self.0.lock_shared()?;
        result
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if !self.last() || crate::access::handoff::leaving() {
            return;
        }
        for delay in [0, 50, 150] {
            std::thread::sleep(Duration::from_millis(delay));
            match Desktop::connect().and_then(|d| d.cleanup_virtual()) {
                Ok(()) => return,
                Err(error) if delay == 150 => telemetry::failure("virtual_cleanup_failed", &error),
                Err(_) => (),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Scanout {
    output: u32,
    crtc: u32,
    mode: u32,
    keep: bool,
}

impl Scanout {
    fn matches(&self, out: &Output) -> bool {
        (self.output, self.crtc, self.mode) == (out.id, out.crtc, out.mode.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Logical {
    token: u64,
    mode: DisplayMode,
    keep: bool,
    x: i16,
    y: i16,
}
impl Logical {
    fn matches(self, m: &randr::MonitorInfo) -> bool {
        !m.primary
            && !m.automatic
            && m.outputs.is_empty()
            && (m.x, m.y, m.width, m.height) == (self.x, self.y, self.mode.w, self.mode.h)
    }
    fn monitor(self, name: u32) -> randr::MonitorInfo {
        randr::MonitorInfo {
            name,
            primary: false,
            automatic: false,
            x: self.x,
            y: self.y,
            width: self.mode.w,
            height: self.mode.h,
            width_in_millimeters: millimeters(self.mode.w),
            height_in_millimeters: millimeters(self.mode.h),
            outputs: vec![],
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Record {
    hdmi: Option<Scanout>,
    screens: [Option<Logical>; COUNT],
}

type Size = (u16, u16);

struct Layout {
    record: Record,
    base: Size,
    limit: Size,
    original: Size,
    names: [u32; COUNT],
    real: usize,
    scanout: Option<Output>,
}

impl Layout {
    fn mask(&self) -> u8 {
        self.record
            .screens
            .iter()
            .enumerate()
            .fold(u8::from(self.scanout.is_some()), |bits, (i, s)| {
                bits | (u8::from(s.is_some()) << i)
            })
    }

    // Stable slots are independent of the display indices, which RandR orders
    // spatially. Repack only our rectangles and leave all physical CRTCs alone.
    fn pack(&self, record: &mut Record) -> Result<Size> {
        let (mut width, mut height) = self.base;
        let (mut x, mut y) = (width, 0u16);
        for s in record.screens.iter_mut().flatten() {
            let (w, h) = (s.mode.w, s.mode.h);
            ensure!(s.mode.valid() && w <= self.limit.0);
            if x > self.limit.0 - w {
                x = 0;
                y = height;
            }
            ensure!(h <= self.limit.1 && y <= self.limit.1 - h);
            (s.x, s.y) = (x.try_into()?, y.try_into()?);
            x += w;
            width = width.max(x);
            height = height.max(y + h);
        }
        Ok((width, height))
    }

    fn addition(&self) -> Result<(u8, Record)> {
        let mask = self.mask();
        let i = (0..COUNT)
            .find(|i| mask & (1 << i) == 0)
            .context("monitor limit")?;
        ensure!(self.real + self.record.screens.iter().flatten().count() < 16);
        let mut next = self.record;
        if self.scanout.is_none() {
            next.hdmi = None;
        }
        let token = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos() as u64;
        let base = if self.real == 1 {
            self.base
        } else {
            (1920, 1080)
        };
        for (w, h) in [base, (1920, 1080), (1280, 720), (800, 600)] {
            let mode = DisplayMode {
                w,
                h,
                hz: if (w, h) == (3840, 2160) { 30 } else { 60 },
            };
            next.screens[i] = Some(Logical {
                token,
                mode,
                keep: false,
                x: 0,
                y: 0,
            });
            if self.pack(&mut next).is_ok() {
                return Ok((i as u8 + 1, next));
            }
        }
        anyhow::bail!("no room for a virtual monitor")
    }
}

impl Desktop {
    fn atom(&self, name: &[u8]) -> Result<u32> {
        Ok(self.x.intern_atom(false, name)?.reply()?.atom)
    }

    fn record(&self) -> Result<Record> {
        let data = self
            .x
            .get_property(
                false,
                self.root,
                self.atom(PROPERTY)?,
                AtomEnum::STRING,
                0,
                512,
            )?
            .reply()?;
        if data.type_ == 0 {
            return Ok(Record::default());
        }
        ensure!(data.format == 8 && data.bytes_after == 0);
        Ok(serde_json::from_slice(&data.value)?)
    }

    fn save_record(&self, record: Record) -> Result<()> {
        let prop = self.atom(PROPERTY)?;
        if record == Record::default() {
            self.x.delete_property(self.root, prop)?.check()?;
        } else {
            self.x
                .change_property8(
                    PropMode::REPLACE,
                    self.root,
                    prop,
                    AtomEnum::STRING,
                    &serde_json::to_vec(&record)?,
                )?
                .check()?;
        }
        Ok(())
    }

    pub(in crate::desktop) fn mark_headless(&self) -> Result<()> {
        let out = self.virtual_output()?;
        ensure!(self.hdmi()?.0 == Connector::Forced);
        let mut record = self.record()?;
        record.hdmi = Some(Scanout {
            output: out.id,
            crtc: out.crtc,
            mode: out.mode.id,
            keep: false,
        });
        self.save_record(record)
    }

    pub(super) fn commit_headless_mode(&self, before: &Output, after: u32) -> Result<()> {
        let mut record = self.record()?;
        let keep = record
            .hdmi
            .filter(|v| v.matches(before))
            .is_none_or(|v| v.keep);
        record.hdmi = Some(Scanout {
            output: before.id,
            crtc: before.crtc,
            mode: after,
            keep,
        });
        self.save_record(record)
    }

    fn logical_layout(&self) -> Result<Layout> {
        let version = randr::query_version(&self.x, 1, 5)?.reply()?;
        ensure!((version.major_version, version.minor_version) >= (1, 5));
        let record = self.record()?;
        let mut names = [0; COUNT];
        for (id, name) in names.iter_mut().zip(NAMES) {
            *id = self.atom(name)?;
        }
        let monitors = randr::get_monitors(&self.x, self.root, true)?
            .reply()?
            .monitors;
        let mut seen = [false; COUNT];
        let mut base = (0, 0);
        let mut real = 0;
        for m in &monitors {
            if let Some(i) = names.iter().position(|id| *id == m.name) {
                ensure!(
                    record.screens[i].is_some_and(|s| s.matches(m)),
                    "foreign virtual monitor"
                );
                seen[i] = true;
            } else {
                ensure!(m.x >= 0 && m.y >= 0 && !m.outputs.is_empty());
                base.0 = base
                    .0
                    .max((m.x as u16).checked_add(m.width).context("monitor width")?);
                base.1 = base.1.max(
                    (m.y as u16)
                        .checked_add(m.height)
                        .context("monitor height")?,
                );
                real += 1;
            }
        }
        ensure!(
            seen == record.screens.map(|v| v.is_some()),
            "monitor changed locally"
        );
        let g = self.x.get_geometry(self.root)?.reply()?;
        let range = randr::get_screen_size_range(&self.x, self.root)?.reply()?;
        let hardware = self.hardware_output();
        let cap = if hardware {
            (8192, 4320)
        } else {
            (16384, 8192)
        };
        let limit = (range.max_width.min(cap.0), range.max_height.min(cap.1));
        ensure!(base.0 <= limit.0 && base.1 <= limit.1);
        let scanout = if hardware && real == 1 && record.screens[0].is_none() {
            self.probe_output()?
        } else {
            None
        };
        Ok(Layout {
            record,
            base,
            limit,
            original: (g.width, g.height),
            names,
            real,
            scanout,
        })
    }

    fn commit_layout(&self, old: &Layout, mut next: Record) -> Result<()> {
        let size = old.pack(&mut next)?;
        // A last-screen removal leaves the root window allocated. RandR
        // disallows 0x0 roots, and no monitor remains to capture.
        let size = if size == (0, 0) { old.original } else { size };
        self.x.grab_server()?.check()?;
        let apply = || -> Result<()> {
            ensure!(self.record()? == old.record && self.logical_layout()?.base == old.base);
            let larger = (old.original.0.max(size.0), old.original.1.max(size.1));
            let changed = |i: usize| old.record.screens[i] != next.screens[i];
            let mut removed = [false; COUNT];
            let mut created = [false; COUNT];
            let result = (|| -> Result<()> {
                if larger != old.original {
                    self.resize_root(larger.0, larger.1)?;
                }
                for i in (0..COUNT).filter(|&i| changed(i)) {
                    if old.record.screens[i].is_some() {
                        randr::delete_monitor(&self.x, self.root, old.names[i])?.check()?;
                        removed[i] = true;
                    }
                }
                for i in (0..COUNT).filter(|&i| changed(i)) {
                    if let Some(s) = next.screens[i] {
                        randr::set_monitor(&self.x, self.root, s.monitor(old.names[i]))?.check()?;
                        created[i] = true;
                    }
                }
                if size != larger {
                    self.resize_root(size.0, size.1)?;
                }
                self.save_record(next)?;
                let actual = self.logical_layout()?;
                ensure!(actual.original == size && actual.record == next);
                Ok(())
            })();
            if result.is_err() {
                for (i, &attached) in created.iter().enumerate() {
                    if attached {
                        let _ = randr::delete_monitor(&self.x, self.root, old.names[i])?.check();
                    }
                }
                let _ = self.resize_root(old.original.0, old.original.1);
                for (i, &was_removed) in removed.iter().enumerate() {
                    if let Some(s) = old.record.screens[i].filter(|_| was_removed) {
                        let _ = randr::set_monitor(&self.x, self.root, s.monitor(old.names[i]))?
                            .check();
                    }
                }
                let _ = self.save_record(old.record);
            }
            result
        };
        let result = apply();
        self.x.ungrab_server()?.check()?;
        result
    }

    pub(in crate::desktop) fn prepare_logical(&self) -> Result<()> {
        ensure!(self.monitors()?.is_empty());
        self.create_screen().map(|_| ())
    }

    // A newly attached panel can occupy pixels that used to belong to an
    // output-less monitor. Never move a physical output to resolve that.
    pub(crate) fn reconcile_virtual(&self) -> Result<()> {
        if !Self::virtual_supported() || self.record()?.screens.iter().all(Option::is_none) {
            return Ok(());
        }
        let layout = self.logical_layout()?;
        if self.hardware_output() && layout.real == 0 {
            return Ok(());
        }
        let mut next = layout.record;
        let packed = layout.pack(&mut next)?;
        if next != layout.record || packed.0 > layout.original.0 || packed.1 > layout.original.1 {
            self.commit_layout(&layout, next)?;
        }
        Ok(())
    }

    pub(in crate::desktop) fn remove_orphan_extension(&self) -> Result<()> {
        let layout = self.logical_layout()?;
        if layout.real == 0 && layout.record.screens.iter().any(Option::is_some) {
            self.commit_layout(&layout, Record::default())?;
        }
        Ok(())
    }

    pub(crate) fn screen_status(&self, preferred: u8) -> Result<Snapshot> {
        let layout = self.logical_layout()?;
        let mask = layout.mask();
        let can_create = (!self.hardware_output() || layout.real != 0) && layout.addition().is_ok();
        if mask == 0 {
            ensure!(can_create);
            return Ok(Snapshot::available());
        }
        let slot = if (1..=MAX_VIRTUAL).contains(&preferred) && mask & (1 << (preferred - 1)) != 0 {
            preferred
        } else {
            mask.trailing_zeros() as u8 + 1
        };
        let list = self.monitors()?;
        let kind = if list.len() == 1 {
            VirtualKind::Headless
        } else {
            VirtualKind::Extension
        };
        let (mode, keep, identity, scanout, x, y) =
            if let Some(s) = layout.record.screens[usize::from(slot - 1)] {
                (Some(s.mode), s.keep, s.token, false, s.x, s.y)
            } else {
                let out = layout.scanout.context("missing scanout")?;
                let keep = layout
                    .record
                    .hdmi
                    .filter(|h| h.matches(&out))
                    .is_none_or(|h| h.keep);
                (
                    (list.len() == 1).then(|| dimensions(&out.mode)),
                    keep,
                    (u64::from(out.id) << 32) | u64::from(out.crtc),
                    true,
                    0,
                    0,
                )
            };
        let display = list
            .iter()
            .find(|m| m.x == i32::from(x) && m.y == i32::from(y))
            .context("monitor missing")?
            .id as u8;
        Ok(Snapshot {
            mode,
            identity,
            scanout,
            lifecycle: VirtualLifecycle {
                kind,
                slot,
                present: mask,
                can_create,
                display,
                keep,
                paced: !scanout,
            },
        })
    }

    pub(crate) fn create_screen(&self) -> Result<u8> {
        let _guard = CHANGING.try_lock().ok().context("mode busy")?;
        let layout = self.logical_layout()?;
        ensure!(!self.hardware_output() || layout.real != 0);
        let (slot, next) = layout.addition()?;
        self.commit_layout(&layout, next)?;
        Ok(slot)
    }

    pub(crate) fn set_screen_mode(&self, before: Snapshot, mode: DisplayMode) -> Result<()> {
        let slot = before.lifecycle.slot;
        ensure!(mode.valid() && !before.scanout && self.screen_status(slot)? == before);
        let layout = self.logical_layout()?;
        let mut next = layout.record;
        next.screens[usize::from(slot - 1)]
            .as_mut()
            .context("missing monitor")?
            .mode = mode;
        self.commit_layout(&layout, next)
    }

    pub(crate) fn set_retention(&self, before: Snapshot, keep: bool) -> Result<()> {
        let _guard = CHANGING.try_lock().ok().context("mode busy")?;
        let slot = before.lifecycle.slot;
        ensure!(self.screen_status(slot)? == before);
        let layout = self.logical_layout()?;
        let mut record = layout.record;
        if let Some(out) = layout.scanout {
            if keep {
                #[cfg(test)]
                let simulated = self.output.xvfb_drm.is_some();
                #[cfg(not(test))]
                let simulated = false;
                if !simulated {
                    if self.hdmi()?.0 == Connector::Retained {
                        super::super::headless::request_output()?;
                        randr::get_screen_resources(&self.x, self.root)?.reply()?;
                    }
                    super::super::headless::retain_output()?;
                }
                let current = self.virtual_output()?;
                ensure!(current.same_connector(&out) && current.mode.id == out.mode.id);
            }
            if before.scanout {
                record.hdmi = Some(Scanout {
                    output: out.id,
                    crtc: out.crtc,
                    mode: out.mode.id,
                    keep,
                });
            }
        }
        if !before.scanout {
            record.screens[usize::from(slot - 1)]
                .as_mut()
                .context("missing monitor")?
                .keep = keep;
        }
        self.save_record(record)
    }

    fn disable_scanout(&self, mut record: Record, expected: Scanout) -> Result<()> {
        let out = self.virtual_output()?;
        ensure!(expected.matches(&out) && record.screens.iter().all(Option::is_none));
        let result = randr::set_crtc_config(
            &self.x,
            out.crtc,
            x11rb::CURRENT_TIME,
            out.stamp,
            0,
            0,
            0,
            randr::Rotation::ROTATE0,
            &[],
        )?
        .reply()?;
        ensure!(result.status == randr::SetConfig::SUCCESS);
        if out.ours {
            self.remove_mode(out.id, out.mode.id);
        }
        record.hdmi = None;
        if let Err(e) = self.save_record(record) {
            telemetry::failure("virtual_record_failed", &e);
        }
        Ok(())
    }

    pub(crate) fn destroy_screen(&self, before: Snapshot) -> Result<()> {
        let _guard = CHANGING.try_lock().ok().context("mode busy")?;
        let slot = before.lifecycle.slot;
        ensure!(self.screen_status(slot)? == before);
        let layout = self.logical_layout()?;
        let mut next = layout.record;
        if before.scanout {
            let out = layout.scanout.context("missing scanout")?;
            return self.disable_scanout(
                next,
                Scanout {
                    output: out.id,
                    crtc: out.crtc,
                    mode: out.mode.id,
                    keep: false,
                },
            );
        }
        next.screens[usize::from(slot - 1)] = None;
        self.commit_layout(&layout, next)
    }

    fn cleanup_virtual(&self) -> Result<()> {
        let record = self.record()?;
        if record == Record::default() {
            return Ok(());
        }
        let mut next = record;
        for slot in &mut next.screens {
            if slot.is_some_and(|s| !s.keep) {
                *slot = None;
            }
        }
        if next != record {
            self.commit_layout(&self.logical_layout()?, next)?;
        }
        if let Some(h) = next
            .hdmi
            .filter(|h| !h.keep && next.screens.iter().all(Option::is_none))
        {
            if self.hardware_output() && self.probe_output()?.is_some_and(|o| h.matches(&o)) {
                self.disable_scanout(next, h)?;
            }
        }
        Ok(())
    }

    pub(crate) fn logical_rate(d: &mini_core::Display) -> Option<u32> {
        if !Self::virtual_supported() {
            return None;
        }
        let desktop = Self::connect().ok()?;
        let record = desktop.record().ok()?;
        let s = record.screens.into_iter().flatten().find(|s| {
            (
                i32::from(s.x),
                i32::from(s.y),
                u32::from(s.mode.w),
                u32::from(s.mode.h),
            ) == (d.x, d.y, d.w, d.h)
        })?;
        s.mode.valid().then_some(u32::from(s.mode.hz))
    }
}

#[cfg(test)]
mod tests;
