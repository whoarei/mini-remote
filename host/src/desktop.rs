use crate::input::Held;
mod headless;
mod virtual_output;
pub(super) use crate::virtual_screen::Managed;
use anyhow::{ensure, Result};
use mini_core::Display;
use std::time::{Duration, Instant};
pub(super) use virtual_output::Lease;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        dpms::{self, DPMSMode},
        randr, screensaver, xfixes,
        xproto::{self, ConnectionExt},
        xtest, Event,
    },
    rust_connection::RustConnection,
};

fn sleeping_level(enabled: bool, level: DPMSMode) -> Option<&'static str> {
    match (enabled, level) {
        (true, DPMSMode::STANDBY) => Some("standby"),
        (true, DPMSMode::SUSPEND) => Some("suspend"),
        (true, DPMSMode::OFF) => Some("off"),
        _ => None,
    }
}

pub struct Desktop {
    x: RustConnection,
    root: u32,
    pub list: Vec<Display>,
    held: Held,
    cursor_events: Option<bool>,
    cursor_dirty: bool,
    cursor_theme: bool,
    timers_suspended: bool,
    next_power_check: Option<Instant>,
    output: virtual_output::State,
    pub(crate) screen: crate::virtual_screen::Screen,
}
impl Desktop {
    pub fn open() -> Result<Self> {
        Self::open_with_output(false)
    }
    pub(super) fn open_with_output(allow_headless: bool) -> Result<Self> {
        let mut d = Self::connect()?;
        if allow_headless {
            if let Err(e) = d.reconcile_virtual() {
                mini_core::telemetry::failure("virtual_relayout_failed", &e);
            }
        }
        d.list = d.monitors()?;
        if allow_headless && d.list.is_empty() {
            d.prepare_headless();
            d.list = d.monitors()?;
        }
        ensure!(!d.list.is_empty(), "no display");
        Ok(d)
    }
    fn connect() -> Result<Self> {
        let (x, n) = x11rb::connect(None)?;
        let root = x.setup().roots[n].root;
        // Subscribe before taking the snapshot. A denied subscription still
        // leaves the periodic layout check in the session loop.
        use randr::NotifyMask as Mask;
        let mask =
            Mask::SCREEN_CHANGE | Mask::CRTC_CHANGE | Mask::OUTPUT_CHANGE | Mask::RESOURCE_CHANGE;
        if randr::select_input(&x, root, mask)?.check().is_err() {
            mini_core::telemetry::log("layout_events_unavailable", serde_json::json!({}));
        }
        Ok(Self {
            x,
            root,
            list: vec![],
            held: Held::default(),
            cursor_events: None,
            cursor_dirty: true,
            cursor_theme: false,
            timers_suspended: false,
            next_power_check: None,
            output: virtual_output::State::default(),
            screen: Default::default(),
        })
    }
    // Each controller has its own X connection. X11 counts these requests
    // independently and drops them on client death, even across host processes.
    fn suspend_timers(&self) -> Result<bool> {
        if self
            .x
            .extension_information(screensaver::X11_EXTENSION_NAME)?
            .is_none()
        {
            return Ok(false);
        }
        let v = screensaver::query_version(&self.x, 1, 1)?.reply()?;
        if (v.server_major_version, v.server_minor_version) < (1, 1) {
            return Ok(false);
        }
        screensaver::suspend(&self.x, 1)?.check()?;
        Ok(true)
    }
    pub fn keep_display_on(&mut self) {
        if !self.timers_suspended {
            match self.suspend_timers() {
                Ok(held) => self.timers_suspended = held,
                Err(e) => mini_core::telemetry::failure("display_inhibit_failed", &e),
            }
        }
        match self.dpms_capable() {
            Ok(true) => self.next_power_check = Some(Instant::now()),
            Ok(false) => {}
            Err(e) => mini_core::telemetry::failure("display_wake_failed", &e),
        }
        mini_core::telemetry::log(
            "display_keep_on",
            serde_json::json!({
                "inhibited": self.timers_suspended, "dpms": self.next_power_check.is_some()
            }),
        );
        self.maintain_display();
    }
    fn dpms_capable(&self) -> Result<bool> {
        Ok(self
            .x
            .extension_information(dpms::X11_EXTENSION_NAME)?
            .is_some()
            && dpms::capable(&self.x)?.reply()?.capable)
    }
    // Desktop power managers can explicitly force DPMS Off even with the
    // idle timers suspended. Recover before the one-second framebuffer timeout.
    pub fn maintain_display(&mut self) {
        let Some(due) = self.next_power_check else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        self.next_power_check = Some(Instant::now() + Duration::from_millis(250));
        match self.wake_display() {
            Ok(Some(from)) => {
                mini_core::telemetry::log("display_wake", serde_json::json!({"from":from}))
            }
            Ok(None) => {}
            Err(e) => {
                mini_core::telemetry::failure("display_wake_failed", &e);
                self.next_power_check = Some(Instant::now() + Duration::from_secs(5));
            }
        }
    }
    fn wake_display(&self) -> Result<Option<&'static str>> {
        let info = dpms::info(&self.x)?.reply()?;
        let level = sleeping_level(info.state, info.power_level);
        if level.is_some() {
            // Finish the X request before the capture worker looks for a KMS plane.
            dpms::force_level(&self.x, DPMSMode::ON)?.check()?;
        }
        Ok(level)
    }
    pub fn layout_event(&mut self) -> Result<bool> {
        let mut changed = false;
        // Coalesce a burst of notifications, but never starve the media loop.
        for _ in 0..32 {
            let Some(event) = self.x.poll_for_event()? else {
                break;
            };
            self.cursor_dirty |= matches!(event, Event::XfixesCursorNotify(_));
            changed |= matches!(
                event,
                Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_)
            );
        }
        Ok(changed)
    }
    pub fn monitors(&self) -> Result<Vec<Display>> {
        let mut r = randr::get_monitors(&self.x, self.root, true)?
            .reply()?
            .monitors;
        // An output-less monitor cannot supply a DRM plane on its own.
        // Let the usual no-display recovery create a real scanout.
        if self.hardware_output() && r.iter().all(|m| m.outputs.is_empty()) {
            return Ok(Vec::new());
        }
        r.sort_by_key(|m| (m.x, m.y));
        let list: Vec<_> = r
            .into_iter()
            .enumerate()
            .map(|(i, m)| Display {
                id: i as u32 + 1,
                primary: m.primary,
                x: m.x.into(),
                y: m.y.into(),
                w: m.width.into(),
                h: m.height.into(),
            })
            .collect();
        Ok(list)
    }
    pub fn dual(&self) -> bool {
        self.list.len() == 2
            && self.list[0].y == self.list[1].y
            && self.list[0].w == self.list[1].w
            && self.list[0].h == self.list[1].h
            && self.list[0].x + self.list[0].w as i32 == self.list[1].x
    }
    fn custom_cursor_theme(&self) -> bool {
        use xproto::AtomEnum;
        let custom = |s: &str| !matches!(s.trim(), "" | "default" | "Adwaita");
        if let Ok(name) = std::env::var("XCURSOR_THEME") {
            return custom(&name);
        }
        self.x
            .get_property(
                false,
                self.root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                16384,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| {
                String::from_utf8_lossy(&r.value).lines().any(|line| {
                    line.split_once(':')
                        .is_some_and(|(key, value)| key.trim() == "Xcursor.theme" && custom(value))
                })
            })
    }
    fn subscribe_cursor(&self) -> Result<()> {
        let version = xfixes::query_version(&self.x, 4, 0)?.reply()?;
        ensure!(version.major_version >= 2);
        xfixes::select_cursor_input(&self.x, self.root, xfixes::CursorNotifyMask::DISPLAY_CURSOR)?
            .check()?;
        Ok(())
    }
    pub fn cursor_shape(&mut self, force: bool) -> Option<crate::input::CursorSample> {
        use crate::input::CursorSample;
        use mini_core::cursor::{Bitmap, Shape, SIDE};
        if self.cursor_events.is_none() {
            self.cursor_events = Some(self.subscribe_cursor().is_ok());
        }
        if self.cursor_events != Some(true) {
            return None;
        }
        if force {
            self.cursor_theme = self.custom_cursor_theme();
        }
        if !force && !self.cursor_dirty {
            return Some(CursorSample {
                point: self.cursor().ok()??,
                change: None,
            });
        }
        let c = xfixes::get_cursor_image_and_name(&self.x)
            .ok()?
            .reply()
            .ok()?;
        self.cursor_dirty = false;
        let shape = match c.name.as_slice() {
            b"default" | b"arrow" | b"left_ptr" => Some(Shape::Arrow),
            b"text" | b"xterm" => Some(Shape::Text),
            b"pointer" | b"hand1" | b"hand2" => Some(Shape::Hand),
            b"wait" | b"watch" => Some(Shape::Wait),
            b"progress" | b"left_ptr_watch" => Some(Shape::Busy),
            b"cross" | b"crosshair" => Some(Shape::Cross),
            b"help" | b"question_arrow" => Some(Shape::Help),
            b"move" | b"fleur" | b"all-scroll" => Some(Shape::Move),
            b"no-drop" | b"not-allowed" => Some(Shape::Forbidden),
            b"ew-resize" | b"sb_h_double_arrow" | b"col-resize" => Some(Shape::Horizontal),
            b"ns-resize" | b"sb_v_double_arrow" | b"row-resize" => Some(Shape::Vertical),
            b"nwse-resize" => Some(Shape::Nwse),
            b"nesw-resize" => Some(Shape::Nesw),
            _ => None,
        };
        let change = if c.cursor_image.iter().all(|p| p >> 24 == 0) {
            (Shape::Hidden, None)
        } else if let Some(shape) = shape.filter(|_| !self.cursor_theme) {
            (shape, None)
        } else if c.width as usize <= SIDE && c.height as usize <= SIDE {
            let mut rgba = Vec::with_capacity(c.cursor_image.len() * 4);
            for p in c.cursor_image {
                let [a, r, g, b] = p.to_be_bytes();
                let channel =
                    |v: u8| ((v as u16 * 255 + a as u16 / 2) / a.max(1) as u16).min(255) as u8;
                rgba.extend_from_slice(&[channel(r), channel(g), channel(b), a]);
            }
            (
                shape.unwrap_or(Shape::Arrow),
                Bitmap::new(c.width, c.height, c.xhot, c.yhot, rgba),
            )
        } else {
            (shape.unwrap_or(Shape::Arrow), None)
        };
        Some(CursorSample {
            point: (c.x.into(), c.y.into()),
            change: Some(change),
        })
    }
    pub fn cursor(&self) -> Result<Option<(i32, i32)>> {
        let p = self.x.query_pointer(self.root)?.reply()?;
        Ok(Some((p.root_x.into(), p.root_y.into())))
    }
    pub fn mouse(
        &mut self,
        id: u32,
        x: u16,
        y: u16,
        btn: u8,
        down: bool,
    ) -> Result<Option<(i32, i32)>> {
        if (1..=3).contains(&btn) && !down && !self.held.has_button(btn) {
            return Ok(None);
        }
        let d = self
            .list
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow::anyhow!("bad display"))?;
        let (rx, ry) = d.map(x, y);
        xtest::fake_input(
            &self.x,
            xproto::MOTION_NOTIFY_EVENT,
            0,
            0,
            self.root,
            rx.try_into()?,
            ry.try_into()?,
            0,
        )?;
        match btn {
            0 => self.x.flush()?,
            1..=3 => self.inject(false, btn, down)?,
            4..=7 => {
                self.inject(false, btn, true)?;
                self.inject(false, btn, false)?
            }
            _ => {}
        }
        Ok(Some((rx, ry)))
    }
    pub fn key(&mut self, scan: u16, down: bool) -> Result<()> {
        // PC set 1 scan codes; extended keys have bit 8 set by the Windows client.
        let code = match scan {
            1..=83 | 86..=88 => scan as u8,
            0x11c => 96,
            0x11d => 97,
            0x135 => 98,
            0x137 => 99,
            0x138 => 100,
            0x147 => 102,
            0x148 => 103,
            0x149 => 104,
            0x14b => 105,
            0x14d => 106,
            0x14f => 107,
            0x150 => 108,
            0x151 => 109,
            0x152 => 110,
            0x153 => 111,
            0x15b => 125,
            0x15c => 126,
            0x15d => 127,
            _ => return Ok(()),
        };
        self.inject(true, code + 8, down)
    }
    fn inject(&mut self, key: bool, n: u8, down: bool) -> Result<()> {
        self.held.toggle((key, n.into()), down, || {
            let ty = match (key, down) {
                (true, true) => 2,
                (true, false) => 3,
                (false, true) => 4,
                (false, false) => 5,
            };
            xtest::fake_input(&self.x, ty, n, 0, 0, 0, 0, 0)?;
            self.x.flush()?;
            Ok(())
        })
    }
    pub fn input_held(&self) -> bool {
        !self.held.is_empty()
    }
    pub fn left_held(&self) -> bool {
        self.held.has_button(1)
    }
    pub fn release(&mut self) {
        // LightDM can leave the same X server running for the new account.
        // Drop local ownership without sending releases into that desktop.
        if crate::access::handoff::leaving() {
            self.held = Held::default();
            return;
        }
        for (key, n) in self.held.controls() {
            let _ = self.inject(key, n as u8, false);
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        self.finish_output();
        self.finish_virtual();
        self.release();
        if self.timers_suspended {
            // Release only our own hold. Never overwrite the user's timeouts.
            if let Ok(cookie) = screensaver::suspend(&self.x, 0) {
                let _ = cookie.check();
            }
        }
        if self.timers_suspended || self.next_power_check.is_some() {
            mini_core::telemetry::log("display_keep_on_end", serde_json::json!({}));
        }
    }
}

#[test]
fn wake_only_enabled_sleeping_outputs() {
    for level in [DPMSMode::STANDBY, DPMSMode::SUSPEND, DPMSMode::OFF] {
        assert!(sleeping_level(true, level).is_some());
        assert!(sleeping_level(false, level).is_none());
    }
    assert_eq!(sleeping_level(true, DPMSMode::ON), None);
    assert_eq!(sleeping_level(true, DPMSMode::from(99u16)), None);
}

#[test]
#[ignore = "requires an idle X11 test display already in DPMS Off"]
fn wake_sleeping_display() -> Result<()> {
    // Opening the desktop for display enumeration must not turn it on.
    let mut desktop = Desktop::open()?;
    assert!(dpms::info(&desktop.x)?.reply()?.power_level == DPMSMode::OFF);
    desktop.keep_display_on();
    assert!(dpms::info(&desktop.x)?.reply()?.power_level == DPMSMode::ON);
    assert_eq!(desktop.wake_display()?, None);
    Ok(())
}

#[test]
#[ignore = "requires a disposable X server with DPMS Off timeout of one second"]
fn display_power_follows_controller_lifetime() -> Result<()> {
    use std::thread::sleep;
    let probe = Desktop::open()?;
    let level = || -> Result<_> { Ok(dpms::info(&probe.x)?.reply()?.power_level) };
    let timers = || -> Result<_> {
        let d = dpms::get_timeouts(&probe.x)?.reply()?;
        Ok((d.standby_timeout, d.suspend_timeout, d.off_timeout))
    };
    ensure!(timers()? == (0, 0, 1) && level()? == DPMSMode::OFF);
    let mut first = Desktop::open()?;
    let mut second = Desktop::open()?;
    first.keep_display_on();
    assert!(first.timers_suspended && level()? == DPMSMode::ON);
    second.keep_display_on();
    assert!(second.timers_suspended);
    drop(first);
    // Leave the fallback poll idle to exercise X11's per-client suspension.
    sleep(Duration::from_millis(1500));
    assert!(level()? == DPMSMode::ON);
    assert_eq!(timers()?, (0, 0, 1));
    // An explicit Off bypasses X11 timer suspension.
    dpms::force_level(&probe.x, DPMSMode::OFF)?.check()?;
    assert!(level()? == DPMSMode::OFF);
    second.maintain_display();
    assert!(level()? == DPMSMode::ON);
    drop(second);
    let deadline = Instant::now() + Duration::from_secs(4);
    while level()? != DPMSMode::OFF {
        ensure!(Instant::now() < deadline, "idle timeout did not resume");
        sleep(Duration::from_millis(50));
    }
    assert_eq!(timers()?, (0, 0, 1));
    Ok(())
}

#[test]
#[ignore = "run from build/test-cursor.py --capture in an isolated Xvfb"]
fn xfixes_capture_gtk_cursor() {
    let mut desktop = Desktop::open().unwrap();
    let sample = desktop.cursor_shape(true).unwrap();
    let (_, image) = sample.change.unwrap();
    let image = image.unwrap();
    assert_eq!((image.w, image.h, image.x, image.y), (32, 32, 9, 13));
    assert_eq!(&image.rgba[..8], &[255, 0, 0, 128, 0, 0, 255, 255]);
    assert!(desktop.cursor_shape(false).unwrap().change.is_none());
}
