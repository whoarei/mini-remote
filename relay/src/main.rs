use anyhow::{bail, ensure, Context, Result};
use mini_relay::{server::Relay, Host};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{SocketAddrV4, TcpListener},
    path::Path,
};

const USAGE: &str = "mini-relay init <对外 IPv4:端口> <新注册码文件>
mini-relay serve <监听 IPv4:端口> <注册码文件> [更多注册码文件…]
每台被控机使用一个独立文件。请通过可信渠道把文件里的注册码交给被控端。";

fn init(addr: SocketAddrV4, file: &Path) -> Result<()> {
    ensure!(
        !addr.ip().is_loopback(),
        "请填写两端都能访问的对外 IPv4 地址"
    );
    let host = Host::generate(addr)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options
        .open(file)
        .context("无法创建注册码文件，不会覆盖已有文件")?;
    writeln!(out, "{}", host.code())?;
    out.sync_all()?;
    println!("注册码已写入新文件，请妥善保管。每台被控机只使用一个注册码。");
    Ok(())
}
fn load(file: &Path) -> Result<Host> {
    let input = fs::File::open(file).context("无法读取注册码文件")?;
    let info = input.metadata()?;
    ensure!(info.is_file() && info.len() <= 128, "注册码文件无效");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            info.permissions().mode() & 0o077 == 0,
            "请将注册码文件的权限设为 0600"
        );
    }
    let mut text = String::new();
    input.take(129).read_to_string(&mut text)?;
    ensure!(text.len() <= 128, "注册码文件过长");
    text.trim().parse()
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, addr, file] if cmd == "init" => init(addr.parse()?, Path::new(file)),
        [cmd, bind, files @ ..] if cmd == "serve" && !files.is_empty() => {
            let hosts = files
                .iter()
                .map(|p| load(Path::new(p)))
                .collect::<Result<Vec<_>>>()?;
            let relay = Relay::new(hosts)?;
            let listener = TcpListener::bind(bind.parse::<SocketAddrV4>()?)?;
            println!(
                "mini-relay {} · TCP {} · {} 台设备",
                env!("CARGO_PKG_VERSION"),
                listener.local_addr()?,
                files.len()
            );
            relay.run(listener)
        }
        [cmd] if cmd == "--help" || cmd == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_files_are_private_and_never_overwritten() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("device");
        assert!(init("127.0.0.1:47324".parse()?, &path).is_err());
        let addr = "192.0.2.1:47324".parse()?;
        init(addr, &path)?;
        let code = load(&path)?.code();
        assert!(init(addr, &path).is_err());
        assert!(load(&path)?.code() == code);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
            assert!(load(&path).is_err());
        }
        Ok(())
    }
}
