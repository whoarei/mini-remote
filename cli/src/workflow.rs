//! Batch files use argv arrays, never shell syntax. Only desktop operations
//! are eligible. Parse every step before allowing the first side effect.
use super::*;
use std::{
    fs::{File, OpenOptions},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn parse_steps(source: impl Read) -> Result<Vec<Value>> {
    let mut bytes = vec![];
    source.take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "批处理文件超过 64 KiB");
    let steps: Vec<Vec<String>> =
        serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes))
            .context("需要由命令参数数组组成的 JSON 数组")?;
    ensure!((1..=64).contains(&steps.len()), "需要 1 至 64 步操作");
    let mut prior = false;
    let mut paths = std::collections::BTreeSet::new();
    let mut out = vec![];
    for (i, step) in steps.iter().enumerate() {
        let args: Vec<_> = step.iter().map(String::as_str).collect();
        let q = actions::parse(&args).with_context(|| format!("第 {} 步参数无效", i + 1))?;
        ensure!(q["stdin"] != true, "批处理不支持单步读取标准输入");
        ensure!(q["frame"] != "@last" || prior, "@last 前需要截图");
        if let Some(path) = q["file"].as_str() {
            ensure!(
                paths.insert(path.to_owned()) && !std::path::Path::new(path).exists(),
                "第 {} 步输出路径已存在或重复",
                i + 1
            );
            prior = true;
        }
        out.push(q);
    }
    Ok(out)
}

fn open_record(path: &str) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

fn entry(q: &Value, reply: &Value, step: usize, elapsed: u128) -> Value {
    json!({"ts_ms":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
        "step":step,"op":q["op"],"session":reply.get("session").or_else(||q.get("target")),
        "transfer":q["transfer"],"elapsed_ms":elapsed,"ok":reply.get("error").is_none(),
        "error":reply["error"],"accepted":reply["accepted"],"partial":reply["partial"]})
}

pub fn execute(request: Value) -> Result<Value> {
    let batch = request["cmd"] == "run";
    let mut steps = if batch {
        let path = request["file"].as_str().unwrap();
        let input = if path == "-" {
            if std::io::stdin().is_terminal() {
                return Ok(json!({"error":"invalid_args","message":"请通过管道提供 JSON"}));
            }
            parse_steps(std::io::stdin().lock())
        } else {
            File::open(path)
                .context("无法打开批处理文件")
                .and_then(parse_steps)
        };
        match input {
            Ok(s) => s,
            Err(e) => return Ok(json!({"error":"invalid_args","message":format!("{e:#}")})),
        }
    } else {
        vec![request.clone()]
    };
    let mut log = match request["record"].as_str().map(open_record).transpose() {
        Ok(f) => f,
        Err(_) => return Ok(json!({"error":"record_failed","message":"无法打开记录文件"})),
    };
    let mut sid = request["target"].clone();
    if batch {
        let stats = exchange(route(json!({"cmd":"client.stats"}), sid.as_str()))?;
        if stats.get("error").is_some() {
            return Ok(stats);
        }
        ensure!(
            stats["session"].is_string() && stats["generation"].is_string(),
            "远控会话未就绪"
        );
        sid = stats["session"].clone();
        for q in &mut steps {
            q["target"] = sid.clone();
            q["pinned"] = stats["generation"].clone();
        }
    }
    let mut last = Value::Null;
    let mut results = vec![];
    for (index, mut q) in steps.into_iter().enumerate() {
        if q["frame"] == "@last" {
            q["frame"] = last.clone()
        }
        let start = Instant::now();
        let reply = actions::execute(q.clone())
            .unwrap_or_else(|e| json!({"error":"ipc","message":format!("{e:#}")}));
        if let Some(file) = &mut log {
            if writeln!(
                file,
                "{}",
                entry(&q, &reply, index + 1, start.elapsed().as_millis())
            )
            .is_err()
            {
                return Ok(
                    json!({"error":"record_failed","step":index+1,"result":reply,"message":"记录失败，请先核对远端状态"}),
                );
            }
        }
        if !batch {
            return Ok(reply);
        }
        if let Some(code) = reply.get("error") {
            return Ok(
                json!({"error":code,"message":reply["message"],"failed_step":index+1,
                "session":sid,"completed":index,"result":reply,"results":results}),
            );
        }
        if reply["frame"].is_string() {
            last = reply["frame"].clone()
        }
        results.push(reply);
    }
    Ok(json!({"session":sid,"completed":results.len(),"results":results}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_stays_in_one_session() {
        for invalid in [
            r#"[]"#,
            r#"[["click","1","2"],["host","status"]]"#,
            r#"[["run","b.json"]]"#,
            r#"[["type","--stdin"]]"#,
            r#"[["key","a","--frame","@last"]]"#,
            r#"[["key","a","-s","c3"]]"#,
        ] {
            assert!(parse_steps(invalid.as_bytes()).is_err())
        }
    }
    #[test]
    fn record_omits_content_and_paths() {
        let row = entry(
            &json!({"op":"type","value":"secret","file":"private.png"}),
            &json!({"message":"sensitive","accepted":true}),
            2,
            40,
        );
        for forbidden in ["secret", "private.png", "sensitive"] {
            assert!(!row.to_string().contains(forbidden))
        }
    }
}
