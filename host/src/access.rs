use super::active;
use anyhow::{bail, ensure, Context, Result};
use mini_core::{access::*, pairing::*, telemetry::log};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc, Mutex,
    },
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
        "--conversation" => {
            let hub = Arc::new(mini_core::chat::Hub::default());
            let output: Arc<dyn Fn(serde_json::Value) + Send + Sync> =
                Arc::new(|e| println!("{e}"));
            let mut request = json!({"op":"listen","on":true});
            let mut retrying = false;
            loop {
                let listening = request["op"] == "listen";
                let dial = request["op"] == "connect";
                let ip = request["ip"].clone();
                if hub.command(request, output.clone()).is_err() {
                    if listening {
                        retrying = true;
                        output(json!({"t":"listen_failed"}));
                    } else if dial {
                        output(json!({"t":"closed","sid":"","ip":ip,"out":true,"failed":true}));
                    } else {
                        output(
                            json!({"t":"error","message":"会话不可用，请检查局域网地址或会话状态"}),
                        );
                    }
                } else if listening && retrying {
                    retrying = false;
                    output(json!({"t":"listen_restored"}));
                }
                let Ok(line) = input() else { break };
                request = serde_json::from_str(&line)?;
            }
        }
        "--presence" => {
            let _presence = Presence::start()?;
            // GTK owns the write end. EOF also covers an unexpected UI exit.
            let _ = io::stdin().read_line(&mut String::new())?;
        }
        "--nearby" => println!("{}", serde_json::to_string(&mini_core::desktop::nearby()?)?),
        "--known" => println!("{}", serde_json::to_string(&super::view::known()?)?),
        "--forget" => {
            super::view::forget(&serde_json::from_str::<String>(&input()?)?)?;
            println!("true");
        }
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

const MAX_PEERS: usize = 16;

// The accept loop may be waiting for authentication or local approval. The
// stdin reader and the Windows bar must still be able to stop a single peer.
static CONTROLS: Mutex<BTreeMap<u64, Arc<Control>>> = Mutex::new(BTreeMap::new());

pub(super) struct Control {
    pub(super) cancelled: AtomicBool,
    pub(super) connected: AtomicBool,
    pub(super) signaling: Mutex<Option<TcpStream>>,
}

pub(super) extern "C" fn disconnect(id: u64) {
    if let Some(control) = CONTROLS.lock().unwrap().get(&id) {
        control.cancelled.store(true, Ordering::Release);
        if let Some(s) = control.signaling.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

struct Local {
    commands: Receiver<String>,
    request: u64,
}

impl Local {
    fn watch(managed: bool) -> Self {
        let (tx, commands) = mpsc::channel();
        if managed {
            thread::spawn(move || {
                while let Ok(line) = input() {
                    let cmd = line.trim();
                    if let Some(state) = cmd.strip_prefix("CLIPBOARD ") {
                        super::text::set_allowed(state == "ON");
                        continue;
                    }
                    #[cfg(unix)]
                    if let Some(result) = cmd.strip_prefix("CLIP ") {
                        super::text::reply(result);
                        continue;
                    }
                    if let Some(id) = cmd.strip_prefix("DISCONNECT ") {
                        if let Ok(id) = id.parse() {
                            disconnect(id);
                        }
                        continue;
                    }
                    if cmd == "STOP" || tx.send(cmd.to_owned()).is_err() {
                        break;
                    }
                }
                super::STOP.store(true, Ordering::Release);
            });
        }
        Self {
            commands,
            request: 0,
        }
    }

    fn approve(&mut self, request: &str, allow_once: bool) -> Result<Approval> {
        self.request += 1;
        let id = self.request;
        *super::input::PAUSED.lock().unwrap() = true;
        println!("APPROVE {request} {id}");
        let start = Instant::now();
        let mut accepted = None;
        while active() && start.elapsed() < Duration::from_secs(45) {
            if let Ok(command) = self.commands.recv_timeout(Duration::from_millis(50)) {
                // Old UIs may interpret new request types as ordinary logins.
                if allow_once && command == format!("TRUST {id}") {
                    accepted = Some(Approval::Trust);
                    break;
                }
                if command == format!("YES {id}") {
                    accepted = Some(if request.starts_with("bind ") {
                        Approval::Trust // Legacy two-field enrollment.
                    } else {
                        Approval::Once
                    });
                    break;
                }
                if command == format!("NO {id}") {
                    break;
                }
            }
        }
        *super::input::PAUSED.lock().unwrap() = false;
        if accepted.is_none() {
            println!("REJECTED {id}");
        }
        ensure!(active(), "本机不可用");
        accepted.context("未获本机授权")
    }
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
        retry: &HashMap<String, Instant>,
    ) -> Result<(Signal, String)> {
        let (link, kind) = match method(&s)? {
            tag @ (PASSWORD | PASSWORD_ENROLL) => {
                let file = self.password.as_ref().context("password disabled")?;
                limits.check(ip)?;
                if tag == PASSWORD_ENROLL {
                    ensure!(self.keys.is_some(), "trust disabled");
                    (file.accept_enrollment(s)?, "bind_password".to_owned())
                } else {
                    (file.accept(s)?, "password".to_owned())
                }
            }
            tag @ (TRUSTED | RETRY) => {
                let eligible: Vec<_>;
                let allowed = if tag == RETRY {
                    eligible = self
                        .allowed
                        .iter()
                        .filter(|k| {
                            retry
                                .get(*k)
                                .is_some_and(|t| t.elapsed() <= Duration::from_secs(30))
                        })
                        .cloned()
                        .collect();
                    ensure!(!eligible.is_empty(), "retry disabled");
                    eligible.as_slice()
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
        Ok((link, kind))
    }
}

struct Session {
    id: u64,
    method: String,
    control: Arc<Control>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Session {
    fn start(
        id: u64,
        method: String,
        ip: Ipv4Addr,
        remote: Ipv4Addr,
        link: Signal,
        list: Vec<mini_core::Display>,
    ) -> Result<Self> {
        let trace = mini_core::telemetry::take_session();
        let control = Arc::new(Control {
            cancelled: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            signaling: Mutex::new(Some(link.interrupt_handle()?)),
        });
        CONTROLS.lock().unwrap().insert(id, control.clone());
        #[cfg(windows)]
        super::windows::add_peer(id, remote, link.screen.is_some())?;
        println!("PAIRED {remote} {id} {method}");
        let live = control.clone();
        let worker = thread::spawn(move || {
            if let Some(trace) = trace {
                mini_core::telemetry::session(trace);
            }
            let result = super::session(ip, remote, link, list, id, &live);
            if live.cancelled.load(Ordering::Acquire) {
                log("session_disconnected", json!({}));
                return Ok(());
            }
            if let Err(e) = &result {
                log("session_failed", json!({"error":format!("{e:#}")}));
            } else {
                log("session_closed", json!({}));
            }
            result
        });
        Ok(Self {
            id,
            method,
            control,
            worker,
        })
    }
}

// Only the invitation/access advertisement follows the control socket.
struct Listener {
    socket: TcpListener,
    _discovery: Option<Discovery>,
    code: Option<String>,
    started: Instant,
    attempts: u8,
}
impl Listener {
    fn open(
        ip: Ipv4Addr,
        policy: &Policy,
        invite: bool,
        first: bool,
        displays: usize,
    ) -> Result<Self> {
        let socket = TcpListener::bind((ip, 47321))?;
        socket.set_nonblocking(true)?;
        let code = invite.then(new_code);
        let discovery = if let Some(code) = &code {
            let service = advertise(ip, 47321, code, first && policy.keys.is_some());
            println!("PAIR {code} {displays}");
            service
        } else {
            let keys = policy.keys.as_ref().context("no host identity")?;
            ensure!(policy.password.is_some() || !policy.allowed.is_empty());
            let service = advertise_access(
                ip,
                47321,
                &keys.public,
                policy.password.is_some(),
                !policy.allowed.is_empty(),
            );
            if first {
                println!("READY");
            }
            service
        }
        .map_err(|_| log("discovery_unavailable", json!({})))
        .ok();
        Ok(Self {
            socket,
            _discovery: discovery,
            code,
            started: Instant::now(),
            attempts: 0,
        })
    }

    fn expired(&self) -> bool {
        self.code.is_some() && self.started.elapsed() >= Duration::from_secs(120)
    }

    fn accept(&self) -> Result<Option<(TcpStream, Ipv4Addr)>> {
        let (s, addr) = match self.socket.accept() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let IpAddr::V4(remote) = addr.ip() else {
            return Ok(None);
        };
        if !local_peer(remote) {
            return Ok(None);
        }
        #[cfg(windows)]
        if mini_core::desktop::local().addresses.contains(&remote) {
            return Ok(None);
        }
        // Winsock inherits nonblocking mode. Authentication uses timed blocking I/O.
        s.set_nonblocking(false)?;
        Ok(Some((s, remote)))
    }
}

#[derive(Deserialize)]
struct Watch {
    remote: Ipv4Addr,
    screen: mini_core::Display,
}

fn publish_screen(ip: Ipv4Addr, displays: Vec<mini_core::Display>) -> Result<()> {
    let Watch { remote, screen } = serde_json::from_str(&input()?)?;
    mini_core::watch::project(&displays, &screen)?;
    ensure!(local_peer(remote) && !mini_core::desktop::local().addresses.contains(&remote));
    let listener = TcpListener::bind((ip, mini_core::watch::PORT))?;
    listener.set_nonblocking(true)?;
    let _local = Local::watch(true);
    let token = mini_core::watch::token();
    println!("WATCH_READY {token}");
    let start = Instant::now();
    while active() && start.elapsed() < Duration::from_secs(25) {
        match listener.accept() {
            Ok((s, addr)) if addr.ip() == IpAddr::V4(remote) => {
                drop(listener);
                s.set_nonblocking(false)?;
                let link = mini_core::watch::accept(s, &token, screen)?;
                ensure!(active());
                let session = Session::start(1, "watch".into(), ip, remote, link, displays)?;
                return session
                    .worker
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("view failed")));
            }
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e.into()),
            _ => thread::sleep(Duration::from_millis(40)),
        }
    }
    Ok(())
}
pub fn serve(ip: Ipv4Addr, displays: Vec<mini_core::Display>) -> Result<()> {
    let mode = std::env::args().nth(if cfg!(windows) { 3 } else { 2 });
    if mode.as_deref() == Some("--watch") {
        return publish_screen(ip, displays);
    }
    let standby = mode.as_deref() == Some("--access");
    let policy = if matches!(mode.as_deref(), Some("--access" | "--invite")) {
        serde_json::from_str::<Policy>(&input()?)
            .map_err(|_| anyhow::anyhow!("invalid access policy"))?
    } else {
        Policy {
            confirm: cfg!(windows),
            ..Policy::default()
        }
    };
    let mut local = Local::watch(cfg!(windows) || std::env::args().nth(2).is_some());
    let mut policy = policy;
    let mut sessions = Vec::<Session>::new();
    let mut retries = HashMap::new();
    if let Some(key) = &policy.retry {
        retries.insert(key.clone(), Instant::now());
    }
    let mut limits = Limits::default();
    let mut next_id = 0;
    let mut invite = !standby;
    let mut listener = None;
    let mut last_network_check = Instant::now();
    let result = (|| -> Result<()> {
        while active() {
            if last_network_check.elapsed() >= Duration::from_secs(2) {
                ensure!(
                    mini_core::desktop::local().addresses.contains(&ip),
                    "interface changed"
                );
                last_network_check = Instant::now();
            }
            if let Some(i) = sessions.iter().position(|s| s.worker.is_finished()) {
                let s = sessions.remove(i);
                CONTROLS.lock().unwrap().remove(&s.id);
                let result = s
                    .worker
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("session panicked")));
                #[cfg(windows)]
                if s.control.cancelled.load(Ordering::Acquire) && valid_key(&s.method) {
                    println!("SUSPEND {}", s.method);
                }
                if sessions.is_empty() {
                    // GTK restores its current policy and retry window after the last exit.
                    return result;
                }
                // Mirror GTK's trusted-device pause in the worker's policy snapshot.
                if s.control.cancelled.load(Ordering::Acquire) {
                    policy.allowed.retain(|key| *key != s.method);
                    retries.remove(&s.method);
                } else if result.is_err()
                    && s.control.connected.load(Ordering::Acquire)
                    && policy.allowed.contains(&s.method)
                {
                    retries.insert(s.method, Instant::now());
                }
                println!("LEFT {}", s.id);
                #[cfg(windows)]
                super::windows::remove_peer(s.id);
            }
            let room = sessions.len() < MAX_PEERS;
            match local.commands.try_recv().as_deref() {
                Ok("INVITE") if room && !sessions.is_empty() && !invite => {
                    invite = true;
                    listener = None;
                }
                Ok("CANCEL_INVITE") if invite => {
                    listener = None;
                    invite = false;
                    println!("INVITE_CANCELLED");
                    if sessions.is_empty() {
                        return Ok(());
                    }
                }
                _ => {}
            }
            if !room
                || (!invite
                    && (!standby || (policy.allowed.is_empty() && policy.password.is_none())))
            {
                listener = None;
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            if listener.is_none() {
                match Listener::open(ip, &policy, invite, sessions.is_empty(), displays.len()) {
                    Ok(socket) => listener = Some(socket),
                    Err(e) if !sessions.is_empty() => {
                        // Port contention must not disconnect an existing controller.
                        log("listen_failed", json!({"error":e.to_string()}));
                        if invite {
                            println!("INVITE_FAILED");
                            invite = false;
                        }
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            let incoming = listener.as_mut().unwrap();
            if incoming.expired() || incoming.attempts >= 5 {
                println!("EXPIRED");
                if sessions.is_empty() {
                    return Ok(());
                }
                listener = None;
                invite = false;
                continue;
            }
            let Some((s, remote)) = incoming.accept()? else {
                thread::sleep(Duration::from_millis(40));
                continue;
            };
            // Pause new trusted logins even while the selected session is still
            // releasing held keys or waiting for its video subscription to close.
            for s in &sessions {
                if s.control.cancelled.load(Ordering::Acquire) {
                    policy.allowed.retain(|key| *key != s.method);
                }
            }
            let auth = if let Some(code) = &incoming.code {
                incoming.attempts += 1;
                match method(&s).unwrap_or_default() {
                    b'A' => Signal::pair(s, code, true).map(|link| (link, "code".to_string())),
                    ENROLL if policy.keys.is_some() && sessions.is_empty() => {
                        accept_enrollment(s, code).map(|link| (link, "bind".to_string()))
                    }
                    _ => Err(anyhow::anyhow!("unsupported method")),
                }
            } else {
                policy.authenticate(s, remote, &mut limits, &retries)
            };
            let Ok((link, mut kind)) = auth else {
                log("pair_failed", json!({"standby":!invite}));
                thread::sleep(Duration::from_millis(350));
                continue;
            };
            if invite {
                // Consume the invitation before requesting consent, including on rejection.
                let expired = incoming.expired();
                listener = None;
                invite = false;
                if expired {
                    println!("EXPIRED");
                    if sessions.is_empty() {
                        return Ok(());
                    }
                    continue;
                }
            }
            if !active() {
                break;
            }
            let link = if matches!(kind.as_str(), "bind" | "bind_password") {
                let password = kind == "bind_password";
                let method = if password { "password" } else { "code" };
                let reviewed = policy.keys.as_ref().context("trust disabled")?.review(
                    link,
                    password,
                    |key, name, allow_once| {
                        let prompt = if !allow_once {
                            "bind"
                        } else if password {
                            "bind_password"
                        } else {
                            "bind_code"
                        };
                        let decision = local
                            .approve(&format!("{prompt} {remote} {key} {name}"), allow_once)?;
                        kind = match decision {
                            Approval::Once => method.to_owned(),
                            Approval::Trust => key.to_owned(),
                        };
                        Ok(decision)
                    },
                );
                match reviewed {
                    Ok(link) => link,
                    Err(_) if standby || !sessions.is_empty() => continue,
                    Err(e) => return Err(e),
                }
            } else {
                if (policy.confirm || (kind == "code" && !sessions.is_empty()))
                    && local
                        .approve(&format!("once {remote} {kind}"), false)
                        .is_err()
                {
                    if !standby && sessions.is_empty() {
                        return Ok(());
                    }
                    continue;
                }
                link
            };
            if !active() {
                break;
            }
            if policy.allowed.contains(&kind)
                && sessions
                    .iter()
                    .any(|s| s.method == kind && s.control.cancelled.load(Ordering::Acquire))
            {
                continue;
            }
            next_id += 1;
            let id = next_id;
            retries.remove(&kind);
            sessions.push(Session::start(
                id,
                kind,
                ip,
                remote,
                link,
                displays.clone(),
            )?);
        }
        Ok(())
    })();
    #[cfg(windows)]
    let stopped_by_user = super::STOP.load(Ordering::Acquire);
    super::STOP.store(true, Ordering::Release);
    drop(listener);
    for s in sessions {
        #[cfg(windows)]
        if valid_key(&s.method) && (s.control.cancelled.load(Ordering::Acquire) || stopped_by_user)
        {
            println!("SUSPEND {}", s.method);
        }
        let _ = s.worker.join();
    }
    result
}
