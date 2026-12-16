use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::time::Duration;

#[cfg(windows)]
pub mod pipe;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const HELP: &str = "\
mrctl [--json] <command>
  version | devices | status
  client status | client disconnect
  client connect <IPv4> --code-stdin | --password-stdin | --trusted
  host status | host interfaces | host sessions | host requests
  host invite [--ip <IPv4>] | host invite status | host invite cancel
  host review <request> | host reject <request>
  host disconnect <session> | host disconnect --all

先启动 mini-remote。命令行管理默认开启，可在设置中临时关闭。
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
        ["client", "status"] => "client.status",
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
        _ => bail!("命令或参数无效，请参阅 mrctl --help"),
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
    std::io::BufReader::new(stream.take(256 * 1024)).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "本机接口未返回完整结果");
    Ok(serde_json::from_str(&line)?)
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
    let parsed = parse(&args).and_then(|mut request| {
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
    let response = match parsed {
        Err(e) => json!({"error":"invalid_args","message":e.to_string()}),
        Ok(req) if req["cmd"] == "version" => json!({"version":VERSION}),
        Ok(req) => {
            exchange(req).unwrap_or_else(|e| json!({"error":"ipc","message":format!("{e:#}")}))
        }
    };
    let error = response["error"].as_str();
    if json_mode {
        println!("{response}");
    } else if let Some(code) = error {
        eprintln!(
            "{code}: {}",
            response["message"].as_str().unwrap_or_default()
        );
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
