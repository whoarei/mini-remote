//! Local screenshot processing. Paths never leave mrctl. A frame token names
//! the viewer generation and describes the crop and scale seen by the caller.
use super::*;
use base64::prelude::*;
use std::time::Instant;

fn num(s: &str, max: u32) -> Result<u32> {
    let n = s.parse::<u32>().context("需要非负整数")?;
    ensure!(n <= max, "参数超出范围");
    Ok(n)
}
fn coords(s: &str) -> Result<Vec<u32>> {
    s.split(',').map(|n| num(n, 8192)).collect()
}

pub fn parse(args: &[&str]) -> Result<Value> {
    let mut args = args.iter().copied();
    let op = args.next().context("缺少操作")?;
    let count = match op {
        "screenshot" => 0,
        "click" | "right-click" | "double-click" | "move" => 2,
        "drag" => 4,
        "scroll" | "key" | "type" | "wait" | "clipboard" => 1,
        _ => bail!("命令或参数无效，请参阅 mrctl --help"),
    };
    let mut params: Vec<_> = args.by_ref().take(count).collect();
    ensure!(params.len() == count, "操作参数不完整");
    let mut q = json!({"cmd":"action","op":op});
    let mut options = args.peekable();
    if op == "scroll" && options.peek().is_some_and(|s| !s.starts_with('-')) {
        params.extend(options.by_ref().take(2));
        ensure!(params.len() == 3, "需要 X Y");
    }
    while let Some(opt) = options.next() {
        let key = match opt {
            "-o" | "--output" => "file",
            "--region" => "region",
            "--width" => "width",
            "--frame" => "frame",
            "--after" => "after",
            "--timeout" => "timeout",
            "--wait-change" => "wait",
            "--wait-stable" => "stable",
            "--stable-ms" => "quiet",
            _ => bail!("未知选项，请参阅 mrctl --help"),
        };
        ensure!(q[key].is_null(), "选项重复");
        if key == "wait" || key == "stable" {
            q[key] = true.into();
            continue;
        }
        let v = options.next().context("选项缺少值")?;
        q[key] = match key {
            "width" => {
                let w = num(v, 3840)?;
                ensure!(w > 0, "宽度必须大于零");
                w.into()
            }
            "timeout" | "after" => num(v, 60000)?.into(),
            "quiet" => {
                let ms = num(v, 60000)?;
                ensure!(ms >= 120, "稳定时间至少为 120 毫秒");
                ms.into()
            }
            "region" => {
                let region = coords(v)?;
                ensure!(
                    region.len() == 4 && region[2] > 0 && region[3] > 0,
                    "区域格式为 X,Y,W,H"
                );
                json!(region)
            }
            _ => {
                ensure!(!v.is_empty(), "缺少参数");
                v.into()
            }
        };
    }
    if op == "wait" {
        ensure!(
            matches!(params[0], "change" | "stable"),
            "请指定 change 或 stable"
        );
        q[if params[0] == "change" {
            "wait"
        } else {
            "stable"
        }] = true.into()
    }
    ensure!(
        op != "screenshot" || q["file"].is_string(),
        "请用 -o 指定 PNG 路径"
    );
    ensure!(
        q["file"].is_string() || (q["width"].is_null() && q["region"].is_null()),
        "裁剪或缩放需要 -o"
    );
    ensure!(
        q["wait"] == true || q["stable"] == true || q["timeout"].is_null(),
        "--timeout 需要等待变化或稳定"
    );
    ensure!(
        q["stable"] == true || q["quiet"].is_null(),
        "--stable-ms 需要等待稳定"
    );
    if q["stable"] == true {
        ensure!(
            q["quiet"].as_u64().unwrap_or(600) <= q["timeout"].as_u64().unwrap_or(5000),
            "稳定时间不能超过总超时"
        );
    }
    ensure!(
        (q["wait"] != true && q["stable"] != true) || q["after"].is_null(),
        "等待方式冲突"
    );
    match op {
        "type" if params[0] == "--stdin" => q["stdin"] = true.into(),
        "type" => set_text(&mut q, params[0])?,
        "key" => q["keys"] = json!(keys(op, params[0])?),
        "clipboard" => {
            ensure!(matches!(params[0], "push" | "pull"), "请指定 push 或 pull");
            q["transfer"] = params[0].into();
        }
        "scroll" => {
            let n = params.remove(0).parse::<i32>().context("需要滚轮步数")?;
            ensure!(
                n != 0 && n.unsigned_abs() <= 24,
                "滚轮步数须在 ±24 内且非零"
            );
            q["steps"] = n.into();
        }
        _ => {}
    }
    if !matches!(op, "key" | "type" | "wait" | "clipboard") {
        q["points"] = json!(params
            .iter()
            .map(|s| num(s, 8192))
            .collect::<Result<Vec<_>>>()?);
    }
    Ok(q)
}

pub fn set_text(q: &mut Value, text: &str) -> Result<()> {
    ensure!(
        !text.is_empty()
            && text.len() <= 1536
            && text
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r')),
        "请输入 1 至 1536 字节的 UTF-8 文本"
    );
    if text.len() <= 256 && text.bytes().all(|b| (32..=126).contains(&b)) {
        q["keys"] = json!(keys("type", text)?);
    } else {
        q["transfer"] = "input".into();
        q["value"] = text.into();
    }
    Ok(())
}

fn scan(name: &str) -> Option<u16> {
    for (row, start) in [
        ("1234567890-=", 2),
        ("qwertyuiop[]", 16),
        ("asdfghjkl;'", 30),
        ("zxcvbnm,./", 44),
    ] {
        if name.len() == 1 {
            if let Some(i) = row.find(name) {
                return Some(start + i as u16);
            }
        }
    }
    Some(match name {
        "esc" | "escape" => 1,
        "backspace" => 14,
        "tab" => 15,
        "enter" | "return" => 28,
        "ctrl" | "control" => 29,
        "shift" => 42,
        "alt" => 56,
        "space" | " " => 57,
        "win" | "super" | "meta" => 0x15b,
        "capslock" => 58,
        "home" => 0x147,
        "up" => 0x148,
        "pageup" => 0x149,
        "left" => 0x14b,
        "right" => 0x14d,
        "end" => 0x14f,
        "down" => 0x150,
        "pagedown" => 0x151,
        "insert" => 0x152,
        "delete" | "del" => 0x153,
        "\\" => 43,
        "\x60" => 41,
        _ => match name.strip_prefix('f')?.parse::<u16>().ok()? {
            n @ 1..=10 => 58 + n,
            11 => 87,
            12 => 88,
            _ => return None,
        },
    })
}
fn keys(op: &str, text: &str) -> Result<Vec<Value>> {
    let mut events = vec![];
    let mut chord = |codes: Vec<u16>| {
        for &scan in &codes {
            events.push(json!({"scan":scan,"down":true}))
        }
        for scan in codes.into_iter().rev() {
            events.push(json!({"scan":scan,"down":false}))
        }
    };
    if op == "key" {
        let mut codes = vec![];
        for name in text.to_ascii_lowercase().split('+') {
            let n = scan(name).context("不支持的按键")?;
            ensure!(codes.len() < 6 && !codes.contains(&n), "无效组合键");
            codes.push(n)
        }
        chord(codes);
    } else {
        ensure!(
            !text.is_empty() && text.len() <= 256,
            "请输入 1 至 256 个 ASCII 字符"
        );
        for c in text.chars() {
            let shifted = "!@#$%^&*()_+{}:\"<>?~|".find(c);
            let key = if let Some(i) = shifted {
                b"1234567890-=[];',./\x60\\"[i] as char
            } else {
                c.to_ascii_lowercase()
            };
            let n = scan(&key.to_string()).context("当前 type 仅支持美式键盘可打印 ASCII 字符")?;
            chord(if shifted.is_some() || c.is_ascii_uppercase() {
                vec![42, n]
            } else {
                vec![n]
            });
        }
    }
    Ok(events)
}

#[derive(Clone, Copy)]
struct Geometry {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    out_w: u32,
    out_h: u32,
}
fn axis(x: u32, from: u32, to: u32) -> u32 {
    if from == 1 {
        return (to - 1) / 2;
    }
    (x * (to - 1) + (from - 1) / 2) / (from - 1)
}
impl Geometry {
    fn new(q: &Value, width: u32, height: u32) -> Result<Self> {
        let (x, y, w, h) = if let Some(r) = q["region"].as_array() {
            (
                r[0].as_u64().unwrap() as u32,
                r[1].as_u64().unwrap() as u32,
                r[2].as_u64().unwrap() as u32,
                r[3].as_u64().unwrap() as u32,
            )
        } else {
            (0, 0, width, height)
        };
        ensure!(x + w <= width && y + h <= height, "截图区域超出画面");
        let out_w = q["width"].as_u64().unwrap_or(w as u64) as u32;
        ensure!(out_w <= w, "输出宽度超过截图区域");
        let out_h = ((out_w * h + w / 2) / w).max(1);
        Ok(Self {
            x,
            y,
            w,
            h,
            out_w,
            out_h,
        })
    }
    fn token(self, gen: &str) -> String {
        format!(
            "{}:{},{},{},{},{},{}",
            gen, self.x, self.y, self.w, self.h, self.out_w, self.out_h
        )
    }
    fn from_token(token: &str, gen: &str, width: u32, height: u32) -> Result<Self> {
        let (prefix, params) = token.split_once(':').context("无效截图编号")?;
        ensure!(prefix == gen, "画面已切换");
        let p = coords(params)?;
        let &[x, y, w, h, out_w, out_h] = p.as_slice() else {
            bail!("无效截图编号")
        };
        ensure!(
            out_w > 0 && out_h > 0 && out_w <= w && out_h <= h && x + w <= width && y + h <= height,
            "无效截图范围"
        );
        Ok(Self {
            x,
            y,
            w,
            h,
            out_w,
            out_h,
        })
    }
    fn position(self, x: u32, y: u32) -> (u32, u32) {
        (
            self.x + axis(x, self.out_w, self.w),
            self.y + axis(y, self.out_h, self.h),
        )
    }
}
fn size(s: &Value) -> Result<(u32, u32)> {
    let (w, h) = (
        s["width"].as_u64().context("缺少宽度")?,
        s["height"].as_u64().context("缺少高度")?,
    );
    ensure!(
        (2..=3840).contains(&w) && (2..=if s["view"] == 0 { 1080 } else { 2160 }).contains(&h),
        "无效画面尺寸"
    );
    Ok((w as u32, h as u32))
}
fn events(q: &Value, s: &Value, g: Geometry) -> Result<Vec<Value>> {
    if let Some(keys) = q["keys"].as_array() {
        return Ok(keys.clone());
    }
    let (w, h) = size(s)?;
    let p = q["points"].as_array().context("缺少坐标")?;
    let point = |i: usize| -> Result<(u32, u32)> {
        let (x, y) = if p.is_empty() {
            (g.out_w / 2, g.out_h / 2)
        } else {
            (
                p[i].as_u64().unwrap() as u32,
                p[i + 1].as_u64().unwrap() as u32,
            )
        };
        ensure!(x < g.out_w && y < g.out_h, "坐标超出截图范围");
        let (mut x, y) = g.position(x, y);
        let width = if s["view"] == 0 {
            let half = w / 2;
            ensure!(s["selected"] == 1 + x / half, "请先选择目标显示器");
            x %= half;
            half
        } else {
            w
        };
        Ok((axis(x, width, 65536), axis(y, h, 65536)))
    };
    let (x, y) = point(0)?;
    let mut out = vec![];
    let mut mouse = |x: u32, y: u32, button: u8, down: bool| {
        out.push(json!({"x":x,"y":y,"button":button,"down":down}))
    };
    match q["op"].as_str().unwrap() {
        "move" => mouse(x, y, 0, false),
        "scroll" => {
            let n = q["steps"].as_i64().unwrap();
            for _ in 0..n.unsigned_abs() {
                mouse(x, y, if n > 0 { 4 } else { 5 }, true)
            }
        }
        "drag" => {
            let (u, v) = point(2)?;
            // Held::toggle deduplicates button-downs while each reliable packet moves the pointer.
            for i in 0..=12 {
                mouse(
                    (x * (12 - i) + u * i) / 12,
                    (y * (12 - i) + v * i) / 12,
                    1,
                    true,
                )
            }
            mouse(u, v, 1, false)
        }
        op => {
            let btn = if op == "right-click" { 3 } else { 1 };
            for _ in 0..if op == "double-click" { 2 } else { 1 } {
                mouse(x, y, btn, true);
                mouse(x, y, btn, false)
            }
        }
    }
    Ok(out)
}

fn save(q: &Value, mut s: Value) -> Result<Value> {
    let (w, h) = size(&s)?;
    let g = Geometry::new(q, w, h)?;
    let bytes = BASE64_STANDARD.decode(s["pixels"].take().as_str().context("缺少像素")?)?;
    ensure!(bytes.len() == (w * h * 3) as usize, "无效像素长度");
    let mut rgb = Vec::with_capacity((g.out_w * g.out_h * 3) as usize);
    for y in 0..g.out_h {
        for x in 0..g.out_w {
            let (sx, sy) = g.position(x, y);
            let i = ((sy * w + sx) * 3) as usize;
            rgb.extend_from_slice(&bytes[i..i + 3]);
        }
    }
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, g.out_w, g.out_h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&rgb)?;
        writer.finish()?;
    }
    let file = q["file"].as_str().context("缺少输出路径")?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut output = opts
        .open(file)
        .context("无法创建截图，请使用未占用的文件名")?;
    output.write_all(&png)?;
    Ok(
        json!({"file":file,"width":g.out_w,"height":g.out_h,"display":s["view"],
        "frame":g.token(s["generation"].as_str().context("缺少视图编号")?)}),
    )
}

fn err(code: &str, msg: impl ToString) -> Value {
    json!({"error":code,"message":msg.to_string()})
}

// A timeout or view switch between IPC calls must not leave Shift held.
fn batches(events: &[Value]) -> Vec<&[Value]> {
    let mut pending = events;
    let mut out = Vec::new();
    while !pending.is_empty() {
        let mut n = pending.len().min(32);
        if n < pending.len() && pending[0].get("scan").is_some() {
            // Each character has either one key or a Shift+key chord. End
            // immediately before the next key-down following a key-up.
            while n > 0 && !(pending[n - 1]["down"] == false && pending[n]["down"] == true) {
                n -= 1;
            }
            debug_assert!(n > 0);
        }
        out.push(&pending[..n]);
        pending = &pending[n..];
    }
    out
}
pub fn execute(q: Value) -> Result<Value> {
    let s = exchange(route(json!({"cmd":"client.stats"}), q["target"].as_str()))?;
    if s.get("error").is_some() {
        return Ok(s);
    }
    let input = !matches!(q["op"].as_str(), Some("screenshot" | "wait"));
    if s["input_ready"] != true && s["view_ready"] != true {
        return Ok(err("not_ready", "等待首帧和选屏确认"));
    }
    let gen = s["generation"].as_str().context("不支持的会话版本")?;
    if q.get("pinned").is_some_and(|g| g != gen) {
        return Ok(err("stale_frame", "批处理期间连接或视图已改变"));
    }
    // Pin every step (including probes and post-action screenshots) to the
    // resolved ID even when the initial selector was an IP or implicit.
    let selected = s["session"].as_str();
    let (w, h) = size(&s)?;
    if let Some(path) = q["file"].as_str() {
        if std::path::Path::new(path).exists() {
            return Ok(err("screenshot_failed", "截图文件已存在，请换用新文件名"));
        }
        if let Err(e) = Geometry::new(&q, w, h) {
            return Ok(err("invalid_args", e));
        }
    }
    let geom = if let Some(token) = q["frame"].as_str() {
        match Geometry::from_token(token, gen, w, h) {
            Ok(g) => g,
            Err(e) => return Ok(err("stale_frame", e)),
        }
    } else {
        Geometry::new(&Value::Null, w, h)?
    };
    if input && s["input_ready"] != true {
        return Ok(err("busy", "当前没有控制权，请先查看 client stats"));
    }
    let query = |cmd: &str| exchange(route(json!({"cmd":cmd,"generation":gen}), selected));
    let baseline = if q["wait"] == true || q["stable"] == true {
        let probe = query("client.probe")?;
        if probe.get("error").is_some() {
            return Ok(probe);
        }
        Some(probe)
    } else {
        None
    };
    if let Some(op) = q["transfer"].as_str() {
        if s["text_supported"] != true {
            return Ok(err("unsupported", "文本传输需要两端更新至 0.14.0"));
        }
        let reply = exchange(route(
            json!({"cmd":"client.text","generation":gen,"op":op,"value":q["value"].as_str().unwrap_or("")}),
            selected,
        ))?;
        if reply["accepted"] != true {
            return Ok(reply);
        }
    } else if input {
        let events = match events(&q, &s, geom) {
            Ok(v) => v,
            Err(e) => return Ok(err("invalid_args", e)),
        };
        for (i, chunk) in batches(&events).into_iter().enumerate() {
            let mut r = exchange(route(
                json!({"cmd":"client.input","generation":gen,"events":chunk}),
                selected,
            ))?;
            if r["accepted"] != true {
                if i > 0 {
                    r["partial"] = true.into()
                }
                return Ok(r);
            }
        }
    }
    if let Some(mut before) = baseline {
        let timeout = Duration::from_millis(q["timeout"].as_u64().unwrap_or(5000));
        let start = Instant::now();
        let mut quiet_since = start;
        let mut changed = false;
        let stable = Duration::from_millis(q["quiet"].as_u64().unwrap_or(600));
        loop {
            if start.elapsed() >= timeout {
                return Ok(
                    json!({"error":"timeout","message":"画面未在时限内满足等待条件","accepted":input,"changed":changed}),
                );
            }
            // Check early for a click response, then return to the idle cadence.
            // Stability checks retain the original sampling period.
            let elapsed = start.elapsed();
            let ms = if q["wait"] == true && !changed {
                match elapsed.as_millis() {
                    0..=120 => 20,
                    121..=360 => 60,
                    _ => 120,
                }
            } else {
                120
            };
            std::thread::sleep(Duration::from_millis(ms).min(timeout.saturating_sub(elapsed)));
            let mut next = query("client.probe")?;
            if next.get("error").is_some() {
                next["accepted"] = input.into();
                return Ok(next);
            }
            if next["sample"] != before["sample"] {
                changed = true;
                quiet_since = Instant::now();
                before = next;
            }
            if (changed || q["wait"] != true)
                && (q["stable"] != true || quiet_since.elapsed() >= stable)
            {
                break;
            }
        }
    } else if let Some(ms) = q["after"].as_u64() {
        std::thread::sleep(Duration::from_millis(ms))
    }
    let mut result = if q["file"].is_string() {
        let frame = query("client.snapshot")?;
        if frame.get("error").is_some() {
            frame
        } else {
            save(&q, frame).unwrap_or_else(|e| err("screenshot_failed", format!("{e:#}")))
        }
    } else {
        json!({})
    };
    if input {
        result["accepted"] = true.into()
    }
    if q["wait"] == true {
        result["changed"] = true.into()
    }
    if q["stable"] == true {
        result["stable"] = true.into()
    }
    if let Some(id) = selected {
        result["session"] = id.into()
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_and_scale_roundtrip() {
        let q = parse(&[
            "screenshot",
            "-o",
            "test.png",
            "--region",
            "40,20,320,240",
            "--width",
            "160",
        ])
        .unwrap();
        let g = Geometry::new(&q, 640, 480).unwrap();
        let t = g.token("view-1");
        assert!(Geometry::from_token(&t, "view-2", 640, 480).is_err());
        let g = Geometry::from_token(&t, "view-1", 640, 480).unwrap();
        assert_eq!(g.position(0, 0), (40, 20));
        assert_eq!(g.position(159, 119), (359, 259));
        assert!(Geometry::new(&q, 300, 200).is_err());
        assert!(parse(&["screenshot", "--width", "0", "-o", "test.png"]).is_err());
        assert!(parse(&["scroll", "-25"]).is_err());
    }
    #[test]
    fn dual_view_never_clicks_the_unselected_monitor() {
        let s = json!({"width":3840,"height":1080,"view":0,"selected":2});
        let g = Geometry::new(&Value::Null, 3840, 1080).unwrap();
        assert!(events(&parse(&["click", "1919", "0"]).unwrap(), &s, g).is_err());
        let input = events(&parse(&["click", "3839", "1079"]).unwrap(), &s, g).unwrap();
        assert_eq!(
            input[0],
            json!({"x":65535,"y":65535,"button":1,"down":true})
        );
        assert_eq!(input[1]["down"], false);
    }
    #[test]
    fn uhd_single_screen_preserves_the_far_corner() {
        let mut s = json!({"width":3840,"height":2160,"view":1,"selected":1});
        let g = Geometry::new(&Value::Null, 3840, 2160).unwrap();
        let input = events(&parse(&["click", "3839", "2159"]).unwrap(), &s, g).unwrap();
        assert_eq!(
            input[0],
            json!({"x":65535,"y":65535,"button":1,"down":true})
        );
        s["view"] = 0.into();
        assert!(size(&s).is_err());
    }
    #[test]
    fn shortcuts_and_typing_are_balanced() {
        assert!(keys("key", "ctrl+ctrl").is_err());
        assert!(keys("type", "中文").is_err());
        let chord = keys("key", "ctrl+s").unwrap();
        assert_eq!(chord[1]["scan"], 31);
        assert_eq!(chord[3], json!({"scan":29,"down":false}));
        let events = keys("type", &"aBC!".repeat(32)).unwrap();
        for batch in batches(&events) {
            assert!(batch.len() <= 32);
            let mut held = vec![];
            for ev in batch {
                if ev["down"] == true {
                    held.push(&ev["scan"])
                } else {
                    assert_eq!(held.pop(), Some(&ev["scan"]))
                }
            }
            assert!(held.is_empty());
        }
    }

    #[test]
    fn text_and_wait_options() {
        assert_eq!(parse(&["type", "你好🌏"]).unwrap()["transfer"], "input");
        assert!(parse(&["type", "abc"]).unwrap()["keys"].is_array());
        assert!(parse(&["type", &"好".repeat(513)]).is_err());
        assert!(parse(&["type", "x\0y"]).is_err());
        assert!(parse(&["wait", "stable", "--timeout", "100"]).is_err());
        assert!(parse(&["key", "ctrl+s", "--after", "5", "--wait-stable"]).is_err());
        assert_eq!(parse(&["clipboard", "pull"]).unwrap()["transfer"], "pull");
        assert!(parse(&["clipboard", "delete"]).is_err());
    }
}
