use crate::input::Held;
use anyhow::{ensure, Result};
use mini_core::Display;
use x11rb::{
    connection::Connection,
    protocol::{
        randr,
        xproto::{self, ConnectionExt},
        xtest, Event,
    },
    rust_connection::RustConnection,
};

pub struct Desktop {
    x: RustConnection,
    root: u32,
    pub list: Vec<Display>,
    held: Held,
}
impl Desktop {
    pub fn open() -> Result<Self> {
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
        let mut d = Self {
            x,
            root,
            list: vec![],
            held: Held::default(),
        };
        d.list = d.monitors()?;
        ensure!(!d.list.is_empty(), "no display");
        Ok(d)
    }
    pub fn layout_event(&mut self) -> Result<bool> {
        let mut changed = false;
        // Coalesce a burst of notifications, but never starve the media loop.
        for _ in 0..32 {
            let Some(event) = self.x.poll_for_event()? else {
                break;
            };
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
        self.release()
    }
}
