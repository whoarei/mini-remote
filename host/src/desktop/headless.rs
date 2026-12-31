//! Request a real RK3588 scanout for the existing X session. A synthetic
//! monitor rectangle alone supplies neither a greeter window nor a KMS plane.
use super::Desktop;
use anyhow::{ensure, Context, Result};
use mini_core::telemetry;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::OnceLock,
    time::{Duration, Instant},
};
use x11rb::protocol::randr;

pub(super) fn request_output() -> Result<()> {
    request(4)
}

pub(super) fn retain_output() -> Result<()> {
    request(8)
}

fn request(operation: u8) -> Result<()> {
    let state = crate::access::desktop_state();
    ensure!(!state.transitioning, "desktop transition");
    let mut socket = UnixStream::connect("/run/mini-remote/capture.sock")?;
    socket.set_write_timeout(Some(Duration::from_millis(150)))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    // Same nine LE fields as a capture request, with no geometry or codec.
    // Preparation and retention never carry connector or mode parameters.
    let mut header = [0u8; 36];
    header[32] = operation;
    let session = crate::capture::login_session().filter(|_| state.locked);
    if session.is_some() {
        header[32] |= 2;
    }
    socket.write_all(&header)?;
    if let Some(id) = session {
        socket.write_all(&[id.len() as u8])?;
        socket.write_all(id.as_bytes())?;
    }
    let mut ack = [0];
    socket.read_exact(&mut ack)?;
    ensure!(ack == [1] && state == crate::access::desktop_state());
    Ok(())
}

impl Desktop {
    pub(crate) fn virtual_supported() -> bool {
        Self::headless_supported() || crate::capture::Backend.software()
    }

    pub(crate) fn headless_supported() -> bool {
        static RK3588: OnceLock<bool> = OnceLock::new();
        *RK3588.get_or_init(|| {
            cfg!(target_arch = "aarch64")
                && std::env::var_os("MINI_CAPTURE_SOCKET").is_none()
                && !crate::capture::Backend.software()
                && std::fs::read("/sys/firmware/devicetree/base/compatible")
                    .is_ok_and(|data| data.split(|b| *b == 0).any(|s| s == b"rockchip,rk3588"))
        })
    }

    pub(crate) fn prepare_headless(&self) {
        if !Self::headless_supported() {
            if crate::capture::Backend.software() {
                if let Err(e) = self.prepare_logical() {
                    telemetry::failure("headless_unavailable", &e);
                }
            }
            return;
        }
        if let Err(e) = self.enable_output() {
            telemetry::failure("headless_unavailable", &e);
        }
    }

    fn enable_output(&self) -> Result<()> {
        let state = crate::access::desktop_state();
        self.remove_orphan_extension()?;
        request_output()?;
        // Normally the greeter or desktop handles the hotplug. Some leave a
        // previously disabled output off, even with a preferred mode available.
        let start = Instant::now();
        let mut configured = false;
        loop {
            ensure!(crate::active() && state == crate::access::desktop_state());
            let displays = self.monitors()?;
            if !displays.is_empty() {
                self.mark_headless()?;
                telemetry::log(
                    "headless_ready",
                    serde_json::json!({"elapsed_ms":start.elapsed().as_millis(),"configured":configured}),
                );
                return Ok(());
            }
            ensure!(start.elapsed() < Duration::from_millis(1200), "no scanout");
            if !configured && start.elapsed() >= Duration::from_millis(350) {
                self.configure_output()?;
                configured = true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn configure_output(&self) -> Result<()> {
        let resources = randr::get_screen_resources(&self.x, self.root)?.reply()?;
        let stamp = resources.config_timestamp;
        let mut target = None;
        for &output in &resources.outputs {
            let info = randr::get_output_info(&self.x, output, stamp)?.reply()?;
            ensure!(info.status == randr::SetConfig::SUCCESS);
            if info.crtc != 0 {
                return Ok(()); // The desktop has already selected a layout.
            }
            if info.name == b"HDMI-1" && info.connection == randr::Connection::CONNECTED {
                target = Some((output, info));
            } else {
                ensure!(info.connection == randr::Connection::DISCONNECTED);
            }
        }
        let (output, info) = target.context("no HDMI-1")?;
        let &crtc = info.crtcs.first().context("no CRTC")?;
        let mode = resources
            .modes
            .iter()
            .find(|m| Some(&m.id) == info.modes.first())
            .context("no HDMI mode")?;
        let (w, h) = (mode.width, mode.height);
        let mm = |pixels: u16| (u32::from(pixels) * 254 + 480) / 960;
        randr::set_screen_size(&self.x, self.root, w, h, mm(w), mm(h))?.check()?;
        let result = randr::set_crtc_config(
            &self.x,
            crtc,
            x11rb::CURRENT_TIME,
            stamp,
            0,
            0,
            mode.id,
            randr::Rotation::ROTATE0,
            &[output],
        )?
        .reply()?;
        ensure!(
            result.status == randr::SetConfig::SUCCESS,
            "HDMI mode rejected"
        );
        Ok(())
    }
}
