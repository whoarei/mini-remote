//! Commands run on the viewer thread, serialized with local input and view changes.
use anyhow::{ensure, Result};
use base64::prelude::*;
use mini_core::{rtc::Peer, Display, Msg};
use serde_json::{json, Value};
use std::{
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

extern "C" {
    fn viewer_rgb(dst: *mut u8, width: i32, height: i32) -> i32;
}
pub struct ViewerState {
    pub size: (u32, u32),
    started: u128,
}
pub struct Context<'a> {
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
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        }
    }
    pub fn handle(&self, line: &str, ctx: &mut Context<'_>) {
        let Some((id, body)) = line.split_once(' ') else {
            return;
        };
        let Ok(q) = serde_json::from_str::<Value>(body) else {
            return;
        };
        let value = self.command(&q, ctx);
        let _ = writeln!(std::io::stdout(), "CLI {id} {value}");
    }
    fn command(&self, q: &Value, ctx: &mut Context<'_>) -> Value {
        let (w, h) = self.size;
        let generation = format!("{:x}-{}", self.started, ctx.epoch);
        let op = q["cmd"].as_str().unwrap_or("");
        let invalid = json!({"error":"invalid_args","message":"无效的控制参数"});
        ctx.stats["generation"] = json!(generation);
        ctx.stats["width"] = w.into();
        ctx.stats["height"] = h.into();
        if op == "client.stats" {
            return ctx.stats.take();
        }
        if op == "client.displays" {
            return json!({"displays":ctx.list,"dual":ctx.dual,"view":ctx.stats["view"],"selected":ctx.selected,"input_ready":ctx.ready});
        }
        if !ctx.ready {
            return json!({"error":"not_ready","message":"等待首帧和选屏确认"});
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
        match op {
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
            "client.snapshot" | "client.probe" => {
                let mut rgb = vec![0u8; (w * h * 3) as usize];
                if w == 0
                    || h == 0
                    || unsafe { viewer_rgb(rgb.as_mut_ptr(), w as i32, h as i32) } < 0
                {
                    return json!({"error":"failed","message":"无法读取解码帧"});
                }
                if op == "client.probe" {
                    let mut sample = Vec::new();
                    for y in 0..36 {
                        for x in 0..64 {
                            let i = (((y * h / 36) * w + x * w / 64) * 3) as usize;
                            sample.extend(rgb[i..i + 3].iter().map(|channel| channel / 16));
                        }
                    }
                    json!({"sample":BASE64_STANDARD.encode(sample)})
                } else {
                    ctx.stats["pixels"] = BASE64_STANDARD.encode(rgb).into();
                    ctx.stats.take()
                }
            }
            _ => invalid,
        }
    }
}
