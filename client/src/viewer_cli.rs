//! Commands run on the viewer thread, serialized with local input and view changes.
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
}
pub struct ViewerState {
    pub size: (u32, u32),
    started: u128,
    pending: Option<(u64, TextOp, u32, Instant)>,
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
            size: (0, 0),
            pending: None,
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
    pub fn complete(&mut self, id: u64, status: &str, value: &str, epoch: u32, ready: bool) {
        let Some((request, op, issued, start)) = self.pending else {
            return;
        };
        if request != id {
            return;
        }
        self.pending = None;
        let reply = if start.elapsed() > Duration::from_secs(4) {
            json!({"error":"timeout","message":"未收到文本确认，请检查远端后再试"})
        } else if issued != epoch || !ready {
            json!({"error":"stale_frame","message":"视图已变化"})
        } else if status == "disabled" {
            json!({"error":"disabled","message":"被控端未开启文本剪贴板"})
        } else if status != "ok" || (op == TextOp::Pull && !mini_host::clipboard_write(value)) {
            json!({"error":"failed","message":"文本操作未完成，请检查剪贴板格式和权限"})
        } else {
            json!({"accepted":true})
        };
        let _ = writeln!(std::io::stdout(), "CLI {id} {reply}");
    }
    pub fn expire(&mut self) {
        if let Some((id, _, _, start)) = self.pending {
            if start.elapsed() > Duration::from_secs(4) {
                self.complete(id, "timeout", "", 0, false);
            }
        }
    }
    pub fn invalidate_input(&mut self) {
        if let Some((id, ..)) = self.pending {
            self.complete(id, "stale_frame", "", 0, false);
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
                if !ctx.peer.text {
                    return json!({"error":"unsupported","message":"请升级被控端至 0.14.0"});
                }
                if self.pending.is_some() {
                    return json!({"error":"busy","message":"文本操作进行中"});
                }
                let Ok(op) = serde_json::from_value::<TextOp>(q["op"].clone()) else {
                    return invalid;
                };
                let value = match op {
                    TextOp::Pull => String::new(),
                    TextOp::Push => match mini_host::clipboard_read() {
                        Some(v) => v,
                        None => {
                            return json!({"error":"invalid_text","message":"本机剪贴板没有可传输的短文本"})
                        }
                    },
                    TextOp::Input => match q["value"].as_str().filter(|s| valid_text(s)) {
                        Some(v) => v.to_owned(),
                        None => return invalid,
                    },
                };
                if ctx
                    .peer
                    .send(&Msg::Text {
                        lease: ctx.control.lease(),
                        epoch: ctx.epoch,
                        id: ctx.selected,
                        request,
                        op,
                        value,
                    })
                    .is_err()
                {
                    return json!({"error":"failed","message":"文本通道不可用"});
                }
                self.pending = Some((request, op, ctx.epoch, Instant::now()));
                Value::Null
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
