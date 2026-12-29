//! Desktop-only operations stay scoped to one UI connection and one admitted peer.
use super::bridge::{Command, Notice, Ui};
use anyhow::{ensure, Result};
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
}

impl Ui {
    pub(super) fn receive_media(&self, data: Command) -> Result<()> {
        let mut boxes = self.media.lock().unwrap();
        match data {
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
    user: u64,
    next: Option<Pending>,
    audio: Option<(u32, String, u8)>,
    dirty: bool,
}
impl Media {
    pub fn new(ui: Arc<Ui>, user: u64, audio: bool) -> Self {
        ui.media.lock().unwrap().insert(user, Mailbox::default());
        Self {
            ui,
            user,
            next: None,
            audio: audio.then(|| (0, "follow".into(), 0)),
            dirty: true,
        }
    }
    pub fn clipboard(&self) -> bool {
        self.ui.active() && self.ui.clipboard.load(std::sync::atomic::Ordering::Acquire)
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
        (epoch, screen): (u32, u32),
        version: u32,
        request: u64,
        op: TextOp,
        value: String,
    ) -> Result<()> {
        let reject = |status| crate::text::result(peer, request, status, String::new());
        if !self.ui.active() || (op.shortcut() && !self.clipboard()) {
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
                && (!p.op.shortcut() || self.clipboard())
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
        self.ui.media.lock().unwrap().remove(&self.user);
    }
}
