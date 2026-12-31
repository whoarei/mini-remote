//! Bound the one-shot agent interface to a fixed set of operations. A
//! controller never selects a Windows device path, driver ID or pipe.
use super::{call, Desktop};
use crate::virtual_screen::Snapshot;
use anyhow::{ensure, Context, Result};
use mini_core::{DisplayMode, VirtualKind, VirtualLifecycle, MAX_VIRTUAL};
use std::sync::Mutex;

const VIRTUAL_OUTPUT: i32 = 14;
const PROBE: i32 = 0;
const ADD: i32 = 1;
const REMOVE: i32 = 2;
const KEEP: i32 = 3;
const AUTO: i32 = 4;
const RESIZE: i32 = 5;
const CLEANUP: i32 = 6;

pub fn virtual_driver_ready() -> bool {
    command(PROBE, 0, 0, None).is_ok_and(|state| state[2] >= 0)
}

// Only the interactive app may activate the signed-in user's browser.
pub fn open_driver_page() -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            window: *mut std::ffi::c_void,
            verb: *const u16,
            file: *const u16,
            args: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }
    use std::ptr::{null, null_mut};
    if crate::unattended() || !crate::desktop_available() {
        return false;
    }
    let url: Vec<_> = mini_core::VIRTUAL_DRIVER_PAGE
        .encode_utf16()
        .chain([0])
        .collect();
    let open: Vec<_> = "open".encode_utf16().chain([0]).collect();
    unsafe { ShellExecuteW(null_mut(), open.as_ptr(), url.as_ptr(), null(), null(), 1) > 32 }
}

extern "C" {
    fn win_virtual_output(fields: *const i32, out: *mut i32) -> i32;
}

fn command(op: i32, slot: u8, token: u32, mode: Option<DisplayMode>) -> Result<[i32; 10]> {
    let (w, h, hz) = mode.map_or((0, 0, 0), |m| {
        (i32::from(m.w), i32::from(m.h), i32::from(m.hz))
    });
    let request = [
        VIRTUAL_OUTPUT,
        op,
        i32::from(slot),
        token as i32,
        w,
        h,
        hz,
        0,
        0,
        0,
    ];
    let mut fields = [0; 10];
    let n = if crate::unattended() {
        let mut bytes = [0u8; 40];
        let size = call(&request, &mut bytes);
        for (f, b) in fields.iter_mut().zip(bytes.chunks_exact(4)) {
            *f = i32::from_le_bytes(b.try_into()?);
        }
        size
    } else {
        unsafe { win_virtual_output(request.as_ptr(), fields.as_mut_ptr()) }
    };
    ensure!(n == 40, "no compatible virtual display");
    Ok(fields)
}

// The Windows access service multiplexes its connections on one agent.
// Admission is counted before signaling to cover reconnects and handoffs.
static CONNECTIONS: Mutex<usize> = Mutex::new(0);
pub(crate) struct Lease;
impl Lease {
    pub(crate) fn acquire() -> Result<Option<Self>> {
        *CONNECTIONS.lock().unwrap() += 1;
        Ok(Some(Self))
    }
    pub(crate) fn exclusive(&self, f: impl FnOnce() -> Result<()>) -> Result<()> {
        let count = CONNECTIONS.lock().unwrap();
        ensure!(*count == 1, "another remote connection");
        f()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut count = CONNECTIONS.lock().unwrap();
        *count -= 1;
        if *count == 0 {
            let _ = command(CLEANUP, 0, 0, None);
        }
    }
}

impl Desktop {
    pub(crate) fn virtual_supported() -> bool {
        true
    }
    pub(crate) fn prepare_headless(&self) {
        if self.monitors().is_ok_and(|v| v.is_empty()) {
            if let Err(error) = self.create_screen() {
                mini_core::telemetry::failure("headless_unavailable", &error);
            }
        }
    }
    pub(crate) fn screen_status(&self, preferred: u8) -> Result<Snapshot> {
        let [slot, mask, can_create, keep, token, x, y, w, h, hz] =
            command(PROBE, preferred, 0, None)?;
        if mask == 0 {
            ensure!(matches!(can_create, -1 | 1));
            let mut status = Snapshot::available();
            status.lifecycle.can_create = can_create == 1;
            return Ok(status);
        }
        let list = self.monitors()?;
        let mode = DisplayMode {
            w: w.try_into()?,
            h: h.try_into()?,
            hz: hz.try_into()?,
        };
        let display = list
            .iter()
            .find(|m| (m.x, m.y, m.w, m.h) == (x, y, w as u32, h as u32))
            .context("monitor not active")?
            .id;
        let lifecycle = VirtualLifecycle {
            kind: if list.len() == 1 {
                VirtualKind::Headless
            } else {
                VirtualKind::Extension
            },
            slot: slot.try_into()?,
            present: mask.try_into()?,
            keep: keep == 1,
            display: display.try_into()?,
            can_create: can_create == 1 && list.len() < 16,
            paced: false,
        };
        ensure!(lifecycle.valid() && token != 0 && mode.valid());
        Ok(Snapshot {
            mode: Some(mode),
            lifecycle,
            identity: u64::from(token as u32),
            scanout: false,
        })
    }
    pub(crate) fn create_screen(&self) -> Result<u8> {
        let id = u8::try_from(command(ADD, 0, 0, None)?[0])?;
        ensure!((1..=MAX_VIRTUAL).contains(&id));
        Ok(id)
    }
    pub(crate) fn destroy_screen(&self, current: Snapshot) -> Result<()> {
        command(
            REMOVE,
            current.lifecycle.slot,
            current.identity.try_into()?,
            None,
        )?;
        Ok(())
    }
    pub(crate) fn set_retention(&self, current: Snapshot, keep: bool) -> Result<()> {
        command(
            if keep { KEEP } else { AUTO },
            current.lifecycle.slot,
            current.identity.try_into()?,
            None,
        )?;
        Ok(())
    }
    pub(crate) fn set_screen_mode(&self, current: Snapshot, mode: DisplayMode) -> Result<()> {
        ensure!(mode.valid() && self.screen_status(current.lifecycle.slot)? == current);
        command(
            RESIZE,
            current.lifecycle.slot,
            current.identity.try_into()?,
            Some(mode),
        )?;
        Ok(())
    }
}
