//! Desktop-only operations stay scoped to one UI connection and one admitted peer.
use super::bridge::{Command, Notice, Ui};
use anyhow::{ensure, Result};
use mini_core::files::{Mode, Packet, Scope, Wire};
use mini_core::{host_policy::request_seed, rtc::Peer, valid_text, Msg, TextOp};
use std::{
    collections::VecDeque,
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Mailbox {
    text: Option<(u64, SyncSender<Option<String>>)>,
    sound: Option<Msg>,
    packets: VecDeque<Vec<u8>>,
    files: VecDeque<Packet>,
}

impl Ui {
    pub(super) fn receive_media(&self, data: Command) -> Result<()> {
        let mut boxes = self.media.lock().unwrap();
        match data {
            Command::Files(user, packet) => {
                if !matches!(packet.event, Wire::Binary { .. } | Wire::Grant { .. }) {
                    ensure!(serde_json::to_vec(&packet)?.len() <= 8170);
                }
                if let Some(b) = boxes.get_mut(&user) {
                    if matches!(packet.event, Wire::Cancel { .. }) {
                        // A stalled data channel must not strand a local
                        // cancellation behind its own unsent payloads.
                        b.files.retain(|p| p.scope != packet.scope);
                    }
                    ensure!(b.files.len() < mini_core::files::MAX_IN_FLIGHT + 16);
                    b.files.push_back(packet);
                }
            }
            Command::Text(user, serial, value) => {
                if let Some(b) = boxes.get_mut(&user) {
                    if b.text.as_ref().is_some_and(|(id, _)| *id == serial) {
                        let _ = b.text.take().unwrap().1.try_send(value);
                    }
                }
            }
            Command::Sound(user, msg @ Msg::AudioState { .. }) => {
                ensure!(serde_json::to_vec(&msg)?.len() <= 8192);
                if let Some(b) = boxes.get_mut(&user) {
                    b.packets.clear();
                    b.sound = Some(msg);
                }
            }
            Command::Packet(user, packet) => {
                ensure!((9..=1100).contains(&packet.len()));
                if let Some(b) = boxes.get_mut(&user) {
                    if b.packets.len() >= 4 {
                        b.packets.pop_front();
                    }
                    b.packets.push_back(packet);
                }
            }
            _ => anyhow::bail!("invalid desktop message"),
        }
        Ok(())
    }
}
struct Pending {
    version: u32,
    request: u64,
    op: TextOp,
    epoch: u32,
    screen: u32,
    until: Instant,
    rx: Receiver<Option<String>>,
}

pub(crate) struct Media {
    ui: Arc<Ui>,
    clipboard_only: bool,
    user: u64,
    next: Option<Pending>,
    file: Option<Scope>,
    audio: Option<(u32, String, u8)>,
    dirty: bool,
}
impl Media {
    pub fn new(ui: Arc<Ui>, user: u64, audio: bool) -> Self {
        ui.media.lock().unwrap().insert(user, Mailbox::default());
        Self {
            ui,
            clipboard_only: false,
            user,
            next: None,
            file: None,
            audio: audio.then(|| (0, "follow".into(), 0)),
            dirty: true,
        }
    }
    /// Run on the owning peer thread. End operations from the previous
    /// process before publishing the state of the new one. Its replies,
    /// audio selections and partial transfers must never cross this boundary.
    pub fn sync_clipboard(&mut self, control: &super::Control, peer: &Peer) -> Result<bool> {
        self.switch_clipboard(control, peer.files(), |m| peer.send(&m))
    }

    pub(super) fn switch_clipboard(
        &mut self,
        control: &super::Control,
        files: bool,
        mut send: impl FnMut(Msg) -> Result<()>,
    ) -> Result<bool> {
        let Some(original) = &control.ui else {
            return Ok(false);
        };
        if original.active() {
            return Ok(false);
        }
        let target = control.clipboard_ui.lock().unwrap().clone();
        // While detached, the normal pump disables the clipboard and
        // terminates outstanding work. Do not recreate a dead mailbox.
        if target.is_none() && !self.ui.active() {
            return Ok(false);
        }
        let ui = target.as_ref().unwrap_or(original);
        if Arc::ptr_eq(ui, &self.ui) {
            return Ok(false);
        }
        if let Some(scope) = self.file {
            send(Msg::Files {
                packet: scope.cancel(false),
            })?;
        }
        if let Some(pending) = self.next.take() {
            send(Msg::TextResult {
                request: pending.request,
                status: "disabled".into(),
                value: String::new(),
            })?;
        }
        if self.audio.is_some() {
            send(Msg::AudioState {
                devices: vec![],
                current: "桌面已退出".into(),
                epoch: 0,
            })?;
        }
        let user = self.user;
        *self = Self::new(ui.clone(), user, false);
        self.clipboard_only = true;
        if target.is_some() {
            mini_core::telemetry::log(
                "desktop_clipboard_restored",
                serde_json::json!({"files":files}),
            );
        }
        Ok(true)
    }

    pub fn clipboard(&self) -> bool {
        self.ui.active() && self.ui.clipboard.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn files_allowed(&self) -> bool {
        self.clipboard()
            && self
                .ui
                .clipboard_files
                .load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn file(&mut self, peer: &Peer, packet: Packet, point: Option<(i32, i32)>) -> Result<()> {
        let scope = packet.scope;
        if matches!(packet.event, Wire::Offer { .. } | Wire::RequestDrag {}) {
            if matches!(packet.event, Wire::Offer { mode, .. } if mode.download())
                || self.file.is_some()
                || !self.files_allowed()
            {
                return peer.send(&Msg::Files {
                    packet: scope.cancel(true),
                });
            }
            self.file = Some(scope);
        } else if self.file != Some(scope) {
            return Ok(());
        }
        if matches!(packet.event, Wire::Done { .. } | Wire::Cancel { .. }) {
            self.file = None;
        }
        if self
            .ui
            .events
            .try_send(Notice::Files(self.user, packet, point))
            .is_err()
        {
            self.file = None;
            peer.send(&Msg::Files {
                packet: scope.cancel(true),
            })?;
        }
        Ok(())
    }

    pub fn pump_files(&mut self, peer: &Peer, epoch: u32, id: u32, ready: bool) -> Result<()> {
        if !peer.files() {
            if let Some(scope) = self.file.take() {
                let _ = self
                    .ui
                    .events
                    .try_send(Notice::Files(self.user, scope.cancel(true), None));
            }
            return Ok(());
        }
        let allowed = |s: Scope| {
            ready
                && s.epoch == epoch
                && s.id == id
                && crate::control::pending_text_allowed(self.user, s.lease)
        };
        if let Some(scope) = self.file {
            if !self.files_allowed() || !allowed(scope) {
                self.file = None;
                let _ =
                    self.ui
                        .events
                        .try_send(Notice::Files(self.user, scope.cancel(false), None));
                peer.send(&Msg::Files {
                    packet: scope.cancel(false),
                })?;
            }
        }
        let queued = {
            let mut boxes = self.ui.media.lock().unwrap();
            let Some(b) = boxes.get_mut(&self.user) else {
                return Ok(());
            };
            // Discard cancelled blocks even when the native file queue is
            // full. Grants and data share the authenticated TCP connection.
            b.files.retain(|packet| {
                !matches!(packet.event, Wire::Binary { .. }) || self.file == Some(packet.scope)
            });
            let Some(first) = b.files.front() else {
                return Ok(());
            };
            let n = if matches!(first.event, Wire::Binary { .. }) {
                peer.file_budget().min(b.files.len())
            } else {
                b.files
                    .iter()
                    .take_while(|p| !matches!(p.event, Wire::Binary { .. }))
                    .count()
            };
            b.files.drain(..n).collect::<Vec<_>>()
        };
        for packet in queued {
            let scope = packet.scope;
            if !allowed(scope) || !self.files_allowed() {
                let _ =
                    self.ui
                        .events
                        .try_send(Notice::Files(self.user, scope.cancel(false), None));
                continue;
            }
            if self.next.as_ref().is_some_and(|p| {
                p.op == TextOp::Copy
                    && p.request == scope.token
                    && p.version == scope.lease
                    && self.file.is_none()
                    && Instant::now() < p.until
            }) && matches!(
                packet.event,
                Wire::Offer {
                    mode: Mode::Copy,
                    ..
                } | Wire::Cancel { .. }
            ) {
                self.next = None;
                self.file = Some(scope);
            }
            if self.file == Some(scope) {
                if matches!(packet.event, Wire::Done { .. } | Wire::Cancel { .. }) {
                    self.file = None;
                }
                peer.send(&Msg::Files { packet })?;
            }
        }
        Ok(())
    }
    pub fn select(&mut self, mode: String, volume: u8) {
        if let Some((_, m, v)) = &mut self.audio {
            if mode.len() <= 32 && (*m != mode || *v != volume) {
                *m = mode;
                *v = volume;
                self.dirty = true;
            }
        }
    }
    pub fn text(
        &mut self,
        peer: &Peer,
        scope: Scope,
        op: TextOp,
        value: String,
        allow_files: bool,
    ) -> Result<()> {
        let Scope {
            epoch,
            id: screen,
            lease: version,
            token: request,
        } = scope;
        let reject = |status| crate::text::result(peer, request, status, String::new());
        if !self.ui.active()
            || (self.clipboard_only && op == TextOp::Input)
            || (op != TextOp::Input && !self.clipboard())
        {
            return reject("disabled");
        }
        if self.next.is_some() {
            return reject("busy");
        }
        if crate::input::editing() || *crate::input::PAUSED.lock().unwrap() {
            return reject("not_ready");
        }
        if !op.valid_request(&value) {
            return reject("invalid_text");
        }
        let serial = request_seed();
        let (tx, rx) = mpsc::sync_channel(1);
        if let Some(b) = self.ui.media.lock().unwrap().get_mut(&self.user) {
            b.text = Some((serial, tx));
        }
        if self
            .ui
            .send(Notice::Text {
                version,
                user: self.user,
                serial,
                op,
                value,
                files: (allow_files
                    && self.files_allowed()
                    && peer.files()
                    && op == TextOp::Copy
                    && self.file.is_none())
                .then_some(scope),
            })
            .is_err()
        {
            return reject("disabled");
        }
        self.next = Some(Pending {
            version,
            request,
            op,
            epoch,
            screen,
            until: Instant::now() + Duration::from_secs(2),
            rx,
        });
        Ok(())
    }
    pub fn pump(&mut self, peer: &Peer, epoch: u32, display: u32, ready: bool) -> Result<()> {
        let active = self.ui.active();
        if let Some(p) = &self.next {
            let valid = active
                && ready
                && (p.op == TextOp::Input || self.clipboard())
                && p.epoch == epoch
                && p.screen == display
                && crate::control::pending_text_allowed(self.user, p.version)
                && Instant::now() < p.until
                && !*crate::input::PAUSED.lock().unwrap();
            let data = if valid { p.rx.try_recv() } else { Ok(None) };
            if !matches!(data, Err(mpsc::TryRecvError::Empty)) {
                let p = self.next.take().unwrap();
                let value = data.ok().flatten().filter(|s| {
                    if p.op.returns_text() {
                        valid_text(s)
                    } else {
                        s.is_empty()
                    }
                });
                crate::text::result(
                    peer,
                    p.request,
                    if value.is_some() {
                        "ok"
                    } else if p.op.shortcut() && valid {
                        "failed"
                    } else {
                        "disabled"
                    },
                    value.unwrap_or_default(),
                )?;
            }
        }
        let Some((screen, mode, volume)) = &mut self.audio else {
            return Ok(());
        };
        if !active {
            self.audio = None;
            let _ = peer.send(&Msg::AudioState {
                devices: vec![],
                current: "桌面已退出".into(),
                epoch: 0,
            });
            return Ok(());
        }
        if self.dirty || *screen != display {
            *screen = display;
            self.dirty = false;
            let _ = self.ui.send(Notice::Audio {
                user: self.user,
                display,
                mode: mode.clone(),
                volume: *volume,
            });
        }
        let (state, packets) = {
            let mut all = self.ui.media.lock().unwrap();
            let Some(b) = all.get_mut(&self.user) else {
                return Ok(());
            };
            (b.sound.take(), std::mem::take(&mut b.packets))
        };
        if let Some(state) = state {
            peer.send(&state)?;
        }
        for packet in packets {
            peer.send_audio(&packet);
        }
        Ok(())
    }
}
impl Drop for Media {
    fn drop(&mut self) {
        if let Some(scope) = self.file {
            let _ = self
                .ui
                .events
                .try_send(Notice::Files(self.user, scope.cancel(false), None));
        }
        self.ui.media.lock().unwrap().remove(&self.user);
    }
}
