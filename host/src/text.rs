//! Text is accepted only from an authenticated, selected, unpaused viewer.
//! GTK owns X11 selections. Its reply is asynchronous so a slow clipboard
//! owner cannot stall media, heartbeats or the approval path.
use super::{input, Desktop};
use anyhow::Result;
use mini_core::files::Scope;
use mini_core::{rtc::Peer, valid_text, Msg, TextOp};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

#[cfg_attr(unix, derive(serde::Deserialize), serde(untagged))]
pub(crate) enum Copied {
    Text(String),
    Files(Vec<std::path::PathBuf>),
}

static ACCESS: AtomicU8 = AtomicU8::new(0);
pub fn set_allowed(mode: &str) {
    ACCESS.store(
        match mode {
            "ON" => 2,
            "TEXT" => 1,
            _ => 0,
        },
        Ordering::Release,
    );
}
pub fn allowed() -> bool {
    ACCESS.load(Ordering::Acquire) != 0
}
pub fn files_allowed() -> bool {
    ACCESS.load(Ordering::Acquire) == 2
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
    fn win_clip_write(text: *const u16, len: usize, before: *const u32) -> bool;
    fn win_clip_sequence() -> u32;
    fn win_file_target() -> usize;
    fn win_clip_source(target: usize) -> bool;
    fn win_clip_shortcut(paste: bool) -> bool;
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
    clipboard_write_checked(value, None)
}

#[cfg(windows)]
pub fn clipboard_write_checked(value: &str, before: Option<u32>) -> bool {
    if !valid_text(value) {
        return false;
    }
    let wide: Vec<_> = value.encode_utf16().collect();
    unsafe {
        win_clip_write(
            wide.as_ptr(),
            wide.len(),
            before.as_ref().map_or(std::ptr::null(), |s| s),
        )
    }
}

#[cfg(windows)]
pub fn clipboard_sequence() -> u32 {
    unsafe { win_clip_sequence() }
}

#[cfg(windows)]
pub(crate) fn paste(value: &str) -> bool {
    clipboard_write(value) && unsafe { win_clip_shortcut(true) }
}

// A key press can return before the application opens the clipboard. Never
// return the preceding contents on Ctrl+C, including terminal interrupts.
#[cfg(windows)]
pub(crate) struct FreshCopy {
    target: usize,
    before: u32,
    deadline: Instant,
}
#[cfg(windows)]
impl FreshCopy {
    pub fn start() -> Option<Self> {
        let target = unsafe { win_file_target() };
        let before = clipboard_sequence();
        unsafe { win_clip_shortcut(false) }.then(|| Self {
            target,
            before,
            deadline: Instant::now() + Duration::from_millis(900),
        })
    }
    pub fn poll(&self, files: bool) -> std::task::Poll<Option<Copied>> {
        use std::task::Poll;
        if Instant::now() >= self.deadline {
            return Poll::Ready(None);
        }
        let now = clipboard_sequence();
        if now != 0 && now != self.before {
            let same_source =
                || unsafe { win_clip_source(self.target) } && clipboard_sequence() == now;
            if !same_source() {
                return Poll::Ready(None);
            }
            if let Some(paths) = crate::clipboard_files() {
                return Poll::Ready((files && same_source()).then_some(Copied::Files(paths)));
            }
            if let Some(value) = clipboard_read() {
                return Poll::Ready(same_source().then_some(Copied::Text(value)));
            }
        }
        Poll::Pending
    }
}

#[cfg(unix)]
use std::{
    collections::BTreeMap,
    sync::{
        atomic::AtomicU64,
        mpsc::{self, Receiver, SyncSender},
        Mutex,
    },
};
#[cfg(unix)]
type Response = (bool, Copied);
#[cfg(unix)]
static REPLIES: Mutex<BTreeMap<u64, SyncSender<Response>>> = Mutex::new(BTreeMap::new());
#[cfg(unix)]
fn register() -> (u64, Receiver<Response>) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::sync_channel(2);
    REPLIES.lock().unwrap().insert(token, tx);
    (token, rx)
}
#[cfg(unix)]
pub fn reply(line: &str) {
    let Some((id, data)) = line.split_once(' ') else {
        return;
    };
    if let (Ok(id), Ok(msg)) = (id.parse::<u64>(), serde_json::from_str::<Response>(data)) {
        if let Some(tx) = REPLIES.lock().unwrap().get(&id) {
            let _ = tx.try_send(msg);
        }
    }
}
struct Pending {
    lease: Option<u32>,
    files: bool,
    #[cfg(unix)]
    token: u64,
    request: u64,
    #[cfg(unix)]
    op: TextOp,
    epoch: u32,
    display: u32,
    #[cfg(windows)]
    copy: FreshCopy,
    #[cfg(unix)]
    started: Instant,
    #[cfg(unix)]
    rx: Receiver<Response>,
    #[cfg(unix)]
    armed: bool,
}
impl Pending {
    fn scope(&self) -> Option<Scope> {
        Some(Scope {
            epoch: self.epoch,
            id: self.display,
            lease: self.lease?,
            token: self.request,
        })
    }
}
#[cfg(unix)]
impl Drop for Pending {
    fn drop(&mut self) {
        REPLIES.lock().unwrap().remove(&self.token);
    }
}

#[derive(Default)]
pub struct Transfer {
    pending: Option<Pending>,
}
impl Transfer {
    pub fn pending_lease(&self) -> Option<Option<u32>> {
        self.pending.as_ref().map(|p| p.lease)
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
        allow_files: bool,
    ) -> Result<()> {
        if !op.valid_request(&value) {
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
        if !allowed() {
            return result(peer, request, "disabled", String::new());
        }
        if self.pending.is_some() {
            return result(peer, request, "busy", String::new());
        }
        #[cfg(windows)]
        {
            drop(paused);
            let data = match op {
                TextOp::Copy => {
                    let Some(copy) = FreshCopy::start() else {
                        return result(peer, request, "failed", String::new());
                    };
                    self.pending = Some(Pending {
                        request,
                        lease: _lease,
                        epoch: _epoch,
                        display: _display,
                        copy,
                        files: allow_files,
                    });
                    return Ok(());
                }
                TextOp::Paste => paste(&value).then(String::new),
                TextOp::Push => clipboard_write(&value).then(String::new),
                TextOp::Pull => clipboard_read(),
                _ => None,
            };
            match data {
                Some(v) if allowed() && !*input::PAUSED.lock().unwrap() => {
                    result(peer, request, "ok", v)
                }
                _ => result(peer, request, "failed", String::new()),
            }
        }
        #[cfg(unix)]
        {
            let (token, rx) = register();
            self.pending = Some(Pending {
                lease: _lease,
                token,
                files: allow_files,
                request,
                op,
                epoch: _epoch,
                display: _display,
                started: Instant::now(),
                rx,
                armed: false,
            });
            println!(
                "CLIP {token} {_user} {}",
                if op == TextOp::Copy && allow_files && files_allowed() {
                    r#"["copy_files",""]"#.to_string()
                } else {
                    serde_json::to_string(&(op, value))?
                }
            );
            Ok(())
        }
    }

    #[cfg(windows)]
    pub fn poll(
        &mut self,
        peer: &Peer,
        _: &mut Desktop,
        files: &mut crate::files::Host,
        epoch: u32,
        id: u32,
        ready: bool,
    ) -> Result<()> {
        let Some(p) = &self.pending else {
            return Ok(());
        };
        let value = if ready && allowed() && p.epoch == epoch && p.display == id {
            match p.copy.poll(p.files && files_allowed() && peer.files()) {
                std::task::Poll::Pending => return Ok(()),
                std::task::Poll::Ready(v) => v,
            }
        } else {
            None
        };
        let p = self.pending.take().unwrap();
        let request = p.request;
        match value {
            Some(Copied::Text(v)) if allowed() => result(peer, request, "ok", v),
            Some(Copied::Files(paths)) if p.files && files_allowed() && peer.files() => {
                if p.scope().is_some_and(|s| files.copy(s, paths)) {
                    Ok(())
                } else {
                    result(peer, request, "failed", String::new())
                }
            }
            _ => result(peer, request, "failed", String::new()),
        }
    }
    #[cfg(unix)]
    pub fn poll(
        &mut self,
        peer: &Peer,
        d: &mut Desktop,
        files: &mut crate::files::Host,
        epoch: u32,
        id: u32,
        ready: bool,
    ) -> Result<()> {
        let Some(p) = self.pending.as_mut() else {
            return Ok(());
        };
        let paused = input::PAUSED.lock().unwrap();
        let valid = ready
            && !*paused
            && allowed()
            && p.epoch == epoch
            && p.display == id
            && p.started.elapsed() < Duration::from_secs(2);
        let (ok, data) = if valid {
            match p.rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(_) => (false, Copied::Text(String::new())),
            }
        } else {
            (false, Copied::Text(String::new()))
        };
        // GTK first arms its owner-change handler, then acknowledges readiness.
        // Only inject Ctrl+C after that point so even an immediate copy is seen.
        let copying = p.op == TextOp::Copy && !p.armed;
        if ok && (copying || matches!(p.op, TextOp::Input | TextOp::Paste)) {
            let key = if copying { 46 } else { 47 };
            for (scan, down) in [(29, true), (key, true), (key, false), (29, false)] {
                if d.key(scan, down).is_err() {
                    d.release();
                    let request = self.pending.take().unwrap().request;
                    return result(peer, request, "failed", String::new());
                }
            }
            if copying {
                p.armed = true;
                return Ok(());
            }
        }
        let p = self.pending.take().unwrap();
        let data = match data {
            Copied::Files(paths) => {
                if ok
                    && p.files
                    && files_allowed()
                    && peer.files()
                    && p.op == TextOp::Copy
                    && p.armed
                    && p.scope().is_some_and(|s| files.copy(s, paths))
                {
                    return Ok(());
                }
                return result(peer, p.request, "failed", String::new());
            }
            Copied::Text(data) => data,
        };
        if !ok || (p.op.returns_text() && !valid_text(&data)) {
            return result(peer, p.request, "failed", String::new());
        }
        result(
            peer,
            p.request,
            "ok",
            if p.op.returns_text() {
                data
            } else {
                String::new()
            },
        )
    }
}

#[cfg(unix)]
pub(crate) struct FileGrab {
    token: u64,
    rx: Receiver<Response>,
    start: Instant,
}
#[cfg(unix)]
impl FileGrab {
    pub fn new(user: u64, origin: (i32, i32)) -> Self {
        let (token, rx) = register();
        println!(
            "CLIP {token} {user} {}",
            serde_json::json!(["file_grab", origin])
        );
        Self {
            token,
            rx,
            start: Instant::now(),
        }
    }
    pub fn poll(&self) -> Option<Vec<std::path::PathBuf>> {
        match self.rx.try_recv() {
            Ok((true, Copied::Files(paths))) => Some(paths),
            Err(mpsc::TryRecvError::Empty) if self.start.elapsed() < Duration::from_millis(900) => {
                None
            }
            _ => Some(vec![]),
        }
    }
}
#[cfg(unix)]
impl Drop for FileGrab {
    fn drop(&mut self) {
        REPLIES.lock().unwrap().remove(&self.token);
    }
}

#[cfg(unix)]
pub(crate) struct FilePaste {
    token: u64,
    user: u64,
    rx: Receiver<Response>,
    started: Option<Instant>,
    drop_at: bool,
}
#[cfg(unix)]
impl FilePaste {
    pub fn arm(user: u64, point: Option<(i32, i32)>) -> Self {
        let (token, rx) = register();
        println!(
            "CLIP {token} {user} {}",
            serde_json::json!(["file_watch", point])
        );
        Self {
            token,
            user,
            rx,
            started: None,
            drop_at: point.is_some(),
        }
    }
    pub fn start(&mut self, paths: Vec<std::path::PathBuf>) {
        self.started = Some(Instant::now());
        println!(
            "CLIP {} {} {}",
            self.token,
            self.user,
            serde_json::json!(["file_paste", paths])
        );
    }
    pub fn pending(&self) -> bool {
        self.started.is_some()
    }
    pub fn poll(&self, d: &mut Desktop) -> Option<bool> {
        if self.started?.elapsed() >= Duration::from_secs(2) {
            return Some(false);
        }
        match self.rx.try_recv() {
            Ok((true, _)) if self.drop_at => Some(true),
            Ok((true, _)) => {
                for (scan, down) in [(29, true), (47, true), (47, false), (29, false)] {
                    if d.key(scan, down).is_err() {
                        d.release();
                        return Some(false);
                    }
                }
                Some(true)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            _ => Some(false),
        }
    }
}
#[cfg(unix)]
impl Drop for FilePaste {
    fn drop(&mut self) {
        REPLIES.lock().unwrap().remove(&self.token);
        println!("CLIP {} {} [\"file_end\",null]", self.token, self.user);
    }
}
