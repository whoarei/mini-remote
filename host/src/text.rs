//! Text is accepted only from an authenticated, selected, unpaused viewer.
//! GTK owns X11 selections. Its reply is asynchronous so a slow clipboard
//! owner cannot stall media, heartbeats or the approval path.
use super::{input, Desktop};
use anyhow::Result;
use mini_core::{rtc::Peer, valid_text, Msg, TextOp};
use std::sync::atomic::{AtomicBool, Ordering};

static ALLOWED: AtomicBool = AtomicBool::new(false);
pub fn set_allowed(on: bool) {
    ALLOWED.store(on, Ordering::Release);
}

pub fn result(peer: &Peer, request: u64, status: &str, value: String) -> Result<()> {
    peer.send(&Msg::TextResult {
        request,
        status: status.into(),
        value,
    })
}

#[cfg(windows)]
extern "C" {
    fn win_unicode(text: *const u16, len: usize) -> bool;
    fn win_clip_read(text: *mut u16, cap: usize) -> usize;
    fn win_clip_write(text: *const u16, len: usize) -> bool;
}
#[cfg(windows)]
pub(super) fn type_text(value: &str) -> bool {
    if !valid_text(value) {
        return false;
    }
    let wide: Vec<_> = value.encode_utf16().collect();
    unsafe { win_unicode(wide.as_ptr(), wide.len()) }
}

#[cfg(windows)]
pub fn clipboard_read() -> Option<String> {
    let mut buf = [0u16; 1537];
    let n = unsafe { win_clip_read(buf.as_mut_ptr(), buf.len()) };
    let value = String::from_utf16(buf.get(..n)?).ok()?;
    valid_text(&value).then_some(value)
}
#[cfg(windows)]
pub fn clipboard_write(value: &str) -> bool {
    if !valid_text(value) {
        return false;
    }
    let wide: Vec<_> = value.encode_utf16().collect();
    unsafe { win_clip_write(wide.as_ptr(), wide.len()) }
}

#[cfg(unix)]
use std::{
    collections::BTreeMap,
    sync::{
        atomic::AtomicU64,
        mpsc::{self, Receiver, SyncSender},
        Mutex,
    },
    time::{Duration, Instant},
};
#[cfg(unix)]
type Response = (bool, String);
#[cfg(unix)]
static REPLIES: Mutex<BTreeMap<u64, SyncSender<Response>>> = Mutex::new(BTreeMap::new());
#[cfg(unix)]
pub fn reply(line: &str) {
    let Some((id, data)) = line.split_once(' ') else {
        return;
    };
    if let (Ok(id), Ok(msg)) = (id.parse::<u64>(), serde_json::from_str::<Response>(data)) {
        if let Some(tx) = REPLIES.lock().unwrap().remove(&id) {
            let _ = tx.try_send(msg);
        }
    }
}
#[cfg(unix)]
struct Pending {
    lease: Option<u32>,
    token: u64,
    request: u64,
    op: TextOp,
    epoch: u32,
    display: u32,
    started: Instant,
    rx: Receiver<Response>,
}
#[cfg(unix)]
impl Drop for Pending {
    fn drop(&mut self) {
        REPLIES.lock().unwrap().remove(&self.token);
    }
}

#[derive(Default)]
pub struct Transfer {
    #[cfg(unix)]
    pending: Option<Pending>,
}
impl Transfer {
    pub fn pending_lease(&self) -> Option<Option<u32>> {
        #[cfg(unix)]
        return self.pending.as_ref().map(|p| p.lease);
        #[cfg(windows)]
        None
    }
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        peer: &Peer,
        _user: u64,
        _epoch: u32,
        _display: u32,
        request: u64,
        op: TextOp,
        value: String,
        _lease: Option<u32>,
    ) -> Result<()> {
        if (op == TextOp::Pull && !value.is_empty()) || (op != TextOp::Pull && !valid_text(&value))
        {
            return result(peer, request, "invalid_text", String::new());
        }
        let paused = input::PAUSED.lock().unwrap();
        if *paused || input::editing() {
            return result(peer, request, "not_ready", String::new());
        }
        #[cfg(windows)]
        if op == TextOp::Input {
            let ok = type_text(&value);
            return result(
                peer,
                request,
                if ok { "ok" } else { "failed" },
                String::new(),
            );
        }
        if !ALLOWED.load(Ordering::Acquire) {
            return result(peer, request, "disabled", String::new());
        }
        #[cfg(windows)]
        {
            drop(paused);
            let data = match op {
                TextOp::Push => clipboard_write(&value).then(String::new),
                TextOp::Pull => clipboard_read(),
                _ => None,
            };
            match data {
                Some(v) if ALLOWED.load(Ordering::Acquire) && !*input::PAUSED.lock().unwrap() => {
                    result(peer, request, "ok", v)
                }
                _ => result(peer, request, "failed", String::new()),
            }
        }
        #[cfg(unix)]
        {
            if self.pending.is_some() {
                return result(peer, request, "busy", String::new());
            }
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let token = NEXT.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = mpsc::sync_channel(1);
            REPLIES.lock().unwrap().insert(token, tx);
            self.pending = Some(Pending {
                lease: _lease,
                token,
                request,
                op,
                epoch: _epoch,
                display: _display,
                started: Instant::now(),
                rx,
            });
            println!(
                "CLIP {token} {_user} {}",
                serde_json::to_string(&(op, value))?
            );
            Ok(())
        }
    }

    #[cfg(windows)]
    pub fn poll(&mut self, _: &Peer, _: &mut Desktop, _: u32, _: u32, _: bool) -> Result<()> {
        Ok(())
    }
    #[cfg(unix)]
    pub fn poll(
        &mut self,
        peer: &Peer,
        d: &mut Desktop,
        epoch: u32,
        id: u32,
        ready: bool,
    ) -> Result<()> {
        let Some(p) = self.pending.as_ref() else {
            return Ok(());
        };
        let paused = input::PAUSED.lock().unwrap();
        let valid = ready
            && !*paused
            && ALLOWED.load(Ordering::Acquire)
            && p.epoch == epoch
            && p.display == id
            && p.started.elapsed() < Duration::from_secs(2);
        let (ok, data) = if valid {
            match p.rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(_) => (false, String::new()),
            }
        } else {
            (false, String::new())
        };
        let p = self.pending.take().unwrap();
        if !ok || (p.op == TextOp::Pull && !valid_text(&data)) {
            return result(peer, p.request, "failed", String::new());
        }
        if p.op == TextOp::Input {
            // The GTK owner has claimed the text selection. Send one paste.
            for (scan, down) in [(29, true), (47, true), (47, false), (29, false)] {
                if d.key(scan, down).is_err() {
                    d.release();
                    return result(peer, p.request, "failed", String::new());
                }
            }
        }
        result(
            peer,
            p.request,
            "ok",
            if p.op == TextOp::Pull {
                data
            } else {
                String::new()
            },
        )
    }
}
