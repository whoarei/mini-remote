//! Commands run on the viewer thread, serialized with local input and view changes.
mod files;
use anyhow::{ensure, Result};
use base64::prelude::*;
use mini_core::{rtc::Peer, valid_text, Display, Msg, TextOp};
use serde_json::{json, Value};
use std::{
    io::Write,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

extern "C" {
    fn viewer_rgb(dst: *mut u8, width: i32, height: i32) -> i32;
    fn viewer_probe(dst: *mut u8, capacity: i32, width: i32, height: i32) -> i32;
    fn viewer_clipboard(message: *const u16);
    fn viewer_clipboard_mode(mode: u32);
    fn viewer_paste_source(source: u32, offered: bool);
    fn viewer_owns_files() -> bool;
    fn viewer_foreground() -> bool;
}
fn notice(message: &str) {
    let text: Vec<_> = message.encode_utf16().chain([0]).collect();
    unsafe { viewer_clipboard(text.as_ptr()) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TextTarget {
    pub epoch: u32,
    pub id: u32,
    pub lease: Option<u32>,
}

impl TextTarget {
    pub fn send_chord(self, peer: &Peer, modifier: u16, key: u16) -> Result<()> {
        for (scan, down) in [
            (modifier, true),
            (key, true),
            (key, false),
            (modifier, false),
        ] {
            if let Err(error) = peer.send(&Msg::Key {
                lease: self.lease,
                epoch: self.epoch,
                id: self.id,
                scan,
                down,
            }) {
                let _ = peer.send(&Msg::Release);
                return Err(error);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct PendingText {
    request: u64,
    cli: Option<u64>,
    op: TextOp,
    target: TextTarget,
    started: Instant,
    local_sequence: Option<u32>,
    paste_after_copy: bool,
}

// Only metadata, never clipboard contents. A new encoder epoch on the same
// screen keeps this preference. Every paste uses a freshly checked target.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RemoteSelection {
    screen: u32,
    lease: Option<u32>,
    sequence: u32,
}

impl RemoteSelection {
    fn new(target: TextTarget, sequence: u32) -> Self {
        Self {
            screen: target.id,
            lease: target.lease,
            sequence,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PasteRoute {
    WaitForCopy,
    Choose,
    Busy,
    Remote,
    Transfer,
}

pub struct ViewerState {
    files: mini_host::file_viewer::Viewer,
    file_sequence: Option<u32>,
    pub size: (u32, u32),
    started: u128,
    next_text: u64,
    clipboard_mode: u32,
    remote_selection: Option<RemoteSelection>,
    uncertain: bool,
    files_enabled: bool,
    auto_download: bool,
    last_hint: Option<(u32, bool)>,
    pending: Option<PendingText>,
}
pub struct Context<'a> {
    pub control: mini_core::control::Status,
    pub peer: &'a Peer,
    pub list: &'a [Display],
    pub dual: bool,
    pub ready: bool,
    pub epoch: u32,
    pub selected: u32,
    pub stats: Value,
    pub seq: &'a mut u64,
    pub change: &'a mut Option<u32>,
}
fn input(q: &Value, ctx: &mut Context<'_>) -> Result<Vec<Msg>> {
    let events = q["events"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("events"))?;
    ensure!((1..=32).contains(&events.len()));
    let mut out = Vec::new();
    let epoch = ctx.epoch;
    let id = ctx.selected;
    for e in events {
        let down = serde_json::from_value(e["down"].clone())?;
        if e.get("scan").is_some() {
            let scan = serde_json::from_value(e["scan"].clone())?;
            out.push(Msg::Key {
                lease: ctx.control.lease(),
                epoch,
                id,
                scan,
                down,
            });
        } else {
            let button = serde_json::from_value(e["button"].clone())?;
            ensure!(button <= 7);
            let x = serde_json::from_value(e["x"].clone())?;
            let y = serde_json::from_value(e["y"].clone())?;
            *ctx.seq += 1;
            out.push(Msg::Mouse {
                lease: ctx.control.lease(),
                epoch,
                id,
                x,
                y,
                seq: *ctx.seq,
                button,
                down,
            });
        }
    }
    Ok(out)
}

impl ViewerState {
    pub fn new() -> Self {
        Self {
            files: Default::default(),
            file_sequence: None,
            size: (0, 0),
            pending: None,
            next_text: 0,
            clipboard_mode: u32::MAX,
            remote_selection: None,
            uncertain: false,
            files_enabled: false,
            auto_download: false,
            last_hint: None,
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        }
    }
    pub fn handle(&mut self, line: &str, ctx: &mut Context<'_>) {
        let Some((id, body)) = line.split_once(' ') else {
            return;
        };
        let Ok(q) = serde_json::from_str::<Value>(body) else {
            return;
        };
        let Ok(request) = id.parse::<u64>() else {
            return;
        };
        let value = self.command(&q, ctx, request);
        if value.is_null() {
            return;
        }
        let _ = writeln!(std::io::stdout(), "CLI {id} {value}");
    }
    fn start_text(
        &mut self,
        peer: &Peer,
        target: TextTarget,
        op: TextOp,
        input: Option<&str>,
        cli: Option<u64>,
        pressed: Option<u32>,
    ) -> Result<(), (&'static str, &'static str)> {
        if peer.view_only() || !peer.text {
            return Err(("unsupported", "被控端不支持文本传输"));
        }
        if self.pending.is_some() {
            return Err(("busy", "文本操作进行中"));
        }
        if op != TextOp::Input && self.clipboard_mode == 0 {
            return Err(("disabled", "请在两端开启共享剪贴板"));
        }
        if op.shortcut() && (cli.is_some() || !peer.clipboard_keys || self.clipboard_mode != 2) {
            return Err(("unsupported", "此连接未启用跨设备复制粘贴"));
        }
        // Explicit CLI operations obey the same change barrier as menu
        // actions, including a local copy made while Pull is in flight.
        let pressed =
            (op != TextOp::Input).then(|| pressed.unwrap_or_else(mini_host::clipboard_sequence));
        let value = match op {
            TextOp::Pull | TextOp::Copy => String::new(),
            TextOp::Push | TextOp::Paste => mini_host::clipboard_read()
                .ok_or(("invalid_text", "本机剪贴板没有可传输的短文本"))?,
            TextOp::Input => input
                .filter(|s| valid_text(s))
                .ok_or(("invalid_args", "无效的控制参数"))?
                .to_owned(),
        };
        if matches!(op, TextOp::Push | TextOp::Paste)
            && pressed.is_some_and(|s| s != mini_host::clipboard_sequence())
        {
            return Err(("stale_frame", "本机剪贴板已变化，请重新粘贴"));
        }
        // Menu actions and CLI commands share the same sequence and pending slot.
        self.next_text += 1;
        let request = self.next_text;
        let local_sequence = pressed.filter(|_| op.returns_text());
        peer.send(&Msg::Text {
            lease: target.lease,
            epoch: target.epoch,
            id: target.id,
            request,
            op,
            files: (peer.file_policy && op == TextOp::Copy && !self.files_enabled).then_some(false),
            value,
        })
        .map_err(|_| ("failed", "文本通道不可用"))?;
        self.pending = Some(PendingText {
            request,
            cli,
            op,
            target,
            started: Instant::now(),
            local_sequence,
            paste_after_copy: false,
        });
        Ok(())
    }
    pub fn set_clipboard(&mut self, local: u8, remote: Option<bool>, file_drops: bool) {
        // Old peers can still service explicit menu actions. Only the new
        // negotiated protocol can distinguish a fresh copy from old text.
        let mode = match (local != 0, remote) {
            (false, _) | (_, Some(false)) => 0,
            (true, None) => 1,
            (true, Some(true)) => 2,
        };
        self.auto_download = local == 3;
        let files_enabled = mode == 2 && local >= 2 && file_drops;
        if mode != self.clipboard_mode || files_enabled != self.files_enabled {
            let changed = mode != self.clipboard_mode;
            self.files_enabled = files_enabled;
            self.clipboard_mode = mode;
            if changed {
                self.clear_selection();
            }
            if mode == 0 && self.pending.is_some_and(|p| p.op != TextOp::Input) {
                self.invalidate_input();
            }
            unsafe { viewer_clipboard_mode(if files_enabled { 3 } else { mode }) }
        }
    }
    pub fn refresh_paste_hint(&mut self) {
        let source = if self.clipboard_mode != 2 {
            1 // ordinary keys
        } else if let Some(p) = self.pending {
            if p.op == TextOp::Copy {
                2
            } else {
                4
            }
        } else if self
            .remote_selection
            .is_some_and(|s| s.sequence == mini_host::clipboard_sequence())
        {
            if self.uncertain {
                3
            } else {
                1
            }
        } else {
            0
        };
        let hint = (
            source,
            self.files_enabled && self.files.offer_ready() && self.file_sequence.is_some(),
        );
        if self.last_hint != Some(hint) {
            self.last_hint = Some(hint);
            unsafe { viewer_paste_source(source, hint.1) }
        }
    }
    fn remember(&mut self, target: TextTarget, sequence: u32, uncertain: bool) {
        self.remote_selection =
            (self.clipboard_mode == 2).then(|| RemoteSelection::new(target, sequence));
        self.uncertain = uncertain;
    }
    fn clear_selection(&mut self) {
        self.remote_selection = None;
        self.file_sequence = None;
    }
    pub fn cut(&mut self, target: TextTarget, sequence: u32) {
        // Stop a preceding Copy (including a file offer) from replacing
        // the clipboard after the user has moved on to a cut.
        if self.pending.is_some_and(|p| p.cli.is_none()) {
            self.pending = None;
        }
        self.file_sequence = None;
        self.files.revoke_offer();
        self.remember(target, sequence, false);
    }
    fn paste_route(&mut self, target: TextTarget, sequence: u32, explicit: bool) -> PasteRoute {
        if let Some(p) = self.pending.as_mut() {
            if p.op != TextOp::Copy || p.target != target {
                return PasteRoute::Busy;
            }
            if p.local_sequence == Some(sequence) {
                p.paste_after_copy = true;
                return PasteRoute::WaitForCopy;
            }
            // A new Ctrl+V after an intervening local copy supersedes the
            // old request. Its delayed reply can no longer write or paste.
            self.pending = None;
        }
        if self.remote_selection == Some(RemoteSelection::new(target, sequence)) {
            if self.uncertain && !explicit {
                return PasteRoute::Choose;
            }
            self.uncertain = false;
            return PasteRoute::Remote;
        }
        if explicit {
            return PasteRoute::Remote;
        }
        self.remote_selection = None;
        PasteRoute::Transfer
    }
    pub fn clipboard(&mut self, peer: &Peer, target: TextTarget, action: i32, pressed: u32) {
        if !unsafe { viewer_foreground() } {
            return;
        }
        if action == 5 {
            self.save_files(target);
            return;
        }
        if action == 3 || action == 4 {
            // The explicit remote action works even without clipboard sharing.
            if action == 3 && self.clipboard_mode != 2 {
                return;
            }
            match self.paste_route(target, mini_host::clipboard_sequence(), action == 4) {
                PasteRoute::WaitForCopy => return,
                PasteRoute::Choose => return notice("未确认远端复制，请在输入菜单选择粘贴来源"),
                PasteRoute::Busy => return notice("文本操作进行中，请稍后再试"),
                PasteRoute::Remote => {
                    if target.send_chord(peer, 29, 47).is_err() {
                        notice("远端粘贴未完成");
                    }
                    return;
                }
                PasteRoute::Transfer => {}
            }
        }
        if self.clipboard_mode == 0 {
            return;
        }
        let op = match action {
            0 => TextOp::Pull,
            1 => TextOp::Push,
            2 => TextOp::Copy,
            3 => TextOp::Paste,
            _ => return,
        };
        if op == TextOp::Copy {
            // A late failure must not send a previous local selection on a
            // subsequent Ctrl+V, even after the pending slot has been cleared.
            self.remember(target, pressed, true);
        }
        if self.files.offered()
            && matches!(op, TextOp::Push | TextOp::Paste)
            && unsafe { viewer_owns_files() }
        {
            return notice("请先取回远端文件，或在本机重新复制文字");
        }
        if self.files.discard_offer(peer).is_err() || self.files.scope().is_some() {
            return notice("请等待当前文件传输完成或取消");
        }
        if op == TextOp::Paste {
            let paths = mini_host::clipboard_files();
            if pressed != mini_host::clipboard_sequence() {
                return notice("本机剪贴板已变化，请重新粘贴");
            }
            if let Some(paths) = paths {
                if !self.files_enabled {
                    return notice("请在两端允许远控文件传输并重新直连");
                }
                return self.upload(peer, target, mini_core::files::Mode::Paste, paths);
            }
        }
        if let Err((_, message)) = self.start_text(peer, target, op, None, None, Some(pressed)) {
            notice(message);
        }
    }
    pub fn complete(
        &mut self,
        id: u64,
        status: &str,
        value: &str,
        active: Option<(&Peer, TextTarget)>,
    ) {
        let Some(p) = self.pending.filter(|p| p.request == id) else {
            return;
        };
        self.pending = None;
        let active = active.filter(|(_, target)| *target == p.target);
        // A user may have switched to a local editor immediately after Ctrl+C.
        // Accept the result there only if nothing newer was copied locally.
        let unchanged = p
            .local_sequence
            .is_none_or(|seq| seq == mini_host::clipboard_sequence())
            && (p.cli.is_some() || p.op == TextOp::Copy || unsafe { viewer_foreground() });
        let reply = if p.started.elapsed() > Duration::from_secs(4) {
            json!({"error":"timeout","message":"未收到文本确认，请检查远端后再试"})
        } else if p.cli.is_some() && !unchanged {
            json!({"error":"clipboard_changed","message":"本机剪贴板已变化，已保留新内容"})
        } else if active.is_none() || !unchanged {
            json!({"error":"stale_frame","message":"视图已变化"})
        } else if status == "disabled" {
            json!({"error":"disabled","message":"请在被控端开启共享剪贴板"})
        } else if status != "ok"
            || (p.op.returns_text() && !mini_host::clipboard_write_checked(value, p.local_sequence))
        {
            json!({"error":"failed","message":"文本操作未完成，请检查剪贴板格式和权限"})
        } else {
            if p.op == TextOp::Copy {
                self.remember(p.target, mini_host::clipboard_sequence(), false);
            } else if p.op == TextOp::Push && p.cli.is_none() {
                self.remote_selection = None;
            }
            json!({"accepted":true})
        };
        if p.op == TextOp::Copy && reply.get("error").is_some() {
            self.files.revoke_offer();
        }
        if let Some(cli) = p.cli {
            let _ = writeln!(std::io::stdout(), "CLI {cli} {reply}");
            return;
        }
        // Ctrl+C can also mean "interrupt" in a terminal.
        if (p.op == TextOp::Copy && (!p.paste_after_copy || !unsafe { viewer_foreground() }))
            || (p.op == TextOp::Paste && reply["error"] == "stale_frame")
        {
            return;
        }
        if let Some(message) = reply["message"].as_str() {
            notice(if p.paste_after_copy {
                "未收到本次复制结果，已取消粘贴"
            } else {
                message
            });
        } else if p.op == TextOp::Pull {
            notice("已取回远端剪贴板文字");
        } else if let Some((peer, target)) = active.filter(|_| p.op != TextOp::Paste) {
            // Manual push or a fast Ctrl+C, Ctrl+V pair awaiting its new copy.
            if target.send_chord(peer, 29, 47).is_err() {
                notice("文字已发送，粘贴未完成");
                return;
            }
            notice("已向远端发送粘贴快捷键");
        }
    }
    pub fn expire(&mut self) {
        if let Some(p) = self.pending {
            if p.started.elapsed() > Duration::from_secs(4) {
                self.complete(p.request, "timeout", "", None);
            }
        }
    }
    pub fn invalidate_input(&mut self) {
        self.clear_selection();
        self.invalidate_pending();
    }
    pub fn invalidate_pending(&mut self) {
        self.files.revoke_offer();
        self.file_sequence = None;
        if let Some(p) = self.pending {
            self.cancel_deferred_paste();
            self.complete(p.request, "stale_frame", "", None);
        }
    }
    fn cancel_deferred_paste(&mut self) {
        if let Some(p) = self.pending.as_mut() {
            p.paste_after_copy = false;
        }
    }
    pub fn cancel_clipboard(&mut self) {
        self.cancel_deferred_paste();
        if let Some(p) = self
            .pending
            .filter(|p| p.cli.is_none() && p.op != TextOp::Copy)
        {
            self.complete(p.request, "stale_frame", "", None);
        }
    }
    fn command(&mut self, q: &Value, ctx: &mut Context<'_>, request: u64) -> Value {
        let (w, h) = self.size;
        let generation = format!("{:x}-{}-{}", self.started, ctx.epoch, ctx.control.version);
        let op = q["cmd"].as_str().unwrap_or("");
        let invalid = json!({"error":"invalid_args","message":"无效的控制参数"});
        ctx.stats["generation"] = json!(generation);
        ctx.stats["width"] = w.into();
        ctx.stats["height"] = h.into();
        ctx.stats["text_supported"] = ctx.peer.text.into();
        if ctx.peer.view_only() {
            ctx.stats["input_ready"] = false.into();
            if matches!(
                op,
                "client.input" | "client.select" | "client.text" | "client.control"
            ) {
                return json!({"error":"read_only","message":"仅观看，不能操作对方桌面"});
            }
        }
        if op == "client.stats" {
            return ctx.stats.take();
        }
        if op == "client.displays" {
            return json!({"displays":ctx.list,"dual":ctx.dual,"view":ctx.stats["view"],"selected":ctx.selected,"input_ready":ctx.ready&&ctx.control.owns()});
        }
        if !ctx.ready {
            return json!({"error":"not_ready","message":"等待首帧和选屏确认"});
        }
        if op == "client.control" {
            let Ok(action) = serde_json::from_value(q["action"].clone()) else {
                return invalid;
            };
            if !ctx.control.allows(action) {
                return json!({"error":"busy","message":"当前不能切换控制权","control":ctx.control});
            }
            let m = Msg::InputRequest {
                epoch: ctx.epoch,
                version: ctx.control.version,
                action,
            };
            return if ctx.peer.send(&m).is_ok() {
                json!({"requested":true})
            } else {
                json!({"error":"failed","message":"控制通道不可用"})
            };
        }
        if op == "client.select" {
            let Ok(id) = serde_json::from_value::<u32>(q["display"].clone()) else {
                return invalid;
            };
            if !(ctx.list.iter().any(|d| d.id == id) || id == 0 && ctx.dual) {
                return invalid;
            }
            if ctx.stats["view"] != id {
                *ctx.change = Some(id)
            }
            return json!({"accepted":true,"view":id});
        }
        if q["generation"] != generation {
            return json!({"error":"stale_frame","message":"视图已变化，请重新截图"});
        }
        if matches!(op, "client.input" | "client.text") && !ctx.control.owns() {
            return json!({"error":"busy","message":"当前没有控制权","control":ctx.control});
        }
        match op {
            "client.text" => {
                let Ok(op) = serde_json::from_value::<TextOp>(q["op"].clone()) else {
                    return invalid;
                };
                let target = TextTarget {
                    epoch: ctx.epoch,
                    id: ctx.selected,
                    lease: ctx.control.lease(),
                };
                match self.start_text(
                    ctx.peer,
                    target,
                    op,
                    q["value"].as_str(),
                    Some(request),
                    None,
                ) {
                    Ok(()) => Value::Null,
                    Err((error, message)) => json!({"error":error,"message":message}),
                }
            }
            "client.input" => {
                let Ok(messages) = input(q, ctx) else {
                    return invalid;
                };
                for m in messages {
                    if ctx.peer.send(&m).is_err() {
                        let _ = ctx.peer.send(&Msg::Release);
                        return json!({"error":"failed","message":"输入通道已断开"});
                    }
                }
                json!({"accepted":true})
            }
            "client.probe" => {
                let mut sample = [0u8; 64 * 36 * 3];
                let rc = unsafe {
                    viewer_probe(sample.as_mut_ptr(), sample.len() as i32, w as i32, h as i32)
                };
                if rc < 0 {
                    return json!({"error":"failed","message":"无法读取解码帧"});
                }
                json!({"sample":BASE64_STANDARD.encode(sample)})
            }
            "client.snapshot" => {
                let mut rgb = vec![0u8; (w * h * 3) as usize];
                if w == 0
                    || h == 0
                    || unsafe { viewer_rgb(rgb.as_mut_ptr(), w as i32, h as i32) } < 0
                {
                    return json!({"error":"failed","message":"无法读取解码帧"});
                }
                ctx.stats["pixels"] = BASE64_STANDARD.encode(rgb).into();
                ctx.stats.take()
            }
            _ => invalid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: TextTarget = TextTarget {
        epoch: 4,
        id: 2,
        lease: Some(7),
    };

    fn viewer() -> ViewerState {
        let mut v = ViewerState::new();
        v.clipboard_mode = 2;
        v
    }

    fn copying() -> PendingText {
        PendingText {
            request: 9,
            cli: None,
            op: TextOp::Copy,
            target: SCREEN,
            started: Instant::now(),
            local_sequence: Some(18),
            paste_after_copy: false,
        }
    }

    #[test]
    fn cut_keeps_the_remote_source_only_for_this_viewer_and_selection() {
        let mut v = viewer();
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Transfer);
        v.cut(SCREEN, 18);
        v.cancel_clipboard(); // ordinary click, zoom or window focus change
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Remote);
        v.invalidate_pending(); // quality change, same target
        let updated = TextTarget { epoch: 5, ..SCREEN };
        assert_eq!(v.paste_route(updated, 18, false), PasteRoute::Remote);
        assert_eq!(v.paste_route(updated, 19, false), PasteRoute::Transfer);
        assert_eq!(v.paste_route(updated, 19, true), PasteRoute::Remote);
        assert_eq!(v.paste_route(updated, 19, false), PasteRoute::Transfer);
        for other in [
            TextTarget { id: 1, ..SCREEN },
            TextTarget {
                lease: Some(8),
                ..SCREEN
            },
        ] {
            v.cut(SCREEN, 18);
            assert_eq!(v.paste_route(other, 18, false), PasteRoute::Transfer);
            assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Transfer);
        }
        v.cut(SCREEN, 18);
        v.invalidate_input();
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Transfer);
        v.clipboard_mode = 0;
        v.cut(SCREEN, 18);
        assert!(v.remote_selection.is_none());
        assert_eq!(v.paste_route(SCREEN, 18, true), PasteRoute::Remote);
    }

    #[test]
    fn unconfirmed_copy_never_falls_back_to_local_text_or_files() {
        let mut v = viewer();
        v.remember(SCREEN, 18, true);
        v.pending = Some(copying());
        v.complete(9, "failed", "", None);
        for _ in 0..2 {
            assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Choose);
        }
        assert_eq!(v.paste_route(SCREEN, 18, true), PasteRoute::Remote);
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Remote);
        v.remember(SCREEN, 18, true);
        v.invalidate_pending();
        assert_eq!(
            v.paste_route(TextTarget { epoch: 5, ..SCREEN }, 18, false),
            PasteRoute::Choose
        );
        assert_eq!(v.paste_route(SCREEN, 19, false), PasteRoute::Transfer);
        v.remember(SCREEN, 19, true);
        v.cut(SCREEN, 19);
        assert_eq!(v.paste_route(SCREEN, 19, false), PasteRoute::Remote);
    }

    #[test]
    fn pending_copy_never_replays_over_a_newer_cut_or_local_copy() {
        let mut v = viewer();
        v.pending = Some(copying());
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::WaitForCopy);
        assert!(v.pending.unwrap().paste_after_copy);
        v.cancel_clipboard();
        assert!(!v.pending.unwrap().paste_after_copy);
        assert_eq!(v.paste_route(SCREEN, 19, false), PasteRoute::Transfer);
        assert!(v.pending.is_none());
        v.pending = Some(copying());
        v.file_sequence = Some(18);
        v.cut(SCREEN, 18);
        assert!(v.pending.is_none() && v.file_sequence.is_none());
        assert_eq!(v.paste_route(SCREEN, 18, false), PasteRoute::Remote);
        v.pending = Some(PendingText {
            cli: Some(4),
            op: TextOp::Push,
            ..copying()
        });
        v.cut(SCREEN, 19);
        assert_eq!(v.paste_route(SCREEN, 19, true), PasteRoute::Busy);
        assert_eq!(v.pending.unwrap().cli, Some(4));
    }
}
