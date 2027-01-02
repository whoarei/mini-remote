mod access;
#[cfg(unix)]
mod capture;
mod control;
pub mod file_viewer;
mod files;
#[cfg(windows)]
pub use files::{clipboard_files, write_files};
#[cfg(unix)]
mod desktop;
#[cfg(windows)]
use windows as desktop;
mod input;
mod layout;
#[cfg(unix)]
mod physical;
mod text;
mod virtual_screen;
#[cfg(windows)]
pub use text::{clipboard_read, clipboard_sequence, clipboard_write, clipboard_write_checked};
mod shared;
use shared::{Subscription, Update};
#[cfg(unix)]
mod view;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use access::system;

fn unattended() -> bool {
    #[cfg(windows)]
    return system::running();
    #[cfg(unix)]
    false
}
#[cfg(unix)]
use anyhow::Context;
use anyhow::{ensure, Result};
#[cfg(unix)]
use capture::{Backend, Video, VideoBackend};
#[cfg(unix)]
use desktop::Desktop;
use mini_core::{
    rtc::Peer,
    signaling::*,
    telemetry::{init, log},
    Msg,
};
use serde_json::json;
use std::{
    net::Ipv4Addr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
pub use windows::{open_driver_page, virtual_driver_ready};
#[cfg(windows)]
use windows::{Backend, Desktop, Video, VideoBackend};
static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}
fn active() -> bool {
    #[cfg(unix)]
    if access::handoff::leaving() {
        return false;
    }
    #[cfg(windows)]
    if !windows::available() {
        return false;
    }
    !STOP.load(Ordering::Relaxed)
}
#[cfg(unix)]
fn run() -> Result<()> {
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as usize);
        libc::signal(libc::SIGINT, stop as *const () as usize);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    if let Some(action) = std::env::args().nth(1).filter(|a| a.starts_with("--")) {
        if action == "--audio-settings" {
            let settings = mini_core::audio::settings();
            let displays = Desktop::open().map(|d| d.list.clone()).unwrap_or_default();
            println!(
                "{}",
                json!({"config":settings.config,"devices":settings.devices,"displays":displays,
                    "codecs":if Backend.supports_hevc() { &["h264", "h265"][..] } else { &["h264"][..] }})
            );
            return Ok(());
        }
        if action == "--audio-save" {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            return mini_core::audio::save(&serde_json::from_str(&line)?);
        }
        if action == "--view" {
            return view::run();
        }
        return access::configure(&action);
    }
    let ip = std::env::args()
        .nth(1)
        .context("provide local IPv4 address")?
        .parse::<Ipv4Addr>()?;
    serve(ip)
}
#[cfg(windows)]
pub fn desktop_available() -> bool {
    extern "C" {
        fn win_desktop_unlocked() -> bool;
    }
    unsafe { win_desktop_unlocked() }
}
#[cfg(windows)]
pub fn windows_host(ip: Ipv4Addr) -> Result<()> {
    init("host");
    if std::env::args().any(|a| a == "--service-ui") {
        return system::desktop(ip);
    }
    serve(ip)
}
fn serve(ip: Ipv4Addr) -> Result<()> {
    ensure!(
        mini_core::desktop::local().addresses.contains(&ip) && active(),
        "IPv4 interface or desktop unavailable"
    );
    access::serve(ip)
}

fn open_desktop() -> Result<Desktop> {
    Desktop::open().inspect_err(|e| mini_core::telemetry::failure("layout_unavailable", e))
}

impl Desktop {
    // Cancel the shell's move operation BEFORE the mouse-up. A drag out of
    // the viewer is always a copy and must not move or delete the original.
    fn cancel_drag(&mut self) {
        if self.left_held() {
            let _ = self.key(1, true);
            let _ = self.key(1, false);
            self.release();
        }
    }
}

fn layout_changed(
    expected: &[mini_core::Display],
    actual: &[mini_core::Display],
    phase: &str,
) -> bool {
    if actual != expected {
        log(
            "layout_changed",
            json!({"phase":phase, "before":expected, "after":actual}),
        );
        return true;
    }
    false
}

fn check_layout(
    expected: &[mini_core::Display],
    actual: &[mini_core::Display],
    phase: &str,
) -> Result<()> {
    ensure!(
        !layout_changed(expected, actual, phase),
        "layout changed; reconnect to authorize"
    );
    Ok(())
}

fn session(
    ip: Ipv4Addr,
    remote: Ipv4Addr,
    link: Signal,
    list: Vec<mini_core::Display>,
    id: u64,
    control: &access::Control,
) -> Result<()> {
    log("admitted", json!({"display_count":list.len()}));
    let modern = link.modern;
    let screen = link.screen.clone();
    let running = || {
        active()
            && !control.cancelled.load(Ordering::Acquire)
            && control.admission == access::desktop_state()
    };
    let identity = link.identity();
    #[cfg(windows)]
    let tcp_files = !unattended()
        || control
            .ui
            .as_ref()
            .is_some_and(|ui| ui.tcp_files.load(Ordering::Acquire));
    #[cfg(unix)]
    let tcp_files = true;
    #[cfg(windows)]
    let file_reads = !unattended()
        || control
            .ui
            .as_ref()
            .is_some_and(|ui| ui.file_reads.load(Ordering::Acquire));
    #[cfg(unix)]
    let file_reads = true;
    let peer = Peer::connect_with_files(link, true, ip, remote, tcp_files, file_reads, running)?;
    control.signaling.lock().unwrap().take();
    if screen.is_none() && !peer.input_control {
        return upgrade_notice(&peer, running);
    }
    let d = open_desktop()?;
    ensure!(running(), "signaling stopped");
    check_layout(&list, &d.list, "handshake")?;
    let _controller = screen
        .is_none()
        .then(|| mini_core::local_edit::Signal::Controller.hold())
        .transpose()?;
    control.connected()?;
    let _history = (!unattended()).then(|| {
        mini_core::storage::history::ConnectionLog::start(remote, false, identity.clone())
    });
    #[cfg(windows)]
    if let Some(ui) = &control.ui {
        ui.history(id, remote, identity);
    }
    log("session_connected", json!({}));
    #[cfg(windows)]
    windows::connected(id);
    println!("CONNECTED {id}");
    let mut timeline = Timeline::default();
    let result = stream(&peer, d, id, modern, control, screen, &mut timeline);
    if result.is_err()
        && peer.handoff
        && modern
        && timeline.epoch != 0
        && control.lock_allowed.load(Ordering::Acquire)
        && !control.cancelled.load(Ordering::Acquire)
    {
        #[cfg(unix)]
        if let Some(origin) = &control.origin {
            return access::handoff::resume(&peer, origin, control, timeline, result);
        }
        #[cfg(windows)]
        if control.login.is_some() && !windows::locally_stopped() {
            // A mode change can stop the encoder before the WTS notification
            // tears down Winlogon. Never rebind on a layout change alone.
            let start = Instant::now();
            let mut ping = start;
            while windows::available() && start.elapsed() < Duration::from_millis(1500) {
                if control.cancelled.load(Ordering::Acquire) || !wait_desktop(&peer, &mut ping)? {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !windows::available() && !windows::locally_stopped() {
                return system::resume(&peer, id, control, timeline);
            }
        }
    }
    result
}

// Pre-0.38 viewers have no protocol error dialog and reject unknown messages.
// Only the notice exists on this connection. Never join the desktop or start capture.
fn upgrade_notice(peer: &Peer, running: impl Fn() -> bool) -> Result<()> {
    log("client_upgrade_required", json!({}));
    let (w, h) = (960, 540);
    peer.send(&Msg::Displays {
        list: vec![mini_core::Display {
            id: 1,
            primary: true,
            x: 0,
            y: 0,
            w,
            h,
        }],
        dual: false,
    })?;
    peer.send(&Msg::Ready {
        epoch: 1,
        id: 1,
        first: 0,
        w,
        h,
        quality: mini_core::Quality::Smooth,
        hevc: false,
        video: None,
    })?;
    // Android covers the video until the first decoded frame is acknowledged.
    // Confirm the synthetic display only. All input is discarded by poll_idle.
    let mut confirmed = false;
    let mut confirm = |epoch| {
        if epoch == 1 && !confirmed {
            peer.send(&Msg::Selected { epoch, id: 1 })?;
            confirmed = true;
        }
        Ok(())
    };
    let mut ping = Instant::now();
    const HZ: u32 = 5;
    for tick in 0..8 * HZ {
        if !running() || !poll_idle(peer, &mut ping, &mut confirm)? {
            return Ok(());
        }
        // Repeat during decoder startup, then once a second for packet loss.
        if tick < HZ || tick % HZ == 0 {
            peer.video(
                include_bytes!("client-upgrade.h264"),
                tick * (90_000 / HZ),
                false,
            )?;
        }
        thread::sleep(Duration::from_millis(1000 / u64::from(HZ)));
    }
    send_stop(peer, Msg::Stop);
    Ok(())
}

// Both the control epoch and RTP clock survive a desktop replacement.
#[derive(Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Timeline {
    #[serde(default)]
    input_control: bool,
    #[serde(default)]
    cursor_shape: bool,
    #[serde(default)]
    video_modes: bool,
    #[serde(default)]
    picture_controls: bool,
    #[serde(default)]
    virtual_display: bool,
    #[serde(default)]
    virtual_lifecycle: bool,
    // Only a supervisor-authorized login handoff carries these negotiated
    // capabilities. An older worker cannot opt a new desktop into sharing.
    #[cfg(unix)]
    #[serde(default)]
    clipboard: mini_core::rtc::relay::Clipboard,
    epoch: u32,
    timestamp: u32,
}
impl Timeline {
    fn pause(&mut self, peer: &Peer) -> Result<()> {
        self.input_control = peer.input_control;
        self.cursor_shape = peer.cursor_shape;
        self.video_modes = peer.video_modes;
        self.picture_controls = peer.picture_controls;
        self.virtual_display = peer.virtual_display;
        self.virtual_lifecycle = peer.virtual_lifecycle;
        self.epoch = self
            .epoch
            .checked_add(1)
            .filter(|e| *e < u32::MAX)
            .ok_or_else(|| anyhow::anyhow!("view epochs exhausted"))?;
        self.timestamp = self.timestamp.wrapping_add(9000);
        log("desktop_pending", json!({"epoch":self.epoch}));
        peer.send(&Msg::DesktopPending { epoch: self.epoch })
    }
}

fn wait_desktop(peer: &Peer, ping: &mut Instant) -> Result<bool> {
    poll_idle(peer, ping, |_| Ok(()))
}

fn poll_idle(
    peer: &Peer,
    ping: &mut Instant,
    mut on_ack: impl FnMut(u32) -> Result<()>,
) -> Result<bool> {
    peer.pump()?;
    ensure!(ping.elapsed() < Duration::from_secs(5), "heartbeat timeout");
    for _ in 0..32 {
        match peer.receive()? {
            Some(Msg::Ping { ms }) => {
                *ping = Instant::now();
                peer.send(&Msg::Pong { ms })?;
            }
            Some(Msg::Ack { epoch }) => on_ack(epoch)?,
            Some(Msg::Stop) => return Ok(false),
            None => break,
            _ => {}
        }
    }
    Ok(true)
}

fn stream(
    peer: &Peer,
    d: Desktop,
    user: u64,
    modern: bool,
    control: &access::Control,
    screen: Option<mini_core::Display>,
    timeline: &mut Timeline,
) -> Result<()> {
    let mut live = layout::Session {
        scope: control.admission,
        member: screen.is_none().then(|| control::Member::join(user)),
        timeline,
        ping: Instant::now(),
        deadline: None,
        audio: (peer.audio && !unattended()).then(mini_core::audio::Sender::default),
        #[cfg(windows)]
        console: unattended().then(windows::interactive_session).flatten(),
        #[cfg(windows)]
        interactive: control
            .ui
            .as_ref()
            .map(|ui| system::Media::new(ui.clone(), user, peer.audio)),
    };
    // Drop the desktop (and release any held input) before leaving the room,
    // including all error exits from stream_layout.
    let mut d = d;
    // Hold once per authorized controller, across view changes and layout
    // recovery. Probes and read-only invitations do not affect display power.
    #[cfg(unix)]
    if screen.is_none()
        && active()
        && !control.cancelled.load(Ordering::Acquire)
        && control.admission == access::desktop_state()
    {
        d.keep_display_on();
    }
    loop {
        // All view-local state, including the old subscription, is dropped
        // before waiting for the new geometry. Keep the same desktop handle.
        let end = stream_layout(
            peer,
            &mut d,
            user,
            modern,
            control,
            screen.as_ref(),
            &mut live,
        );
        // An unsupported encoder/plane must not strand an unattended desktop
        // in the trial mode. Give the original layout its own recovery budget.
        let end = if matches!(end, Ok(layout::End::Capture(_))) && d.rollback_virtual() {
            live.deadline = None;
            Ok(layout::End::Changed)
        } else {
            end
        };
        let end = end?;
        if let Some(member) = live.member.as_ref() {
            member.release(&mut d);
        }
        if !live.recover(peer, &mut d, control, modern && screen.is_none(), end)? {
            return Ok(());
        }
    }
}

fn stream_layout(
    peer: &Peer,
    d: &mut Desktop,
    user: u64,
    modern: bool,
    control: &access::Control,
    screen: Option<&mini_core::Display>,
    live: &mut layout::Session<'_>,
) -> Result<layout::End> {
    use layout::End;
    let timeline = &mut *live.timeline;
    let member = &mut live.member;
    let release = |member: &Option<control::Member>, d: &mut Desktop| {
        if let Some(m) = member {
            m.release(d);
        }
    };
    let cancelled = &control.cancelled;
    let dual = screen.is_none() && d.dual();
    let visible = match screen {
        Some(m) => vec![mini_core::watch::project(&d.list, m)?],
        None => d.list.clone(),
    };
    if screen.is_none() && peer.virtual_lifecycle && timeline.epoch != 0 {
        if let Some(display) = d.take_virtual_focus() {
            peer.send(&Msg::VirtualFocus {
                epoch: timeline.epoch,
                display,
            })?;
        }
    }
    peer.send(&Msg::Displays {
        list: visible,
        dual,
    })?;
    let start = Instant::now();
    let ping = &mut live.ping;
    let mut layout = start;
    let mut cursor = input::CursorFeedback::new(start);
    let mut shapes = input::Shapes::new(start);
    let mut last_frame = start;
    let mut stats = start;
    let mut video: Option<Subscription> = None;
    let mut hevc_ok = false;
    let mut requested = mini_core::Quality::High;
    let mut format_pending = false;
    let mut hevc_active = false;
    let mut extended = false;
    let mut negotiated = false;
    let mut ack_start = None::<Instant>;
    let mut view = u32::MAX;
    let mut epoch = timeline.epoch;
    let offset = timeline.timestamp;
    let mut waiting = epoch != 0;
    let mut selected = 0;
    let mut seq = 0;
    let mut enabled = false;
    let mut first = None;
    let mut count = 0;
    let mut bytes = 0usize;
    let mut total = 0u64;
    let mut last_switch = None;
    let mut stalled = false;
    let audio = &mut live.audio;
    #[cfg(windows)]
    let interactive = &mut live.interactive;
    let mut text = text::Transfer::default();
    let mut files = files::Host::default();
    let mut drag_origin = None;
    let mut clipboard_state = None;
    let mut file_state = false;
    let mut desktop = access::desktop_state();
    while active() && !cancelled.load(Ordering::Acquire) {
        peer.pump()?;
        let current = access::desktop_state();
        if !control.lock_allowed.load(Ordering::Acquire)
            && (current.locked || current != control.admission)
        {
            break;
        }
        if current != desktop || input::editing() || *input::PAUSED.lock().unwrap() {
            release(member, d);
            #[cfg(unix)]
            if current != desktop && !current.transitioning {
                if let Some(subscription) = &video {
                    subscription.desktop_changed(current.locked)?;
                }
            }
            desktop = current;
        }
        if let Some(m) = member.as_mut() {
            let status = m.poll(peer, d)?;
            if peer.virtual_display {
                // A managed connection may start on the lock screen. On an
                // actual unlock of this same seat, retire its old frame epoch
                // before offering controls. Never rebase a pending recovery,
                // an unmanaged session, or the greeter's cross-user handoff.
                #[cfg(unix)]
                if enabled
                    && current != live.scope
                    && !current.locked
                    && !current.transitioning
                    && live.deadline.is_none()
                    && control.lock_allowed.load(Ordering::Acquire)
                    && control.origin.is_none()
                    && capture::login_session().is_some()
                    && Desktop::virtual_supported()
                {
                    d.rollback_virtual();
                    live.scope = current;
                    return Ok(End::Changed);
                }
                let owner = (status.owns()
                    && !current.locked
                    && !current.transitioning
                    && current == live.scope)
                    .then_some(status.version);
                if d.poll_virtual(peer, epoch, owner, enabled)? {
                    return Ok(End::Changed);
                }
            }
        }
        ensure!(ping.elapsed() < Duration::from_secs(5), "heartbeat timeout");
        if let Some(deadline) = live.deadline {
            layout::check_recovery(control, live.scope, deadline)?;
        }
        ensure!(
            last_frame.elapsed() < Duration::from_secs(4),
            "video timeout"
        );
        #[cfg(unix)]
        if !current.transitioning {
            d.maintain_display();
        }
        if enabled
            && !stalled
            && (last_frame.elapsed() > Duration::from_millis(800)
                || ping.elapsed() > Duration::from_secs(2))
        {
            stalled = true;
            release(member, d);
            log("input_paused", json!({"epoch":epoch}));
        }
        if stalled
            && last_frame.elapsed() < Duration::from_millis(250)
            && ping.elapsed() < Duration::from_secs(1)
        {
            stalled = false;
        }
        let notified = d.layout_event()?;
        if notified || layout.elapsed() >= Duration::from_millis(500) {
            let phase = if notified { "event" } else { "poll" };
            match d.monitors() {
                Ok(current) if layout_changed(&d.list, &current, phase) => {
                    release(member, d);
                    return Ok(End::Changed);
                }
                Err(e) => {
                    release(member, d);
                    mini_core::telemetry::failure("layout_unavailable", &e);
                    return Ok(End::Changed);
                }
                _ => {}
            }
            layout = Instant::now();
        }
        let can_input = enabled
            && !stalled
            && !input::editing()
            && !format_pending
            && last_frame.elapsed() < Duration::from_secs(1);
        #[cfg(windows)]
        if let Some(media) = interactive.as_mut() {
            if media.sync_clipboard(control, peer)? {
                drag_origin = None;
                if clipboard_state == Some(true) {
                    peer.send(&Msg::ClipboardState {
                        enabled: false,
                        files: peer.file_policy.then_some(false),
                    })?;
                    file_state = false;
                    clipboard_state = Some(false);
                }
            }
        }
        if peer.clipboard_keys && !waiting {
            let shared = text::allowed();
            #[cfg(unix)]
            let shared = shared && control.clipboard_eligible;
            #[cfg(windows)]
            let shared = if unattended() {
                interactive.as_ref().is_some_and(system::Media::clipboard)
            } else {
                shared
            };
            let enabled = shared && !desktop.locked && !desktop.transitioning;
            let files = text::files_allowed();
            #[cfg(windows)]
            let files = if unattended() {
                interactive
                    .as_ref()
                    .is_some_and(system::Media::files_allowed)
            } else {
                files
            };
            let files = enabled && files && peer.files();
            if clipboard_state != Some(enabled) || file_state != files {
                peer.send(&Msg::ClipboardState {
                    enabled,
                    files: peer.file_policy.then_some(files),
                })?;
                clipboard_state = Some(enabled);
                file_state = files;
            }
        }
        if let Some(lease) = text.pending_lease() {
            // On X11 GTK may finish claiming the selection after a transfer.
            // Keep the same permit through the final paste.
            let permit = member.as_ref().and_then(|m| m.permit(lease));
            text.poll(
                peer,
                d,
                &mut files,
                epoch,
                selected,
                can_input && !desktop.locked && permit.is_some(),
            )?;
        }
        let file_ready = peer.files()
            && !waiting
            && can_input
            && file_state
            && !desktop.locked
            && !desktop.transitioning;
        if !d.left_held() || !file_ready {
            drag_origin = None;
        }
        if let Some(scope) = files.scope() {
            let mut permit = member.as_ref().and_then(|m| m.permit(Some(scope.lease)));
            let held = d.left_held();
            if !file_ready
                || !text::files_allowed()
                || !scope.matches(epoch, selected, Some(scope.lease))
                || permit.is_none()
            {
                if files.grabbing() && permit.is_some() {
                    d.cancel_drag();
                }
                files.stop();
                peer.send(&Msg::Files {
                    packet: scope.cancel(false),
                })?;
            } else {
                let budget = if files.sending() {
                    peer.file_budget()
                } else {
                    8
                };
                if budget == 0 && files.timed_out() {
                    files.stop();
                    peer.send(&Msg::Files {
                        packet: scope.cancel(true),
                    })?;
                }
                for _ in 0..budget {
                    let Some(packet) = files.next(
                        #[cfg(unix)]
                        d,
                    ) else {
                        break;
                    };
                    peer.send(&Msg::Files { packet })?;
                }
            }
            if held && !d.left_held() {
                if let Some(permit) = &mut permit {
                    permit.record(d);
                }
            }
        }
        #[cfg(windows)]
        if let Some(media) = interactive.as_mut() {
            media.pump_files(peer, epoch, selected, file_ready)?;
            media.pump(peer, epoch, selected, can_input)?;
        }
        for _ in 0..32 {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let Some(m) = peer.receive()? else { break };
            if waiting {
                match m {
                    Msg::DesktopAck { epoch: e } if e == epoch => {
                        waiting = false;
                        log("desktop_resumed", json!({"epoch":epoch}));
                        continue;
                    }
                    Msg::Stop | Msg::Ping { .. } => {}
                    _ => continue,
                }
            }
            if screen.is_some() && !mini_core::watch::allowed(&m) {
                continue;
            }
            match m {
                Msg::VirtualSet {
                    epoch: e, version, ..
                }
                | Msg::VirtualDecide {
                    epoch: e, version, ..
                }
                | Msg::VirtualManage {
                    epoch: e, version, ..
                } if peer.virtual_display
                    && can_input
                    && enabled
                    && !format_pending
                    && e == epoch
                    && match m {
                        Msg::VirtualManage { .. } => peer.virtual_lifecycle,
                        _ if peer.virtual_lifecycle => true,
                        _ => view == 1 && selected == 1 && d.list.len() == 1,
                    }
                    && !desktop.locked
                    && !desktop.transitioning
                    && desktop == live.scope =>
                {
                    let authorize = || {
                        let permit = member.as_ref()?.permit(Some(version))?;
                        (active()
                            && desktop == access::desktop_state()
                            && !cancelled.load(Ordering::Acquire))
                        .then_some(permit)
                    };
                    let Some(permit) = authorize() else {
                        continue;
                    };
                    let changed = match m {
                        Msg::VirtualSet { mode, slot, .. } => {
                            if peer.virtual_lifecycle != slot.is_some() {
                                continue;
                            }
                            drop(permit);
                            d.request_virtual(epoch, version, slot, mode, authorize)
                        }
                        Msg::VirtualDecide { keep, .. } => d.confirm_virtual(epoch, version, keep),
                        Msg::VirtualManage { action, slot, .. } => {
                            let Some(lease) = control.display_lease.upgrade() else {
                                continue;
                            };
                            #[cfg(windows)]
                            if matches!(
                                action,
                                mini_core::VirtualAction::OpenDriver
                                    | mini_core::VirtualAction::RecheckDriver
                            ) {
                                if slot == 0 {
                                    let result = d.screen.driver_request(epoch, action, || {
                                        if unattended() {
                                            control.ui.as_ref().is_some_and(|ui| {
                                                ui.request_driver_page(user, version)
                                            })
                                        } else {
                                            windows::request_driver_page()
                                        }
                                    });
                                    drop(permit);
                                    if let Some(result) = result {
                                        peer.send(&Msg::VirtualDriverResult { epoch, result })?;
                                    }
                                }
                                continue;
                            }
                            let result = d.manage_virtual(epoch, slot, action, &lease);
                            drop(permit);
                            match result {
                                desktop::Managed::Disconnect => {
                                    release(member, d);
                                    drop(video);
                                    send_stop(peer, Msg::Stop);
                                    return Ok(End::Closed);
                                }
                                desktop::Managed::Changed => true,
                                desktop::Managed::Unchanged => false,
                            }
                        }
                        _ => unreachable!(),
                    };
                    // A refresh-only change also needs a fresh frame and epoch.
                    if changed {
                        return Ok(End::Changed);
                    }
                }
                Msg::InputRequest {
                    epoch: e,
                    version,
                    action,
                } => {
                    if let Some(m) = member.as_mut() {
                        if e == epoch && can_input && enabled && !format_pending {
                            m.request(version, action);
                        }
                        m.poll(peer, d)?;
                    }
                }
                Msg::Files { packet } if peer.files() => {
                    use mini_core::files::{Mode, Wire};
                    let scope = packet.scope;
                    let mut permit = member.as_ref().and_then(|m| m.permit(Some(scope.lease)));
                    if !file_ready
                        || scope.epoch != epoch
                        || scope.id != selected
                        || permit.is_none()
                    {
                        if matches!(packet.event, Wire::RequestDrag {}) && permit.is_some() {
                            d.release();
                            if let Some(p) = permit.as_mut() {
                                p.record(d);
                            }
                        }
                        if matches!(packet.event, Wire::Offer { .. } | Wire::RequestDrag {}) {
                            peer.send(&Msg::Files {
                                packet: scope.cancel(true),
                            })?;
                        }
                        continue;
                    }
                    let point = match packet.event {
                        Wire::RequestDrag {} => {
                            let origin = drag_origin.take().filter(|(e, id, lease, _)| {
                                d.left_held() && scope.matches(*e, *id, *lease)
                            });
                            let Some((_, _, _, point)) = origin else {
                                d.release();
                                if let Some(p) = permit.as_mut() {
                                    p.record(d);
                                }
                                peer.send(&Msg::Files {
                                    packet: scope.cancel(true),
                                })?;
                                continue;
                            };
                            // X11 needs the live XdndSelection until GTK replies.
                            #[cfg(windows)]
                            {
                                d.cancel_drag();
                                if let Some(p) = permit.as_mut() {
                                    p.record(d);
                                }
                            }
                            Some(point)
                        }
                        Wire::Offer {
                            mode: Mode::DropAt { screen, x, y },
                            ..
                        } => {
                            let Some(display) = d.list.iter().find(|display| {
                                display.id == screen && (screen == selected || (view == 0 && dual))
                            }) else {
                                peer.send(&Msg::Files {
                                    packet: scope.cancel(true),
                                })?;
                                continue;
                            };
                            Some(display.map(x, y))
                        }
                        Wire::Offer {
                            mode: Mode::DragOut,
                            ..
                        } => continue,
                        _ => None,
                    };
                    #[cfg(windows)]
                    if unattended() {
                        if let Some(media) = interactive.as_mut() {
                            media.file(peer, packet, point)?;
                        }
                        continue;
                    }
                    if text::files_allowed() {
                        if files.grabbing()
                            && files.scope() == Some(scope)
                            && matches!(packet.event, Wire::Cancel { .. })
                        {
                            d.cancel_drag();
                            if let Some(p) = permit.as_mut() {
                                p.record(d);
                            }
                            files.stop();
                        } else if let Some(packet) = files.receive(packet, user, point) {
                            if point.is_some() && d.left_held() {
                                d.cancel_drag();
                                if let Some(p) = permit.as_mut() {
                                    p.record(d);
                                }
                            }
                            peer.send(&Msg::Files { packet })?;
                        }
                    }
                }
                Msg::Text {
                    lease,
                    epoch: e,
                    id,
                    request,
                    op,
                    files: requested_files,
                    value,
                } if peer.text && (!op.shortcut() || peer.clipboard_keys) => {
                    #[cfg(unix)]
                    if !control.clipboard_eligible {
                        text::result(peer, request, "disabled", String::new())?;
                        continue;
                    }
                    let Some(mut permit) = member.as_ref().and_then(|m| m.permit(lease)) else {
                        text::result(peer, request, "not_ready", String::new())?;
                        continue;
                    };
                    if desktop.locked {
                        text::result(peer, request, "disabled", String::new())?;
                    } else if !can_input
                        || !enabled
                        || e != epoch
                        || id != selected
                        || format_pending
                    {
                        text::result(peer, request, "not_ready", String::new())?;
                    } else {
                        permit.record(d);
                        let allow_files = file_ready && requested_files != Some(false);
                        #[cfg(windows)]
                        if unattended() {
                            if let Some(media) = interactive.as_mut() {
                                media.text(
                                    peer,
                                    mini_core::files::Scope {
                                        epoch: e,
                                        id,
                                        lease: permit.version(),
                                        token: request,
                                    },
                                    op,
                                    value,
                                    allow_files,
                                )?;
                            } else {
                                text::result(peer, request, "disabled", String::new())?;
                            }
                            continue;
                        }
                        text.start(peer, user, e, id, request, op, value, lease, allow_files)?;
                    }
                }
                Msg::AudioSelect { mode, volume } => {
                    #[cfg(windows)]
                    if let Some(media) = interactive.as_mut() {
                        media.select(mode, volume);
                        continue;
                    }
                    if let Some(sender) = audio.as_mut() {
                        sender.select(mode, volume);
                    }
                }
                Msg::Ping { ms } => {
                    *ping = Instant::now();
                    peer.send(&Msg::Pong { ms })?;
                }
                Msg::Stop => return Ok(End::Closed),
                Msg::Release => release(member, d),
                Msg::Capabilities { hevc } if modern && video.is_none() => hevc_ok = hevc,
                Msg::Feedback {
                    rtt_ms,
                    drops,
                    network,
                } if modern => {
                    if let Some(v) = &video {
                        v.feedback(rtt_ms, drops, network);
                    }
                }
                Msg::Refresh { hevc } if !format_pending && hevc == hevc_active => {
                    if let Some(v) = &video {
                        if let Err(e) = v.refresh() {
                            return Ok(End::Capture(e));
                        }
                    }
                }
                Msg::Fallback { epoch: e }
                    if modern && e == epoch && !format_pending && (hevc_active || extended) =>
                {
                    if hevc_active {
                        hevc_ok = false;
                    }
                    if let Some(v) = &video {
                        if let Err(e) = v.fallback() {
                            return Ok(End::Capture(e));
                        }
                    }
                }
                Msg::View {
                    id,
                    quality,
                    video: options,
                } => {
                    negotiated = peer.video_modes && options.is_some();
                    let options = options.filter(|_| negotiated).unwrap_or_default();
                    ensure!(
                        options.picture.is_none() || peer.picture_controls,
                        "unnegotiated picture controls"
                    );
                    ensure!(
                        if id == 0 {
                            dual
                        } else {
                            d.list.iter().any(|m| m.id == id)
                        },
                        "invalid view"
                    );
                    if let Some(t) = last_switch {
                        ensure!(
                            Instant::now().duration_since(t) > Duration::from_millis(100),
                            "switch rate"
                        );
                    }
                    last_switch = Some(Instant::now());
                    release(member, d);
                    enabled = false;
                    requested = quality;
                    if view == id {
                        if let Err(e) = video.as_mut().unwrap().change(quality, options) {
                            return Ok(End::Capture(e));
                        }
                    } else {
                        drop(video.take());
                        let capture = screen.map_or(id, |m| m.id);
                        video = Some(
                            match Subscription::join(
                                &d.list, capture, user, quality, hevc_ok, options,
                            ) {
                                Ok(v) => v,
                                Err(e) => return Ok(End::Capture(e)),
                            },
                        );
                    }
                    format_pending = true;
                    view = id;
                    selected = if id != 0 {
                        id
                    } else if selected > 0 {
                        selected
                    } else {
                        d.list[0].id
                    };
                }
                Msg::Ack { epoch: e }
                    if e == epoch && !format_pending && first.is_none() && video.is_some() =>
                {
                    if let Some(start) = ack_start.take() {
                        d.acknowledge_virtual();
                        if live.deadline.take().is_some() {
                            log("layout_resumed", json!({"epoch":epoch,"display":view}));
                        }
                        log(
                            "first_frame_ack",
                            json!({"epoch":epoch,"elapsed_ms":start.elapsed().as_millis()}),
                        );
                    }
                    enabled = true;
                    peer.send(&Msg::Selected {
                        epoch,
                        id: selected,
                    })?;
                }
                Msg::Select { epoch: e, id }
                    if enabled && e == epoch && view == 0 && d.list.iter().any(|m| m.id == id) =>
                {
                    release(member, d);
                    epoch = epoch
                        .checked_add(1)
                        .ok_or_else(|| anyhow::anyhow!("view epochs exhausted"))?;
                    timeline.epoch = epoch;
                    selected = id;
                    peer.send(&Msg::Selected { epoch, id })?;
                }
                Msg::Mouse {
                    lease,
                    epoch: e,
                    id,
                    x,
                    y,
                    seq: s,
                    button,
                    down,
                } if enabled
                    && !stalled
                    && e == epoch
                    && selected == id
                    && button <= 7
                    && (button <= 3 || down)
                    && (button != 0 || s > seq) =>
                {
                    let Some(mut permit) = member.as_ref().and_then(|m| m.permit(lease)) else {
                        continue;
                    };
                    seq = seq.max(s);
                    let paused = input::PAUSED.lock().unwrap();
                    if !*paused && !input::editing() && !desktop.transitioning && active() {
                        if let Some(target) = d.mouse(id, x, y, button, down)? {
                            if button == 1 {
                                let candidate = down && d.left_held() && file_ready;
                                #[cfg(windows)]
                                let candidate = candidate && d.file_surface(target);
                                drag_origin = candidate.then_some((epoch, id, lease, target));
                            }
                            cursor.injected(Instant::now(), target);
                            shapes.motion(Instant::now());
                        }
                        permit.record(d);
                    }
                }
                Msg::Key {
                    lease,
                    epoch: e,
                    id,
                    scan,
                    down,
                } if enabled && !stalled && e == epoch && selected == id => {
                    let Some(mut permit) = member.as_ref().and_then(|m| m.permit(lease)) else {
                        continue;
                    };
                    let paused = input::PAUSED.lock().unwrap();
                    if !*paused && !input::editing() && !desktop.transitioning && active() {
                        d.key(scan, down)?;
                        permit.record(d);
                    }
                }
                _ => {}
            }
        }
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if let Some(sender) = audio.as_mut() {
            if desktop.locked {
                sender.pause();
            } else {
                sender.pump(peer, selected);
            }
        }
        if let Some(v) = &mut video {
            if (hevc_active || extended)
                && !format_pending
                && ack_start.is_some_and(|t| t.elapsed() > Duration::from_millis(2800))
            {
                if hevc_active {
                    hevc_ok = false;
                }
                if let Err(e) = v.fallback() {
                    return Ok(End::Capture(e));
                }
            }
            let update = match v.poll() {
                Ok(update) => update,
                Err(e) => return Ok(End::Capture(e)),
            };
            match update {
                Update::Format {
                    w,
                    h,
                    hevc,
                    quality,
                    fps,
                    format,
                } => {
                    extended = format.fps == 60 || h > 1080 || (view != 0 && w > 1920);
                    release(member, d);
                    enabled = false;
                    format_pending = false;
                    hevc_active = hevc;
                    epoch = epoch
                        .checked_add(1)
                        .ok_or_else(|| anyhow::anyhow!("view epochs exhausted"))?;
                    timeline.epoch = epoch;
                    let ts = offset.wrapping_add(((start.elapsed().as_micros() * 9) / 100) as u32);
                    timeline.timestamp = ts;
                    first = Some(ts);
                    last_frame = Instant::now();
                    ack_start = Some(last_frame);
                    cursor.reset_view();
                    stats = last_frame;
                    count = 0;
                    bytes = 0;
                    log(
                        "view",
                        json!({"epoch":epoch,"display":view,"width":w,"height":h,"quality":quality,"hevc":hevc,"target_fps":fps,"target_mbps":format.mbps}),
                    );
                    // Old viewers reject a profile different from their last request.
                    peer.send(&Msg::Ready {
                        epoch,
                        id: view,
                        first: ts,
                        w,
                        h,
                        hevc,
                        quality: if modern { quality } else { requested },
                        video: negotiated.then_some(format),
                    })?;
                }
                Update::Frame(b, hevc) => {
                    let ts = first.take().unwrap_or_else(|| {
                        offset.wrapping_add(((start.elapsed().as_micros() * 9) / 100) as u32)
                    });
                    timeline.timestamp = ts;
                    peer.video(&b, ts, hevc)?;
                    last_frame = Instant::now();
                    count += 1;
                    bytes += b.len();
                    total += 1;
                }
                Update::Wait => (),
            }
        }
        if peer.cursor_shape && screen.is_none() && enabled && !desktop.transitioning {
            shapes.poll(Instant::now(), epoch, d, peer)?;
        }
        if screen.is_none() && enabled && cursor.due(Instant::now()) {
            if let Some((id, x, y)) = cursor.sample(d.cursor()?, &d.list) {
                peer.send(&Msg::Cursor { epoch, id, x, y })?;
            }
        }
        if stats.elapsed() >= Duration::from_secs(5) {
            let s = stats.elapsed().as_secs_f64();
            let fps = (count as f64 / s).round() as u32;
            let kbps = (bytes as f64 * 0.008 / s).round() as u32;
            let age = ping.elapsed().as_millis();
            let line = format!(
                "STATS {user} {view} {fps} {kbps} {age} {}",
                if hevc_active { "h265" } else { "h264" }
            );
            #[cfg(windows)]
            if let Some(ui) = &control.ui {
                ui.status(line.clone());
            }
            println!("{line}");
            log(
                "video_stats",
                json!({"epoch":epoch,"frames":total,"fps":count as f64/s,"kbps":bytes as f64*0.008/s,"heartbeat_age_ms":ping.elapsed().as_millis()}),
            );
            count = 0;
            bytes = 0;
            stats = Instant::now();
        }
        #[cfg(windows)]
        peer.wait(3, video.as_ref().and_then(|v| v.ready.handle()));
        #[cfg(unix)]
        peer.wait(3, video.as_ref().map(|v| &v.ready));
    }
    release(member, d);
    drop(video);
    #[cfg(unix)]
    if access::handoff::leaving() && peer.handoff {
        anyhow::bail!("greeter released");
    }
    if unattended() && !cancelled.load(Ordering::Acquire) {
        anyhow::bail!("console changed");
    }
    let end = if control.restarting.load(Ordering::Acquire) {
        Msg::Restarting
    } else {
        Msg::Stop
    };
    send_stop(peer, end);
    Ok(End::Closed)
}

fn send_stop(peer: &Peer, end: Msg) {
    if peer.send(&end).is_ok() {
        thread::sleep(Duration::from_millis(50));
    }
}
#[cfg(unix)]
#[no_mangle]
pub extern "C" fn mini_host() -> i32 {
    // A closed desktop application must not leave a live controller behind.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    init(match std::env::args().nth(1).as_deref() {
        Some("--view") => "viewer",
        Some("--conversation") => "conversation",
        Some("--nearby" | "--presence") => "discovery",
        Some(
            "--validate-service"
            | "--relay-invite"
            | "--relay-qr"
            | "--relay-status"
            | "--storage"
            | "--diagnostics"
            | "--direct-peers"
            | "--direct-status"
            | "--direct-remove"
            | "--needs-direct"
            | "--local-desktop"
            | "--suggest-device-name"
            | "--save-device-name",
        ) => {
            return if run().is_ok() { 0 } else { 1 };
        }
        _ => "host",
    });
    match run() {
        Ok(()) => {
            log("closed", json!({}));
            0
        }
        Err(e) => {
            mini_core::telemetry::failure("failure", &e);
            1
        }
    }
}

#[cfg(test)]
#[test]
fn admission_requires_matching_geometry_and_primary() {
    use mini_core::Display;
    let left = Display {
        id: 1,
        primary: false,
        x: -1920,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let right = Display {
        id: 2,
        primary: true,
        x: 0,
        ..left.clone()
    };
    let initial = [left, right];
    let mut moved = initial.clone();
    moved[0].x = 0;
    moved[1].x = 1920;
    let mut primary = initial.clone();
    primary[0].primary = true;
    primary[1].primary = false;
    let mut resized = initial.clone();
    resized[1].w = 1600;
    for changed in [&initial[..1], &moved, &primary, &resized] {
        for phase in ["handshake", "handoff"] {
            assert!(check_layout(&initial, changed, phase).is_err());
            assert!(check_layout(changed, changed, phase).is_ok());
        }
    }
}
