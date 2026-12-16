use super::*;
use std::collections::BTreeSet;

fn ids(list: &Value) -> BTreeSet<&str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["id"].as_str())
        .collect()
}

fn changes(old: &Value, new: &Value) -> Vec<Value> {
    let mut events = Vec::new();
    for key in ["state", "management", "paused", "last_error"] {
        if old[key] != new[key] {
            events.push(json!({"event":key,"value":new[key]}));
        }
    }
    if old["invitation"]["active"] != new["invitation"]["active"] {
        events.push(json!({"event":if new["invitation"]["active"]==true {"invitation_created"} else {"invitation_ended"}}));
    }
    for (key, ended) in [("requests", "request_ended"), ("peers", "disconnected")] {
        for id in ids(&old[key]).difference(&ids(&new[key])) {
            events.push(json!({"event":ended,"id":id}));
        }
        for item in new[key].as_array().into_iter().flatten() {
            let prior = old[key]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["id"] == item["id"]);
            if prior.is_none_or(|p| p["state"] != item["state"] || p["ip"] != item["ip"]) {
                let name = item["state"].as_str().unwrap_or("approval_required");
                events.push(json!({"event":name,"id":item["id"],"ip":item["ip"]}));
            }
        }
    }
    events
}

pub fn run(req: Value) -> Result<Value> {
    let role = req["role"].as_str();
    let mut target = req["target"].as_str().map(str::to_owned);
    let mut prev = Value::Null;
    #[cfg(windows)]
    let stream = pipe::subscribe().context("无法订阅，请启动 0.14.0 主程序并检查订阅数量")?;
    #[cfg(unix)]
    let stream = {
        let mut s = connect()?;
        s.write_all(b"{\"cmd\":\"subscribe\"}\n")?;
        s
    };
    let mut reader = std::io::BufReader::new(stream);
    loop {
        let mut line = String::new();
        ensure!(
            reader.by_ref().take(256 * 1024).read_line(&mut line)? > 0 && line.ends_with('\n'),
            "事件流已断开，请重新订阅"
        );
        if line.trim().is_empty() {
            continue;
        }
        let mut now: Value = serde_json::from_str(&line)?;
        if now.get("error").is_some() {
            return Ok(now);
        }
        if let Some(sid) = target.as_deref() {
            let mut matches = now["clients"]
                .as_array()
                .context("无效事件")?
                .iter()
                .filter(|row| row["id"] == sid || row["ip"] == sid);
            let Some(row) = matches.next() else {
                if prev.is_null() {
                    return Ok(json!({"error":"not_found","message":"会话不存在或已结束"}));
                }
                return Ok(json!({"event":"client.disconnected","id":sid}));
            };
            if matches.next().is_some() {
                return Ok(json!({"error":"ambiguous_session","message":"请指定唯一会话编号"}));
            }
            target = Some(row["id"].as_str().context("缺少会话编号")?.to_owned());
            now = json!({"client":row});
        }
        if target.is_none() && now["clients"].is_array() {
            now["client"]["peers"] = now["clients"].clone();
        }
        if prev.is_null() {
            let data = role.map(|r| &now[r]).unwrap_or(&now);
            writeln!(
                std::io::stdout(),
                "{}",
                json!({"event":"snapshot","data":data})
            )?;
        } else {
            for r in ["host", "client"] {
                if role.is_some_and(|v| v != r) {
                    continue;
                }
                for mut event in changes(&prev[r], &now[r]) {
                    if let Some(id) = &target {
                        event["id"] = id.as_str().into();
                    }
                    event["event"] = format!("{r}.{}", event["event"].as_str().unwrap()).into();
                    writeln!(std::io::stdout(), "{event}")?;
                }
            }
            if prev["management"] != now["management"] {
                writeln!(
                    std::io::stdout(),
                    "{}",
                    json!({"event":"management","value":now["management"]})
                )?;
            }
        }
        prev = now;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_timers() {
        let a = json!({"peers":[{"id":"s1","state":"connected","duration_s":3}],"invitation":{"active":true,"expires_in":6}});
        let b = json!({"peers":[{"id":"s1","state":"connected","duration_s":4}],"invitation":{"active":true,"expires_in":5}});
        assert!(changes(&a, &b).is_empty());
        let events = changes(&a, &json!({"peers":[],"invitation":{"active":false}}));
        assert_eq!(events[1]["event"], "disconnected");
    }
}
