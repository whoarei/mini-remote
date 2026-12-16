use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::time::Duration;
mod actions;
mod watch;
mod workflow;

#[cfg(windows)]
pub mod pipe;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HELP: &str = "\
mrctl [--json] [-s <会话ID|IPv4>] [--record LOG.jsonl] <command>
  version | devices | status
  client sessions | client status | client disconnect [--all]
  client connect <IPv4> --code-stdin | --password-stdin | --trusted
  client stats | client display list | client display select ID
  client screenshot -o FILE [--width W] [--region X,Y,W,H]
  client click X Y | double-click X Y | right-click X Y | move X Y
  client drag X1 Y1 X2 Y2 | scroll STEPS [X Y] | key ctrl+s | type TEXT
  client type --stdin | client clipboard push | client clipboard pull
  client wait change | wait stable [--stable-ms MS] [--timeout MS] [-o FILE]
  输入选项 [--frame TOKEN] [--after MS | --wait-change | --wait-stable] [-o FILE]
  run FILE.json | run -    依次执行同一会话的 JSON 操作数组
  skill | skill export DIR    查看或导出内置 AI Skill
  host status | host interfaces | host sessions | host requests
  host invite [--ip <IPv4>] | host invite status | host invite cancel
  host review <request> | host reject <request>
  host disconnect <session> | host disconnect --all
  host stats | host pause | host resume | host stop
  host displays | host audio devices | host capabilities
  host access status | host access settings | host password status
  host trust list | host trust suspend ID | host trust revoke ID
  doctor [client|host] | watch | host watch | client watch

先启动 mini-remote。命令行管理默认开启，可在设置中临时关闭。
同时远控多台时，用 -s 或 --session 指定唯一会话。查看编号用 client sessions。
从标准输入读取一行完整配对码或长期密码。--trusted 仅用于 Windows 已绑定设备。
写操作返回 accepted 后请查询状态。配对码和批准操作保留在被控端界面。";

fn ip(s: &str) -> Result<String> {
    Ok(s.parse::<std::net::Ipv4Addr>()
        .context("需要 IPv4 地址")?
        .to_string())
}

fn parse(args: &[&str]) -> Result<Value> {
    let cmd = match args {
        ["version" | "--version" | "-V"] => "version",
        ["devices"] => "devices",
        ["status"] => "status",
        ["skill"] => "skill",
        ["skill", "export", dir] => return Ok(json!({"cmd":"skill.export","dir":dir})),
        ["run", file] => return Ok(json!({"cmd":"run","file":file})),
        ["client", "status"] => "client.status",
        ["client", "sessions"] => "client.sessions",
        ["client", "disconnect", "--all"] => "client.disconnect_all",
        ["client", "stats"] => "client.stats",
        ["client", "display", "list"] => "client.displays",
        ["client", "display", "select", id] => {
            let id = id.parse::<u32>().context("无效屏幕编号")?;
            return Ok(json!({"cmd":"client.select","display":id}));
        }
        ["doctor"] => "doctor",
        ["doctor", role @ ("host" | "client")] => return Ok(json!({"cmd":"doctor","role":role})),
        ["watch"] => "watch",
        [role @ ("client" | "host"), "watch"] => return Ok(json!({"cmd":"watch","role":role})),
        ["host", "stats"] => "host.stats",
        ["host", "displays"] => "host.displays",
        ["host", "audio", "devices"] => "host.audio.devices",
        ["host", "capabilities"] => "host.capabilities",
        ["display", rest @ ..] => {
            let mut args = vec!["client", "display"];
            args.extend_from_slice(rest);
            return parse(&args);
        }
        ["host", "pause"] => "host.pause",
        ["host", "resume"] => "host.resume",
        ["host", "stop"] => "host.stop",
        ["host", "access", "status"] => "host.access.status",
        ["host", "access", "settings"] => "host.access.settings",
        ["host", "password", "status"] => "host.password.status",
        ["host", "trust", "list"] => "host.trust.list",
        ["host", "trust", op @ ("suspend" | "revoke"), id] => {
            ensure!(
                id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()),
                "无效设备编号"
            );
            return Ok(json!({"cmd":format!("host.trust.{op}"),"id":id}));
        }
        ["client", "disconnect"] => "client.disconnect",
        ["client", "connect", addr, method] => {
            let mode = match *method {
                "--trusted" => "trusted",
                "--password-stdin" => "password",
                "--code-stdin" => "code",
                _ => bail!("请选择 --code-stdin、--password-stdin 或 --trusted"),
            };
            return Ok(json!({"cmd":"client.connect","ip":ip(addr)?,"mode":mode}));
        }
        ["host", "status"] => "host.status",
        ["host", "interfaces"] => "host.interfaces",
        ["host", "sessions"] => "host.sessions",
        ["host", "requests"] => "host.requests",
        ["host", "invite"] => "host.invite",
        ["host", "invite", "--ip", addr] => return Ok(json!({"cmd":"host.invite","ip":ip(addr)?})),
        ["host", "invite", "status"] => "host.invite.status",
        ["host", "invite", "cancel"] => "host.invite.cancel",
        ["host", "disconnect", "--all"] => "host.disconnect_all",
        ["host", action @ ("disconnect" | "review" | "reject"), id] => {
            ensure!(
                id.len() <= 64
                    && !id.is_empty()
                    && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                "无效编号"
            );
            return Ok(json!({"cmd":format!("host.{action}"),"id":id}));
        }
        ["client", rest @ ..] => return actions::parse(rest),
        _ => return actions::parse(args),
    };
    Ok(json!({"cmd":cmd}))
}

fn secret(mode: &str, stdin: impl Read) -> Result<String> {
    let mut line = String::new();
    std::io::BufReader::new(stdin.take(1025))
        .read_line(&mut line)
        .context("无法读取 UTF-8 凭据")?;
    let value = line.trim_end_matches(['\r', '\n']);
    if mode == "code" {
        ensure!(
            value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()),
            "需要完整的 8 位配对码"
        );
    } else {
        ensure!(
            (6..=128).contains(&value.chars().count())
                && !value.trim().is_empty()
                && !value.chars().any(char::is_control),
            "长期密码需要 6 至 128 个字符"
        );
    }
    Ok(value.into())
}

#[cfg(unix)]
fn connect() -> Result<std::os::unix::net::UnixStream> {
    use std::os::unix::fs::MetadataExt;
    let dir = std::path::PathBuf::from(
        std::env::var_os("XDG_RUNTIME_DIR").context("缺少 XDG_RUNTIME_DIR")?,
    );
    let stat = dir.symlink_metadata()?;
    ensure!(
        dir.is_absolute()
            && stat.is_dir()
            && stat.uid() == unsafe { libc::geteuid() }
            && stat.mode() & 0o077 == 0,
        "不安全的运行目录"
    );
    let stream = std::os::unix::net::UnixStream::connect(dir.join("mini-remote.sock"))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(stream)
}

#[cfg(windows)]
use pipe::connect;

fn exchange(request: Value) -> Result<Value> {
    let mut stream = connect().context("请先在当前桌面启动 mini-remote 0.12.0 或更高版本")?;
    let mut data = serde_json::to_vec(&request)?;
    data.push(b'\n');
    stream.write_all(&data)?;
    #[cfg(windows)]
    pipe::wait_readable(&stream, Duration::from_secs(10))?;
    let mut line = String::new();
    std::io::BufReader::new(stream.take(20 * 1024 * 1024)).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "本机接口未返回完整结果");
    Ok(serde_json::from_str(&line)?)
}

fn scoped(args: &[&str]) -> Result<Value> {
    let mut target = None;
    let mut record = None;
    let mut rest = Vec::new();
    let mut it = args.iter().copied();
    while let Some(arg) = it.next() {
        if arg == "--record" && rest.last() != Some(&"type") {
            ensure!(record.is_none(), "请只指定一次记录文件");
            record = Some(it.next().context("缺少记录文件路径")?);
        } else if matches!(arg, "-s" | "--session") && rest.last() != Some(&"type") {
            ensure!(target.is_none(), "请只指定一次会话");
            let value = it.next().context("缺少会话编号或 IPv4")?;
            ensure!(
                value.parse::<std::net::Ipv4Addr>().is_ok()
                    || value.strip_prefix('c').is_some_and(|n| !n.is_empty()
                        && n.len() <= 16
                        && n.bytes().all(|b| b.is_ascii_digit())),
                "请指定 client sessions 返回的会话编号或 IPv4"
            );
            target = Some(value);
        } else {
            rest.push(arg)
        }
    }
    let mut request = parse(&rest)?;
    if let Some(target) = target {
        match request["cmd"].as_str() {
            Some("action" | "run") => request["target"] = target.into(),
            Some("watch") if request["role"] != "host" => {
                request["target"] = target.into();
                request["role"] = "client".into();
            }
            Some(
                "client.status" | "client.disconnect" | "client.stats" | "client.select"
                | "client.displays",
            ) => {
                request = route(request, Some(target));
            }
            _ => bail!("只有单个远控会话的操作可使用 -s，不能与连接、列表或 --all 混用"),
        }
    }
    if let Some(filename) = record {
        ensure!(
            matches!(request["cmd"].as_str(), Some("action" | "run")),
            "仅桌面操作和批处理支持 --record"
        );
        request["record"] = filename.into();
    }
    Ok(request)
}

/// Older GUIs must reject a targeted command, never ignore its selector.
fn route(mut request: Value, target: Option<&str>) -> Value {
    if let Some(target) = target {
        request["operation"] = request["cmd"].take();
        request["cmd"] = "client.route".into();
        request["target"] = target.into();
    }
    request
}

pub fn run() -> i32 {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let json_mode = args.iter().any(|a| a == "--json");
    let args: Vec<_> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    if args.is_empty() || args.iter().any(|a| matches!(*a, "--help" | "-h")) {
        println!("{HELP}");
        return 0;
    }
    let parsed = scoped(&args).and_then(|mut request| {
        if request["stdin"] == true {
            ensure!(!std::io::stdin().is_terminal(), "请用管道传入 UTF-8 文本");
            let mut value = String::new();
            std::io::stdin().take(1540).read_to_string(&mut value)?;
            let value = value
                .strip_suffix("\r\n")
                .or_else(|| value.strip_suffix('\n'))
                .unwrap_or(&value);
            actions::set_text(&mut request, value)?;
        }
        if matches!(request["mode"].as_str(), Some("code" | "password")) {
            ensure!(
                !std::io::stdin().is_terminal(),
                "请通过管道提供凭据，避免终端回显"
            );
            request["code"] =
                secret(request["mode"].as_str().unwrap(), std::io::stdin().lock())?.into();
        }
        Ok(request)
    });
    let show_sessions = parsed.as_ref().is_ok_and(|q| q["cmd"] == "client.sessions");
    let response = match parsed {
        Err(e) => json!({"error":"invalid_args","message":e.to_string()}),
        Ok(req) if req["cmd"] == "version" => json!({"version":VERSION}),
        Ok(req) if req["cmd"]=="skill"=>{
            if !json_mode{print!("{SKILL}");return 0}
            json!({"name":"mini-remote","markdown":SKILL})
        },
        Ok(req) if req["cmd"]=="skill.export"=>export_skill(req["dir"].as_str().unwrap())
            .unwrap_or_else(|e|json!({"error":"export_failed","message":format!("无法新建技能目录，请使用未占用的位置。{e}")})),
        Ok(req) => match req["cmd"].as_str() {
            Some("action" | "run") => workflow::execute(req),
            Some("watch") => watch::run(req),
            _ => exchange(req),
        }
        .unwrap_or_else(|e| json!({"error":"ipc","message":format!("{e:#}")})),
    };
    let error = response["error"].as_str();
    if json_mode || response.get("event").is_some() {
        println!("{response}");
    } else if let Some(code) = error {
        eprintln!(
            "{code}: {}",
            response["message"].as_str().unwrap_or_default()
        );
        if let Some(rows) = response["sessions"].as_array() {
            for row in rows {
                eprintln!(
                    "  -s {}  {}",
                    row["id"].as_str().unwrap_or("?"),
                    row["ip"].as_str().unwrap_or("连接中")
                );
            }
        }
    } else if show_sessions && response.is_array() {
        let rows = response.as_array().unwrap();
        if rows.is_empty() {
            println!("暂无远控会话")
        } else {
            println!("{:<10} {:<16} STATE", "ID", "IP");
            for row in rows {
                println!(
                    "{:<10} {:<16} {}",
                    row["id"].as_str().unwrap_or("?"),
                    row["ip"].as_str().unwrap_or("-"),
                    row["state"].as_str().unwrap_or("-")
                );
            }
        }
    } else {
        println!("{response:#}");
    }
    match error {
        None => 0,
        Some("invalid_args") => 2,
        Some("ipc") => 3,
        Some(_) => 1,
    }
}

const SKILL: &str = include_str!("../../skills/mini-remote/SKILL.md");
fn export_skill(dir: &str) -> Result<Value> {
    let root = std::path::Path::new(dir).join("mini-remote");
    std::fs::create_dir_all(dir)?;
    std::fs::create_dir(&root)?;
    std::fs::create_dir(root.join("agents"))?;
    std::fs::write(root.join("SKILL.md"), SKILL)?;
    std::fs::write(
        root.join("agents/openai.yaml"),
        include_str!("../../skills/mini-remote/agents/openai.yaml"),
    )?;
    Ok(json!({"directory":root}))
}

// The ARM64 release builder links Rust static libraries with the SDK's C++ linker.
#[cfg(unix)]
#[no_mangle]
pub extern "C" fn mrctl_main() -> i32 {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands() {
        assert_eq!(
            parse(&["host", "invite", "--ip", "192.168.0.12"]).unwrap()["ip"],
            "192.168.0.12"
        );
        assert_eq!(
            parse(&["host", "disconnect", "--all"]).unwrap()["cmd"],
            "host.disconnect_all"
        );
        assert_eq!(
            parse(&["client", "connect", "192.168.0.2", "--code-stdin"]).unwrap()["mode"],
            "code"
        );
        assert!(parse(&["client", "connect", "192.168.0.2", "12345678"]).is_err());
        assert!(parse(&["host", "approve", "r1"]).is_err());
        assert!(parse(&["host", "disconnect", "1\nSTOP"]).is_err());
        assert!(parse(&["host", "invite", "--ip", "localhost"]).is_err());
    }
    #[test]
    fn session_selection() {
        let q = scoped(&["-s", "c2", "client", "disconnect"]).unwrap();
        assert_eq!(
            q,
            json!({"cmd":"client.route","operation":"client.disconnect","target":"c2"})
        );
        assert_eq!(
            scoped(&["screenshot", "-o", "frame.png", "--session", "192.168.1.2"]).unwrap()
                ["target"],
            "192.168.1.2"
        );
        assert!(scoped(&["-s", "c2", "client", "disconnect", "--all"]).is_err());
        assert!(scoped(&["-s", "c1", "host", "status"]).is_err());
        assert!(scoped(&["-s", "c1", "-s", "c2", "client", "stats"]).is_err());
        assert!(scoped(&["client", "status", "-s"]).is_err());
        assert_eq!(
            scoped(&["client", "sessions"]).unwrap()["cmd"],
            "client.sessions"
        );
    }
    #[test]
    fn credentials() {
        assert_eq!(
            secret("password", "  密码测试  \r\n".as_bytes()).unwrap(),
            "  密码测试  "
        );
        assert_eq!(secret("code", &b"01234567\n"[..]).unwrap(), "01234567");
        assert!(secret("code", &b"123456"[..]).is_err());
        assert!(secret("password", &b"      "[..]).is_err());
    }
}
