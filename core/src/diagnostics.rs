//! Read-only snapshot shared by both launchers and mrctl doctor. Never
//! serialize a log line, free-form error, device name, IP, or session ID.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const TAIL: u64 = 65536;
const RECENT: usize = 6;

#[derive(Deserialize, Serialize, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum Receiver {
    Starting,
    Ready,
    Retrying,
    Stopped,
}

#[derive(Deserialize, Serialize, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum Host {
    Idle,
    Starting,
    Standby,
    Pending,
    Hosting,
    Stopping,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    receiver: Receiver,
    host: Host,
    clients: u16,
    peers: u16,
    paused: bool,
    policy_readable: bool,
    retry_seconds: u16,
}

fn describe(event: &str, kind: Option<&str>, role: &str) -> Option<&'static str> {
    Some(match (event, kind) {
        ("host_unresponsive", _) => "被控进程未响应，已停止",
        ("receiver_failed", _) => "无法接收设备会话，请检查端口 47322",
        ("receiver_ready", _) => "设备会话已开始监听",
        ("discovery_failed", _) => "查找设备失败，请检查局域网连接",
        ("discovery_unavailable", _) => "局域网广播不可用，可尝试指定 IP",
        ("listen_failed", Some("port_busy")) => "被控端口已占用，请检查端口 47321",
        ("listen_failed", _) => "无法启动被控监听，请检查本机地址和端口",
        ("host_ready", _) => "被控监听已就绪",
        ("auth_failed", _) => "远程访问验证未通过，请核对凭据",
        ("approval_timeout", _) => "本机确认超时，请重新申请",
        ("grant_failed", _) => "未能保存信任，请检查配置目录权限",
        ("client_upgrade_required", _) => {
            "控制端版本过低，请将控制端升级到 0.38.0 或更高版本后重连"
        }
        ("input_rejected", _) => "系统拒绝了键鼠输入，请在被控端检查当前窗口权限",
        ("session_failed" | "failure", Some("timeout")) => "连接超时，请检查两端网络",
        ("session_failed" | "failure", Some("permission_denied")) => "权限不足，请检查本机访问设置",
        ("session_failed" | "failure", Some("connection_lost")) => "连接中断，请检查对方是否在线",
        ("session_failed", _) => "远程会话异常结束",
        ("failure", _) if role == "client" || role == "viewer" => {
            "远控未完成，请检查对端和解码支持"
        }
        ("failure", _) => "后台任务异常结束",
        ("cli_unavailable" | "cli_events_unavailable", _) => "本机命令行接口不可用",
        ("decoder_fallback" | "avc_fallback", _) => "已切换到兼容的视频编码",
        ("upgrade_failed", _) if role == "upgrade" => "升级失败，请查看升级日志",
        ("upgrade_restored", _) if role == "upgrade" => "升级未完成，已恢复旧版",
        ("upgrade_recovery_failed", _) if role == "upgrade" => "升级恢复未完成，请检查程序和服务",
        ("session_connected", _) => "远程会话已连接",
        _ => return None,
    })
}

fn read_tail(
    path: &Path,
    role: &str,
    records: &mut Vec<(u64, String, &'static str)>,
) -> std::io::Result<()> {
    if !path.symlink_metadata()?.is_file() {
        return Err(std::io::Error::other("invalid log"));
    }
    let mut f = File::open(path)?;
    let start = f.metadata()?.len().saturating_sub(TAIL);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(TAIL).read_to_end(&mut buf)?;
    for line in buf.split(|b| *b == b'\n').skip(usize::from(start > 0)) {
        if line.len() > 4096 {
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let (Some(ts), Some(event)) = (row["ts_ms"].as_u64(), row["event"].as_str()) else {
            continue;
        };
        if let Some(label) = describe(event, row["fields"]["kind"].as_str(), role) {
            records.push((ts, event.to_owned(), label));
        }
    }
    Ok(())
}

fn recent(dir: Option<&Path>, now: u64) -> (Vec<Value>, &'static str) {
    let mut records = Vec::new();
    let (mut found, mut failed) = (false, false);
    if let Some(dir) = dir {
        for role in [
            "host",
            "client",
            "viewer",
            "discovery",
            "conversation",
            "upgrade",
        ] {
            for ext in ["jsonl", "prev"] {
                match read_tail(&dir.join(format!("{role}.{ext}")), role, &mut records) {
                    Ok(()) => found = true,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => failed = true,
                }
            }
        }
    } else {
        failed = true
    }
    records.retain(|(ts, _, _)| *ts <= now && now - ts <= 86_400_000);
    records.sort_by_key(|(ts, _, _)| std::cmp::Reverse(*ts));
    records.dedup_by(|a, b| a.1 == b.1 && a.2 == b.2);
    let events = records
        .into_iter()
        .take(RECENT)
        .map(|(ts, code, message)| {
            let minutes = (now - ts) / 60_000;
            let age = match minutes {
                0 => "刚刚".into(),
                1..=59 => format!("{minutes} 分钟前"),
                _ => format!("{} 小时前", minutes / 60),
            };
            json!({"ts_ms":ts,"code":code,"message":message,"age":age})
        })
        .collect();
    (
        events,
        if failed {
            "unavailable"
        } else if found {
            "readable"
        } else {
            "empty"
        },
    )
}

pub fn report(state: Health) -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let (events, logs) = recent(crate::telemetry::directory().as_deref(), now);
    let addresses = crate::desktop::local().addresses.len();
    let mut checks = Vec::new();
    let mut add = |label: &str, value: String, warning: bool| {
        checks.push(json!({"label":label,"value":value,"warning":warning}))
    };
    add(
        "本机 IPv4",
        if addresses > 0 {
            format!("{addresses} 个可用地址")
        } else {
            "未检测到可用的 IPv4 地址".into()
        },
        addresses == 0,
    );
    let receiver = match state.receiver {
        Receiver::Starting => "正在启动",
        Receiver::Ready => "可接收会话",
        Receiver::Retrying => "接收失败，正在重试",
        Receiver::Stopped => "已停止",
    };
    add(
        "设备会话",
        receiver.into(),
        matches!(state.receiver, Receiver::Retrying),
    );
    let status = match state.host {
        Host::Idle => "空闲",
        Host::Starting => "正在启动",
        Host::Standby => "等待连接",
        Host::Pending => "等待本机确认",
        Host::Hosting => "已接入",
        Host::Stopping => "正在停止",
    };
    add(
        "本机访问",
        if !state.policy_readable {
            "无法读取权限配置".into()
        } else if state.paused {
            "已暂停".into()
        } else if state.retry_seconds > 0 {
            format!("{} 秒后重试监听", state.retry_seconds)
        } else {
            status.into()
        },
        !state.policy_readable || state.retry_seconds > 0,
    );
    add(
        "屏幕会话",
        format!("远控 {} 台 · 接入 {} 台", state.clients, state.peers),
        false,
    );
    add(
        "本地日志",
        match logs {
            "readable" => "可读取",
            "empty" => "暂无记录",
            _ => "部分日志不可用",
        }
        .into(),
        logs == "unavailable",
    );
    let platform = if cfg!(windows) { "Windows" } else { "Linux" };
    let version = env!("CARGO_PKG_VERSION");
    let mut lines = vec![format!("mini-remote {version} · {platform}")];
    for row in &checks {
        lines.push(format!(
            "{}  {}",
            row["label"].as_str().unwrap(),
            row["value"].as_str().unwrap()
        ));
    }
    for event in &events {
        lines.push(format!(
            "{}  {}  {}",
            event["age"].as_str().unwrap(),
            event["code"].as_str().unwrap(),
            event["message"].as_str().unwrap()
        ));
    }
    json!({"schema":1,"state":state,"address_count":addresses,"logs":logs,"checks":checks,
        "events":events,"summary":lines.join("\n")})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_rejection_is_distinct_from_a_failed_session() {
        let message = describe("input_rejected", Some("button"), "host").unwrap();
        assert!(message.contains("键鼠输入"));
        assert_eq!(
            describe("input_rejected", Some("private"), "host"),
            Some(message)
        );
        assert_ne!(
            describe("session_failed", Some("application"), "host"),
            Some(message)
        );
    }

    #[test]
    fn report_never_copies_raw_fields_and_skips_bad_records() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("host.jsonl");
        let mut data = "x".repeat(TAIL as usize + 1);
        data.push_str("\nnot-json\n");
        for i in 1..=10 {
            let name = if i % 2 == 0 {
                "failure"
            } else {
                "session_connected"
            };
            let row = json!({"ts_ms":i,"event":name,"session":"private","fields":{"error":"secret 12345678","ip":"192.168.1.5","kind":"user-text"}});
            data.push_str(&format!("{row}\n"));
        }
        data.push_str("{\"event\":\"private\",\"ts_ms\":11}\n{\"token\":");
        std::fs::write(path, data)?;
        let (records, state) = recent(Some(root.path()), 11);
        assert_eq!(state, "readable");
        assert_eq!(records.len(), RECENT);
        assert_eq!(records[0]["ts_ms"], 10);
        let out = json!(records).to_string();
        for token in ["private", "secret", "12345678", "192.168", "user-text"] {
            assert!(!out.contains(token));
        }
        assert!(recent(Some(root.path()), 90_000_000).0.is_empty());
        Ok(())
    }
}
