//! Shared host lifecycle for the Windows and GTK launchers.
mod auth;
#[cfg(unix)]
mod config;
mod local;
#[cfg(windows)]
pub mod system;

use super::active;
use anyhow::{ensure, Context, Result};
use auth::{method, Limits, Policy};
#[cfg(unix)]
pub use config::configure;
use local::Local;
use mini_core::{
    access::*,
    host_policy::{after_session, AfterSession, INVITATION_TTL, MAX_PEERS, RETRY_TTL},
    pairing::*,
    telemetry::log,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{IpAddr, Ipv4Addr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

fn input() -> Result<String> {
    let mut line = String::new();
    ensure!(io::stdin().read_line(&mut line)? > 0);
    Ok(line)
}

// The accept loop may be waiting for authentication or local approval. The
// stdin reader and the Windows bar must still be able to stop a single peer.
static CONTROLS: Mutex<BTreeMap<u64, Arc<Control>>> = Mutex::new(BTreeMap::new());

// A lock must invalidate even a handshake which spans a very fast lock/unlock.
// The generation is local to this worker and is never supplied by a peer.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DesktopState {
    generation: u64,
    pub locked: bool,
    pub transitioning: bool,
}
static DESKTOP: Mutex<DesktopState> = Mutex::new(DesktopState {
    generation: 0,
    locked: false,
    transitioning: false,
});

pub(super) fn desktop_state() -> DesktopState {
    *DESKTOP.lock().unwrap()
}

impl DesktopState {
    #[cfg(unix)]
    fn update(&mut self, state: &str) {
        let locked = state != "OPEN";
        if locked && !self.locked {
            self.generation += 1;
        }
        self.locked = locked;
        self.transitioning = state == "LOCKING";
    }
}

pub(super) struct Control {
    pub(super) admission: DesktopState,
    pub(super) cancelled: AtomicBool,
    pub(super) connected: AtomicBool,
    pub(super) signaling: Mutex<Option<TcpStream>>,
}

impl Control {
    pub(super) fn connected(&self) -> Result<()> {
        let desktop = DESKTOP.lock().unwrap();
        ensure!(
            !desktop.transitioning && *desktop == self.admission,
            "desktop changed"
        );
        self.connected.store(true, Ordering::Release);
        Ok(())
    }

    fn interrupt(&self, manual: bool) {
        if manual {
            self.cancelled.store(true, Ordering::Release);
        }
        if let Some(s) = self.signaling.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

pub(super) extern "C" fn disconnect(id: u64) {
    if let Some(control) = CONTROLS.lock().unwrap().get(&id) {
        control.interrupt(true);
    }
}

struct Controller {
    remote: Ipv4Addr,
    device: Option<String>,
    method: String,
}

impl Controller {
    fn new(remote: Ipv4Addr, link: &Signal, method: String) -> Self {
        Self {
            remote,
            device: link.identity().map(|(id, _)| id),
            method,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        // A grant identifies one controller even across address changes.
        let grants = valid_key(&self.method) && valid_key(&other.method);
        if grants && self.method == other.method {
            return true;
        }
        if let (Some(a), Some(b)) = (&self.device, &other.device) {
            return a == b;
        }
        // Legacy code/password logins have no stable controller identifier.
        !grants && self.remote == other.remote
    }
}

struct Session {
    id: u64,
    controller: Controller,
    control: Arc<Control>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Session {
    fn start(
        id: u64,
        controller: Controller,
        ip: Ipv4Addr,
        link: Signal,
        list: Vec<mini_core::Display>,
        admission: DesktopState,
    ) -> Result<Self> {
        let remote = controller.remote;
        let trace = mini_core::telemetry::take_session();
        let control = Arc::new(Control {
            admission,
            cancelled: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            signaling: Mutex::new(Some(link.interrupt_handle()?)),
        });
        {
            let mut controls = CONTROLS.lock().unwrap();
            ensure!(!super::STOP.load(Ordering::Acquire), "邀请已撤销");
            controls.insert(id, control.clone());
        }
        #[cfg(windows)]
        super::windows::add_peer(id, remote, link.screen.is_some())?;
        println!("PAIRED {remote} {id} {}", controller.method);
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
                mini_core::telemetry::failure("session_failed", e);
            } else {
                log("session_closed", json!({}));
            }
            result
        });
        Ok(Self {
            id,
            controller,
            control,
            worker,
        })
    }
}

// Only the invitation/access advertisement follows the control socket.
struct Listener {
    socket: TcpListener,
    announcement: Announcement,
    discovery: Option<Discovery>,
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
        locked: bool,
    ) -> Result<Self> {
        let socket = TcpListener::bind((ip, 47321))?;
        socket.set_nonblocking(true)?;
        let code = invite.then(new_code);
        let announcement = if let Some(code) = &code {
            let service = Announcement::invitation(code, first && policy.keys.is_some())?;
            println!("PAIR {code} {displays}");
            service
        } else {
            let keys = policy.keys.as_ref().context("no host identity")?;
            ensure!(policy.password.is_some() || !policy.allowed.is_empty());
            let service = Announcement::access(
                &keys.public,
                policy.password.is_some(),
                !policy.allowed.is_empty(),
                !locked,
            );
            if first {
                log("host_ready", json!({}));
                println!("READY");
            }
            service
        };
        let discovery = announcement
            .publish(&[IpAddr::V4(ip)], 47321)
            .map_err(|_| log("discovery_unavailable", json!({})))
            .ok();
        Ok(Self {
            socket,
            announcement,
            discovery,
            code,
            started: Instant::now(),
            attempts: 0,
        })
    }

    fn expired(&self) -> bool {
        self.code.is_some() && self.started.elapsed() >= INVITATION_TTL
    }

    fn accept(&self, desktop: bool) -> Result<Option<(TcpStream, Ipv4Addr, u8)>> {
        let (s, addr) = match self.socket.accept() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let IpAddr::V4(remote) = addr.ip() else {
            return Ok(None);
        };
        let allowed = if desktop {
            direct::allowed(remote)
        } else {
            local_peer(remote)
        };
        if !allowed {
            return Ok(None);
        }
        #[cfg(windows)]
        if mini_core::desktop::local().addresses.contains(&remote) {
            return Ok(None);
        }
        // Winsock inherits nonblocking mode. Authentication uses timed blocking I/O.
        s.set_nonblocking(false)?;
        let first = method(&s).unwrap_or_default();
        if first == direct::QUERY {
            let _ = self.announcement.answer(&s);
            return Ok(None);
        }
        Ok(Some((s, remote, first)))
    }
}

#[derive(Deserialize)]
struct Watch {
    remote: Ipv4Addr,
    screen: mini_core::Display,
    source: Option<mini_core::watch::Source>,
}

fn publish_screen(ip: Ipv4Addr, displays: Vec<mini_core::Display>) -> Result<()> {
    let Watch {
        remote,
        screen,
        source,
    } = serde_json::from_str(&input()?)?;
    mini_core::watch::project(&displays, &screen)?;
    ensure!(direct::allowed(remote) && !mini_core::desktop::local().addresses.contains(&remote));
    let listener = TcpListener::bind((ip, mini_core::watch::PORT))?;
    listener.set_nonblocking(true)?;
    let _local = Local::watch(true, false, false);
    let token = mini_core::watch::token();
    println!("WATCH_READY {token}");
    let start = Instant::now();
    while active() && start.elapsed() < Duration::from_secs(25) {
        match listener.accept() {
            Ok((s, addr)) if addr.ip() == IpAddr::V4(remote) => {
                drop(listener);
                s.set_nonblocking(false)?;
                let link = mini_core::watch::accept(s, &token, screen, source.as_ref())?;
                ensure!(active());
                let session = Session::start(
                    1,
                    Controller::new(remote, &link, "watch".into()),
                    ip,
                    link,
                    displays,
                    desktop_state(),
                )?;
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
// Launched only after the local user accepts an IP-only request. Do not
// advertise an invitation or accept passwords, bindings or other peers here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovedRequest {
    remote: Ipv4Addr,
    expected: String,
}

fn receive_request(ip: Ipv4Addr, request: ApprovedRequest) -> Result<(Signal, Ipv4Addr)> {
    let ApprovedRequest { remote, expected } = request;
    ensure!(direct::allowed(remote) && !mini_core::desktop::local().addresses.contains(&remote));
    ensure!(mini_core::identity::valid(&expected));
    let listener = TcpListener::bind((ip, 47321))?;
    listener.set_nonblocking(true)?;
    let ticket = mini_core::watch::token();
    println!("REQUEST_READY {ticket}");
    let start = Instant::now();
    while active() && start.elapsed() < Duration::from_secs(15) {
        match listener.accept() {
            Ok((s, addr)) if addr.ip() == IpAddr::V4(remote) => {
                s.set_nonblocking(false)?;
                // A simultaneous refresh must not consume this one-use ticket.
                if direct::take_query(&s).unwrap_or(true) {
                    continue;
                }
                drop(listener);
                let link = mini_core::chat::request::accept(s, &ticket, &expected)?;
                return Ok((link, remote));
            }
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e.into()),
            _ => thread::sleep(Duration::from_millis(40)),
        }
    }
    anyhow::bail!("本次控制请求已过期")
}

pub fn serve(ip: Ipv4Addr, displays: Vec<mini_core::Display>) -> Result<()> {
    let mode = std::env::args().nth(if cfg!(windows) { 3 } else { 2 });
    if mode.as_deref() == Some("--watch") {
        return publish_screen(ip, displays);
    }
    let request = (mode.as_deref() == Some("--request"))
        .then(|| -> Result<ApprovedRequest> { Ok(serde_json::from_str(&input()?)?) })
        .transpose()?;
    let greeter = cfg!(unix) && mode.as_deref() == Some("--greeter");
    let standby = greeter || mode.as_deref() == Some("--access");
    let mut policy = match mode.as_deref() {
        #[cfg(unix)]
        Some("--greeter") => Policy::greeter()?,
        mode => Policy::load(standby, matches!(mode, Some("--access" | "--invite")))?,
    };
    #[cfg(unix)]
    if standby && policy.unattended() {
        if let Some(id) = policy.login_session.take() {
            super::capture::set_login_session(id)?;
        }
        if policy.locked {
            DESKTOP.lock().unwrap().update("LOCKED");
        }
    } else {
        ensure!(!policy.locked, "locked access disabled");
    }
    // Only the local supervisor can renew a greeter worker. In particular it
    // cannot send DESKTOP OPEN, INVITE or clipboard commands to this worker.
    #[cfg(unix)]
    if greeter {
        local::watch_greeter();
    }
    let mut local = Local::watch(
        !greeter && (cfg!(windows) || mode.is_some()),
        standby,
        policy.managed_grants(),
    );
    let mut sessions = Vec::<Session>::new();
    let mut retries = HashMap::new();
    if let Some(key) = &policy.retry {
        let remaining = Duration::from_millis(policy.retry_ms.unwrap_or(30_000)).min(RETRY_TTL);
        if !remaining.is_zero() {
            retries.insert(key.clone(), Instant::now() + remaining);
        }
    }
    let mut limits = Limits::default();
    let mut next_id = 0;
    let mut invite = !standby && request.is_none();
    let mut listener: Option<Listener> = None;
    let mut last_network_check = Instant::now();
    let result = (|| -> Result<()> {
        if let Some(request) = request {
            let desktop = desktop_state();
            ensure!(!desktop.locked);
            let (link, remote) = receive_request(ip, request)?;
            ensure!(active() && desktop == desktop_state());
            next_id += 1;
            sessions.push(Session::start(
                next_id,
                Controller::new(remote, &link, "request".into()),
                ip,
                link,
                displays.clone(),
                desktop,
            )?);
        }
        while active() {
            if last_network_check.elapsed() >= Duration::from_secs(2) {
                let desktop = mini_core::desktop::local();
                ensure!(desktop.addresses.contains(&ip), "interface changed");
                if let Some(listener) = listener.as_mut() {
                    listener.announcement.rename(&desktop.name);
                    if let Some(service) = &mut listener.discovery {
                        let _ = service.update_name(&desktop.name);
                    }
                }
                last_network_check = Instant::now();
            }
            if let Some(i) = sessions.iter().position(|s| s.worker.is_finished()) {
                let s = sessions.remove(i);
                CONTROLS.lock().unwrap().remove(&s.id);
                let result = s
                    .worker
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("session panicked")));
                let method = s.controller.method;
                match after_session(
                    &method,
                    &policy.allowed,
                    s.control.cancelled.load(Ordering::Acquire),
                    s.control.connected.load(Ordering::Acquire),
                    result.is_err(),
                ) {
                    AfterSession::Suspend => {
                        println!("SUSPEND {method}");
                        policy.allowed.retain(|key| *key != method);
                        retries.remove(&method);
                    }
                    AfterSession::AllowRetry => {
                        if sessions.is_empty() && policy.managed_grants() {
                            println!("RETRY_ALLOWED {method}");
                        }
                        retries.insert(method, Instant::now() + RETRY_TTL);
                    }
                    AfterSession::Finish => {}
                }
                if sessions.is_empty() {
                    return result;
                }
                println!("LEFT {}", s.id);
                #[cfg(windows)]
                super::windows::remove_peer(s.id);
            }
            let desktop = desktop_state();
            if local.admission != desktop {
                local.admission = desktop;
                listener = None;
                if !policy.unattended() {
                    retries.clear();
                }
                if invite {
                    invite = false;
                    println!("INVITE_CANCELLED");
                }
            }
            if desktop.transitioning || (desktop.locked && !(standby && policy.unattended())) {
                // No new sessions while a lock is pending or a local approval
                // would be required. Existing controllers keep their transport.
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            let room = sessions.len() < if greeter { 1 } else { MAX_PEERS };
            match local.next_command().as_deref() {
                Some("INVITE") if room && !sessions.is_empty() && !invite => {
                    invite = true;
                    listener = None;
                }
                Some("CANCEL_INVITE") if invite => {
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
                match Listener::open(
                    ip,
                    &policy,
                    invite,
                    sessions.is_empty(),
                    displays.len(),
                    desktop.locked,
                ) {
                    Ok(socket) => listener = Some(socket),
                    Err(e) if !sessions.is_empty() => {
                        // Port contention must not disconnect an existing controller.
                        mini_core::telemetry::failure("listen_failed", &e);
                        if invite {
                            println!("INVITE_FAILED");
                            invite = false;
                        }
                        thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    Err(e) => {
                        mini_core::telemetry::failure("listen_failed", &e);
                        return Err(e);
                    }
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
            let Some((s, remote, first)) = incoming.accept(!greeter && !desktop.locked)? else {
                thread::sleep(Duration::from_millis(40));
                continue;
            };
            // Pause new trusted logins even while the selected session is still
            // releasing held keys or waiting for its video subscription to close.
            for s in &sessions {
                if s.control.cancelled.load(Ordering::Acquire) {
                    policy.allowed.retain(|key| *key != s.controller.method);
                }
            }
            let identity = first == b'I';
            if identity && greeter {
                continue;
            }
            let tag = if identity {
                method(&s).unwrap_or_default()
            } else {
                first
            };
            let auth = if let Some(code) = &incoming.code {
                incoming.attempts += 1;
                match tag {
                    b'A' => Signal::spake_for(
                        s,
                        code,
                        true,
                        false,
                        identity.then(|| Proof::control(tag, "")),
                    )
                    .map(|link| (link, "code".to_string())),
                    ENROLL if policy.keys.is_some() && sessions.is_empty() => Signal::spake_for(
                        s,
                        code,
                        true,
                        true,
                        identity.then(|| Proof::control(tag, "")),
                    )
                    .map(|link| (link, "bind".to_string())),
                    _ => Err(anyhow::anyhow!("unsupported method")),
                }
            } else {
                policy.authenticate(
                    s,
                    remote,
                    &mut limits,
                    &retries,
                    desktop.locked,
                    (identity, tag),
                )
            };
            let Ok((link, kind)) = auth else {
                log("pair_failed", json!({"standby":!invite}));
                thread::sleep(Duration::from_millis(350));
                continue;
            };
            let incoming_code = invite;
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
            if desktop_state() != desktop || (desktop.locked && !policy.allows_locked_method(&kind))
            {
                continue;
            }
            // Admission is serial. Reserve the controller through negotiation
            // and teardown, and reject repeats before prompting or saving trust.
            let mut controller = Controller::new(remote, &link, kind);
            if sessions.iter().any(|s| s.controller.matches(&controller)) {
                log("duplicate_controller", json!({}));
                if incoming_code {
                    println!("REJECTED");
                }
                continue;
            }
            let kind = &mut controller.method;
            let mut link = if matches!(kind.as_str(), "bind" | "bind_password") {
                let password = kind == "bind_password";
                let method = if password { "password" } else { "code" };
                let mut grant = None;
                let reviewed = policy.keys.as_ref().context("trust disabled")?.review(
                    link,
                    password,
                    |key, name, allow_once| {
                        ensure!(!sessions.iter().any(|s| s.controller.method == key));
                        let prompt = if !allow_once {
                            "bind"
                        } else if password {
                            "bind_password"
                        } else {
                            "bind_code"
                        };
                        let decision = local.approve(remote, prompt, Some((key, name)))?;
                        *kind = match decision {
                            Approval::Once => method.to_owned(),
                            Approval::Trust => {
                                grant = Some((key.to_owned(), name.to_owned()));
                                key.to_owned()
                            }
                        };
                        Ok(decision)
                    },
                );
                // The launcher may already have persisted the grant even if
                // returning the host key to the client failed.
                if let Some((key, name)) = grant {
                    policy.granted(&key, &name)?;
                }
                match reviewed {
                    Ok(link) => link,
                    Err(_) if standby || !sessions.is_empty() => {
                        // A transport failure after local consent must also
                        // release the pending UI without dropping other peers.
                        if !matches!(kind.as_str(), "bind" | "bind_password") {
                            println!("REJECTED");
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            } else {
                // Ordinary code, password and trusted logins have already
                // authenticated. Only enrollment adds a persistent grant.
                link
            };
            if !active() {
                break;
            }
            if desktop_state() != desktop {
                continue;
            }
            if identity && valid_key(kind) {
                let host = &policy.keys.as_ref().context("trust disabled")?.public;
                if link
                    .bind_identity(host, kind, !desktop.locked && tag != RETRY)
                    .is_err()
                {
                    println!("REJECTED");
                    if invite || (!standby && sessions.is_empty()) {
                        return Ok(());
                    }
                    continue;
                }
                if !active() || desktop_state() != desktop {
                    continue;
                }
            }
            next_id += 1;
            let id = next_id;
            retries.remove(kind);
            sessions.push(Session::start(
                id,
                controller,
                ip,
                link,
                displays.clone(),
                desktop,
            )?);
        }
        Ok(())
    })();
    super::STOP.store(true, Ordering::Release);
    drop(listener);
    for s in sessions {
        if valid_key(&s.controller.method) && s.control.cancelled.load(Ordering::Acquire) {
            println!("SUSPEND {}", s.controller.method);
        }
        let _ = s.worker.join();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_control_per_device_across_credentials_and_addresses() {
        let controller = |ip, device: Option<&str>, method: &str| Controller {
            remote: Ipv4Addr::new(192, 168, 1, ip),
            device: device.map(str::to_owned),
            method: method.into(),
        };
        let key = "ab".repeat(32);
        let other = "cd".repeat(32);
        let a = controller(1, Some("A"), &key);
        assert!(a.matches(&controller(2, Some("A"), "code")));
        assert!(a.matches(&controller(2, Some("A"), &other)));
        assert!(a.matches(&controller(2, None, &key)));
        assert!(!a.matches(&controller(1, Some("C"), "password")));
        assert!(!a.matches(&controller(1, None, &other)));
        assert!(a.matches(&controller(1, None, "password")));
        let legacy = controller(1, None, "code");
        assert!(legacy.matches(&controller(1, None, "password")));
        assert!(!legacy.matches(&controller(2, None, "code")));
    }
}
