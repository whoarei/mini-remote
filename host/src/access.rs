use super::active;
use anyhow::{bail, ensure, Context, Result};
use mini_core::{access::*, pairing::*, telemetry::log};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, Default)]
struct Policy {
    keys: Option<Keys>,
    password: Option<PasswordFile>,
    #[serde(default)]
    allowed: Vec<String>,
    #[serde(default)]
    confirm: bool,
    retry: Option<String>,
}

#[cfg(unix)]
fn input() -> Result<String> {
    let mut line = String::new();
    ensure!(io::stdin().read_line(&mut line)? > 0);
    Ok(line)
}

// These helpers are invoked by GTK over anonymous pipes, never with
// registration material on the command line or in diagnostic messages.
#[cfg(unix)]
pub fn configure(action: &str) -> Result<()> {
    match action {
        "--nearby" => println!("{}", serde_json::to_string(&mini_core::desktop::nearby()?)?),
        "--keys" => println!("{}", serde_json::to_string(&Keys::new()?)?),
        "--password" => {
            let pass: String =
                serde_json::from_str(&input()?).map_err(|_| anyhow::anyhow!("invalid request"))?;
            println!(
                "{}",
                serde_json::to_string(&PasswordFile::register(&pass)?)?
            );
        }
        _ => bail!("unknown setting"),
    }
    Ok(())
}

#[cfg(windows)]
use super::windows::approve;
#[cfg(unix)]
fn approve(request: &str) -> Result<()> {
    println!("APPROVE {request}");
    ensure!(input()?.trim() == "YES" && active(), "未授权");
    Ok(())
}

#[derive(Default)]
struct Limits {
    sources: HashMap<Ipv4Addr, (Instant, u32)>,
    global: Option<(Instant, u32)>,
}
impl Limits {
    fn check(&mut self, ip: Ipv4Addr) -> Result<()> {
        let now = Instant::now();
        self.sources
            .retain(|_, v| now.duration_since(v.0) < Duration::from_secs(300));
        let (start, count) = self.global.get_or_insert((now, 0));
        if start.elapsed() >= Duration::from_secs(60) {
            *start = now;
            *count = 0;
        }
        ensure!(*count < 20);
        let (last, n) = self.sources.entry(ip).or_insert((now, 0));
        ensure!(*n == 0 || last.elapsed() >= Duration::from_secs(1 << (*n - 1).min(5)));
        *last = now;
        *n += 1;
        *count += 1;
        Ok(())
    }
}
fn method(s: &TcpStream) -> Result<u8> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut first = [0];
    ensure!(s.peek(&mut first)? == 1);
    if first[0] != b'A' {
        (&*s).read_exact(&mut first)?;
    }
    Ok(first[0])
}

impl Policy {
    fn authenticate(
        &self,
        s: TcpStream,
        ip: Ipv4Addr,
        limits: &mut Limits,
        elapsed: Duration,
    ) -> Result<Signal> {
        let (link, kind) = match method(&s)? {
            PASSWORD => {
                let file = self.password.as_ref().context("password disabled")?;
                limits.check(ip)?;
                (file.accept(s)?, "password".to_owned())
            }
            tag @ (TRUSTED | RETRY) => {
                let allowed = if tag == RETRY {
                    ensure!(elapsed <= Duration::from_secs(30));
                    let key = self.retry.as_ref().context("retry disabled")?;
                    ensure!(self.allowed.contains(key));
                    std::slice::from_ref(key)
                } else {
                    self.allowed.as_slice()
                };
                let (link, key) = self.keys.as_ref().context("trust disabled")?.accept(
                    s,
                    allowed,
                    tag == RETRY,
                )?;
                (link, key)
            }
            _ => bail!("unsupported method"),
        };
        if self.confirm {
            approve(&format!("once {ip} {kind}"))?;
        }
        println!("METHOD {kind}");
        Ok(link)
    }
}

pub fn listen(ip: Ipv4Addr, displays: usize) -> Result<Option<(Signal, Ipv4Addr)>> {
    #[cfg(unix)]
    let mode = std::env::args().nth(2);
    #[cfg(unix)]
    let standby = mode.as_deref() == Some("--access");
    #[cfg(unix)]
    let policy = if mode.is_some() {
        serde_json::from_str::<Policy>(&input()?)
            .map_err(|_| anyhow::anyhow!("invalid access policy"))?
    } else {
        Policy::default()
    };
    #[cfg(windows)]
    let (standby, policy) = (
        false,
        Policy {
            confirm: true,
            ..Policy::default()
        },
    );
    let listener = TcpListener::bind((ip, 47321))?;
    listener.set_nonblocking(true)?;
    let code = new_code();
    let md = if standby {
        let keys = policy.keys.as_ref().context("no host identity")?;
        ensure!(policy.password.is_some() || !policy.allowed.is_empty());
        advertise_access(
            ip,
            47321,
            &keys.public,
            policy.password.is_some(),
            !policy.allowed.is_empty(),
        )
    } else {
        advertise(ip, 47321, &code)
    }
    .map_err(|_| log("discovery_unavailable", json!({})))
    .ok();
    if standby {
        println!("READY");
    } else {
        println!("PAIR {code} {displays}");
    }
    let start = Instant::now();
    let mut attempts = 0;
    let mut limits = Limits::default();
    let valid_time = || start.elapsed() < Duration::from_secs(120);
    while active() && (standby || (valid_time() && attempts < 5)) {
        let (s, addr) = match listener.accept() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let IpAddr::V4(remote) = addr.ip() else {
            continue;
        };
        if !local_peer(remote) {
            continue;
        }
        #[cfg(windows)]
        if mini_core::desktop::local().addresses.contains(&remote) {
            continue;
        }
        // Winsock inherits the listener's nonblocking mode. The authenticated
        // handshake uses blocking reads with per-step timeouts on both OSes.
        s.set_nonblocking(false)?;
        let result = if standby {
            policy.authenticate(s, remote, &mut limits, start.elapsed())
        } else {
            attempts += 1;
            let tag = method(&s).unwrap_or_default();
            let link = match tag {
                b'A' => Signal::pair(s, &code, true),
                ENROLL if policy.keys.is_some() => accept_enrollment(s, &code),
                _ => Err(anyhow::anyhow!("unsupported method")),
            };
            if link.is_ok() {
                ensure!(active() && valid_time(), "expired");
                if let Some(md) = md.as_ref() {
                    let _ = md.shutdown();
                }
            }
            // Once the code is proven, consume it even on rejection or I/O failure.
            match link {
                Ok(link) if tag == ENROLL => {
                    let keys = policy.keys.as_ref().context("trust disabled")?;
                    let link = keys.trust(link, |key, name| {
                        approve(&format!("bind {remote} {key} {name}"))
                    })?;
                    return Ok(Some((link, remote)));
                }
                Ok(link) => {
                    if policy.confirm {
                        approve(&format!("once {remote} code"))?;
                    }
                    return Ok(Some((link, remote)));
                }
                Err(e) => Err(e),
            }
        };
        if let Ok(link) = result {
            if let Some(md) = md {
                let _ = md.shutdown();
            }
            return Ok(Some((link, remote)));
        }
        log("pair_failed", json!({"standby":standby}));
        thread::sleep(Duration::from_millis(350));
    }
    if let Some(md) = md {
        let _ = md.shutdown();
    }
    println!("EXPIRED");
    Ok(None)
}
