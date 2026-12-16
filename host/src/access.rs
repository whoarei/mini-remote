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
        "--presence" => {
            let _presence = Presence::start()?;
            // GTK owns the write end. EOF also covers an unexpected UI exit.
            let _ = io::stdin().read_line(&mut String::new())?;
        }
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

    fn approve(&mut self, request: &str) -> Result<()> {
        self.request += 1;
        let id = self.request;
        *super::input::PAUSED.lock().unwrap() = true;
        println!("APPROVE {request} {id}");
        let start = Instant::now();
        let mut accepted = false;
        while active() && start.elapsed() < Duration::from_secs(45) {
            if let Ok(command) = self.commands.recv_timeout(Duration::from_millis(50)) {
                if command == format!("YES {id}") {
                    accepted = true;
                    break;
                }
                if command == format!("NO {id}") {
                    break;
                }
            }
        }
        *super::input::PAUSED.lock().unwrap() = false;
        if !accepted {
            println!("REJECTED {id}");
        }
        ensure!(accepted && active(), "未获本机授权");
        Ok(())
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
            PASSWORD => {
                let file = self.password.as_ref().context("password disabled")?;
                limits.check(ip)?;
                (file.accept(s)?, "password".to_owned())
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
        super::windows::add_peer(id, remote)?;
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

pub fn serve(ip: Ipv4Addr, displays: Vec<mini_core::Display>) -> Result<()> {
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
    let result = (|| -> Result<()> {
        while active() {
            if let Some(i) = sessions.iter().position(|s| s.worker.is_finished()) {
                let s = sessions.remove(i);
                CONTROLS.lock().unwrap().remove(&s.id);
                let result = s
                    .worker
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("session panicked")));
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
            let link = if kind == "bind" {
                policy
                    .keys
                    .as_ref()
                    .context("trust disabled")?
                    .trust(link, |key, name| {
                        local.approve(&format!("bind {remote} {key} {name}"))?;
                        kind = key.to_owned();
                        Ok(())
                    })?
            } else {
                if (policy.confirm || (kind == "code" && !sessions.is_empty()))
                    && local.approve(&format!("once {remote} {kind}")).is_err()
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
    super::STOP.store(true, Ordering::Release);
    drop(listener);
    for s in sessions {
        let _ = s.worker.join();
    }
    result
}
