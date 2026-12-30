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

pub struct ViewerState {
    files: mini_host::file_viewer::Viewer,
    file_sequence: Option<u32>,
    pub size: (u32, u32),
    started: u128,
    next_text: u64,
    clipboard_mode: u32,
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
    ) -> Result<(), (&'static str, &'static str)> {
        if peer.view_only() || !peer.text {
            return Err(("unsupported", "被控端不支持文本传输"));
        }
        if self.pending.is_some() {
            return Err(("busy", "文本操作进行中"));
        }
        if op.shortcut() && (cli.is_some() || !peer.clipboard_keys || self.clipboard_mode != 2) {
            return Err(("unsupported", "此连接未启用跨设备复制粘贴"));
        }
        let value = match op {
            TextOp::Pull | TextOp::Copy => String::new(),
            TextOp::Push | TextOp::Paste => mini_host::clipboard_read()
                .ok_or(("invalid_text", "本机剪贴板没有可传输的短文本"))?,
            TextOp::Input => input
                .filter(|s| valid_text(s))
                .ok_or(("invalid_args", "无效的控制参数"))?
                .to_owned(),
        };
        // Menu actions and CLI commands share the same sequence and pending slot.
        self.next_text += 1;
        let request = self.next_text;
        let local_sequence = (op == TextOp::Copy).then(mini_host::clipboard_sequence);
        peer.send(&Msg::Text {
            lease: target.lease,
            epoch: target.epoch,
            id: target.id,
            request,
            op,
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
    pub fn set_clipboard(&mut self, local: bool, remote: Option<bool>, file_drops: bool) {
        // Old peers can still service explicit menu actions. Only the new
        // negotiated protocol can distinguish a fresh copy from old text.
        let mode = match (local, remote) {
            (false, _) | (_, Some(false)) => 0,
            (true, None) => 1,
            (true, Some(true)) => 2,
        };
        if mode != self.clipboard_mode {
            self.clipboard_mode = mode;
            if mode == 0 && self.pending.is_some_and(|p| p.cli.is_none()) {
                self.invalidate_input();
            }
            unsafe { viewer_clipboard_mode(if mode == 2 && file_drops { 3 } else { mode }) }
        }
    }
    pub fn clipboard(&mut self, peer: &Peer, target: TextTarget, action: i32) {
        if self.clipboard_mode == 0 || !unsafe { viewer_foreground() } {
            return;
        }
        let op = match action {
            0 => TextOp::Pull,
            1 => TextOp::Push,
            2 => TextOp::Copy,
            3 => TextOp::Paste,
            _ => return,
        };
        if let Some(p) = self.pending.as_mut() {
            if op == TextOp::Paste && p.op == TextOp::Copy && p.target == target {
                p.paste_after_copy = true;
                return;
            }
        }
        if self.files.scope().is_some() {
            return notice("请等待当前文件传输完成或取消");
        }
        if op == TextOp::Paste {
            if let Some(paths) = mini_host::clipboard_files() {
                return self.upload(peer, target, mini_core::files::Mode::Paste, paths);
            }
        }
        if let Err((_, message)) = self.start_text(peer, target, op, None, None) {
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
        let unchanged = match p.local_sequence {
            Some(seq) => seq == mini_host::clipboard_sequence(),
            None => p.cli.is_some() || unsafe { viewer_foreground() },
        };
        let reply = if p.started.elapsed() > Duration::from_secs(4) {
            json!({"error":"timeout","message":"未收到文本确认，请检查远端后再试"})
        } else if active.is_none() || !unchanged {
            json!({"error":"stale_frame","message":"视图已变化"})
        } else if status == "disabled" {
            json!({"error":"disabled","message":"请在被控端开启共享剪贴板"})
        } else if status != "ok" || (p.op.returns_text() && !mini_host::clipboard_write(value)) {
            json!({"error":"failed","message":"文本操作未完成，请检查剪贴板格式和权限"})
        } else {
            json!({"accepted":true})
        };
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
            notice(message);
        } else if p.op == TextOp::Pull {
            notice("已取回远端剪贴板文字");
        } else if let Some((peer, target)) = active.filter(|_| p.op != TextOp::Paste) {
            // Manual push or a fast Ctrl+C, Ctrl+V pair awaiting its new copy.
            for (scan, down) in [(29, true), (47, true), (47, false), (29, false)] {
                if peer
                    .send(&Msg::Key {
                        lease: target.lease,
                        epoch: target.epoch,
                        id: target.id,
                        scan,
                        down,
                    })
                    .is_err()
                {
                    let _ = peer.send(&Msg::Release);
                    notice("文字已发送，粘贴未完成");
                    return;
                }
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
        if let Some(p) = self.pending {
            self.complete(p.request, "stale_frame", "", None);
        }
    }
    pub fn cancel_clipboard(&mut self) {
        if let Some(p) = self.pending.as_mut().filter(|p| p.op == TextOp::Copy) {
            p.paste_after_copy = false;
        } else if self.pending.is_some_and(|p| p.cli.is_none()) {
            self.invalidate_input();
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
                match self.start_text(ctx.peer, target, op, q["value"].as_str(), Some(request)) {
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
