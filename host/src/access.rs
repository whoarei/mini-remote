//! Shared admission and session lifecycle for service and desktop agents.
mod auth;
mod endpoint;
use endpoint::Endpoint;
#[cfg(unix)]
mod config;
#[cfg(unix)]
pub(super) mod handoff;
mod local;
#[cfg(windows)]
pub mod system;

use super::active;
use anyhow::{ensure, Context, Result};
use auth::{method, Limits, Policy, Protocol};
#[cfg(unix)]
pub use config::configure;
use local::Local;
use mini_core::{
    access::*,
    control::direction::{self, Direction},
    host_policy::{after_session, AfterSession, MAX_PEERS, RETRY_TTL},
    relay::{Host as RelayHost, Registration},
    signaling::*,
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
    pub(super) display_lease: std::sync::Weak<super::desktop::Lease>,
    #[cfg(unix)]
    pub(super) origin: Option<handoff::Origin>,
    #[cfg(unix)]
    pub(super) clipboard_eligible: bool,
    #[cfg(windows)]
    pub(super) login: Option<u32>,
    #[cfg(windows)]
    handoff: Mutex<system::Handoff>,
    #[cfg(windows)]
    pub(super) ui: Option<Arc<system::Ui>>,
    // The admission UI above is immutable. A replacement can only service
    // clipboard operations under the same machine grant and console.
    #[cfg(windows)]
    pub(super) clipboard_ui: Mutex<Option<Arc<system::Ui>>>,
    pub(super) admission: DesktopState,
    pub(super) lock_allowed: AtomicBool,
    pub(super) cancelled: AtomicBool,
    pub(super) restarting: AtomicBool,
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
    _direction: Option<direction::Guard>,
    relayed: bool,
    #[cfg(unix)]
    origin: Option<handoff::Origin>,
    #[cfg(windows)]
    trace: Option<String>,
    #[cfg(windows)]
    ui: Option<Arc<system::Ui>>,
    remote: Ipv4Addr,
    device: Option<String>,
    method: String,
}

impl Controller {
    fn new(remote: Ipv4Addr, link: &Signal, method: String) -> Result<Self> {
        Self::from_peer(
            remote,
            link.is_relayed(),
            link.identity().map(|p| p.0),
            method,
        )
    }

    fn from_peer(
        remote: Ipv4Addr,
        relayed: bool,
        device: Option<String>,
        method: String,
    ) -> Result<Self> {
        let direction = (method != "watch")
            .then(|| Direction::Incoming.reserve(remote, relayed, device.as_deref()))
            .transpose()?;
        Ok(Self {
            _direction: direction,
            relayed,
            remote,
            #[cfg(unix)]
            origin: None,
            #[cfg(windows)]
            trace: None,
            #[cfg(windows)]
            ui: None,
            device,
            method,
        })
    }

    fn admitted(&self, id: u64) -> String {
        let via = if self.relayed { "中继·" } else { "" };
        format!("ADMITTED {via}{} {id} {}", self.remote, self.method)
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
        // Legacy password logins have no stable controller identifier.
        !grants && self.remote == other.remote
    }
}

struct Session {
    id: u64,
    local_ip: Ipv4Addr,
    controller: Controller,
    control: Arc<Control>,
    revoked: bool,
    worker: thread::JoinHandle<Result<()>>,
}

enum Connection {
    Network(Signal),
    #[cfg(unix)]
    Desktop(handoff::Attached),
}
impl From<Signal> for Connection {
    fn from(link: Signal) -> Self {
        Self::Network(link)
    }
}

impl Session {
    fn start(
        id: u64,
        controller: Controller,
        ip: Ipv4Addr,
        link: impl Into<Connection>,
        layout: AdmissionLayout,
        admission: DesktopState,
        lock_allowed: bool,
    ) -> Result<Self> {
        let link = link.into();
        let remote = controller.remote;
        let signaling = match &link {
            Connection::Network(s) => Some(s.interrupt_handle()?),
            #[cfg(unix)]
            Connection::Desktop(_) => None,
        };
        let trace = mini_core::telemetry::take_session();
        #[cfg(windows)]
        let trace = controller.trace.clone().or(trace);
        #[cfg(windows)]
        let (login, handoff) = system::Handoff::initial(
            if super::unattended() && lock_allowed && controller.ui.is_none() {
                super::windows::console_state()
            } else {
                None
            },
        );
        let lease = layout.lease.map(Arc::new);
        let control = Arc::new(Control {
            display_lease: lease.as_ref().map(Arc::downgrade).unwrap_or_default(),
            #[cfg(unix)]
            // Only the original greeter can initiate a handoff. The receiving
            // desktop retains the origin on Controller for policy refreshes.
            origin: match &link {
                Connection::Network(_) => controller.origin.clone(),
                Connection::Desktop(_) => None,
            },
            // The resident agent can win the race with the tray at login.
            // Its preference watcher must not enable other background peers.
            #[cfg(unix)]
            clipboard_eligible: matches!(&link, Connection::Desktop(_))
                || !std::env::args().any(|a| a == "--background"),
            #[cfg(windows)]
            login,
            #[cfg(windows)]
            handoff: Mutex::new(handoff),
            #[cfg(windows)]
            ui: controller.ui.clone(),
            #[cfg(windows)]
            clipboard_ui: Mutex::new(None),
            admission,
            lock_allowed: AtomicBool::new(lock_allowed),
            cancelled: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            signaling: Mutex::new(signaling),
        });
        {
            let mut controls = CONTROLS.lock().unwrap();
            ensure!(!super::STOP.load(Ordering::Acquire), "连接已取消");
            controls.insert(id, control.clone());
        }
        #[cfg(windows)]
        super::windows::add_peer(
            id,
            remote,
            matches!(&link, Connection::Network(s) if s.screen.is_some()),
            controller.relayed,
        )?;
        println!("{}", controller.admitted(id));
        let live = control.clone();
        let worker = thread::spawn(move || {
            // Keep the output across signaling, encoder replacements and
            // recovery. Drop it only after the desktop has rolled back trials.
            let _lease = lease;
            let list = layout.list;
            if let Some(trace) = trace {
                mini_core::telemetry::session(trace);
            }
            let result = match link {
                Connection::Network(s) => super::session(ip, remote, s, list, id, &live),
                #[cfg(unix)]
                Connection::Desktop(attach) => attach.run(id, &live, list),
            };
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
            local_ip: ip,
            controller,
            control,
            revoked: false,
            worker,
        })
    }
}

/// A relay cannot prove the viewer's source IPv4. Never treat the address
/// of the relay as an allowed LAN device, even if it is on our own subnet.
fn relay_incoming(
    slot: &mut Option<Registration>,
    config: Option<&RelayHost>,
    scope: &direct::ControlScope,
    ips: &[Ipv4Addr],
) -> Option<(TcpStream, Ipv4Addr)> {
    let config = config.filter(|_| scope.0.is_none());
    Registration::update(slot, config, ips);
    let socket = slot.as_ref()?.accept()?;
    let relay = config?.address();
    let IpAddr::V4(local) = socket.local_addr().ok()?.ip() else {
        return None;
    };
    (ips.contains(&local) && socket.peer_addr().ok()? == relay.into())
        .then_some((socket, *relay.ip()))
}

// Only the access advertisement follows the control socket.
struct Listener {
    socket: Endpoint,
    announcement: Announcement,
    discovery: Option<Discovery>,
}
impl Listener {
    fn open(ips: &[Ipv4Addr], policy: &Policy, first: bool, locked: bool) -> Result<Self> {
        let mut listener = Self::bind(ips[0], Self::announce(policy, locked)?, first)?;
        listener.announce_on(ips);
        Ok(listener)
    }
    fn announce_on(&mut self, ips: &[Ipv4Addr]) {
        self.discovery = None;
        let addresses: Vec<_> = ips.iter().copied().map(IpAddr::V4).collect();
        self.discovery = self
            .announcement
            .publish(&addresses, 47321)
            .map_err(|_| log("discovery_unavailable", json!({})))
            .ok();
    }
    fn announce(policy: &Policy, locked: bool) -> Result<Announcement> {
        let keys = policy.keys.as_ref().context("no host identity")?;
        ensure!(policy.password.is_some() || !policy.allowed.is_empty());
        let announcement = Announcement::access(
            &keys.public,
            if locked {
                policy.allows_locked_method("password")
            } else {
                policy.password.is_some()
            },
            policy
                .allowed
                .iter()
                .any(|k| !locked || policy.allows_locked_method(k)),
            !locked && !std::env::args().any(|v| v == "--background"),
        );
        Ok(announcement)
    }

    fn bind(ip: Ipv4Addr, announcement: Announcement, first: bool) -> Result<Self> {
        let socket = Endpoint::open(ip)?;
        if first {
            log("host_ready", json!({}));
            println!("READY");
        }

        Ok(Self {
            socket,
            announcement,
            discovery: None,
        })
    }

    fn incoming(&self, scope: &direct::ControlScope) -> Result<Option<(TcpStream, Ipv4Addr)>> {
        let (s, addr) = match self.socket.accept() {
            Ok(a) => a,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let IpAddr::V4(remote) = addr.ip() else {
            return Ok(None);
        };
        if !scope.allows(remote) {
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
    fn accept(&self, scope: &direct::ControlScope) -> Result<Option<(TcpStream, Ipv4Addr, u8)>> {
        let Some((s, remote)) = self.incoming(scope)? else {
            return Ok(None);
        };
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
                    Controller::new(remote, &link, "watch".into())?,
                    ip,
                    link,
                    AdmissionLayout {
                        list: displays,
                        lease: None,
                    },
                    desktop_state(),
                    false,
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
// accept passwords, bindings or other peers here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovedRequest {
    remote: Ipv4Addr,
    expected: String,
}

fn receive_request(ip: Ipv4Addr, request: ApprovedRequest) -> Result<(Signal, Ipv4Addr, Endpoint)> {
    let ApprovedRequest { remote, expected } = request;
    ensure!(direct::allowed(remote) && !mini_core::desktop::local().addresses.contains(&remote));
    ensure!(mini_core::identity::valid(&expected));
    let listener = Endpoint::open(ip)?;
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
                let link = mini_core::chat::request::accept(s, &ticket, &expected)?;
                return Ok((link, remote, listener));
            }
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e.into()),
            _ => thread::sleep(Duration::from_millis(40)),
        }
    }
    anyhow::bail!("本次控制请求已过期")
}

// A listener may outlive any number of hotplugs and login-screen changes.
// Pin a layout for one handshake, never for the lifetime of the listener.
struct AdmissionLayout {
    list: Vec<mini_core::Display>,
    lease: Option<super::desktop::Lease>,
}

fn admission_layout() -> Result<AdmissionLayout> {
    let lease = super::desktop::Lease::acquire()?;
    let d = super::Desktop::open_with_output(true)
        .inspect_err(|e| mini_core::telemetry::failure("layout_unavailable", e))?;
    Ok(AdmissionLayout {
        list: d.list.clone(),
        lease,
    })
}

pub fn serve(ip: Ipv4Addr) -> Result<()> {
    let mode = std::env::args().nth(if cfg!(windows) { 3 } else { 2 });
    if mode.as_deref() == Some("--watch") {
        // Read-only invitations must stay bound to the original selection.
        return publish_screen(ip, super::open_desktop()?.list.clone());
    }
    let request = (mode.as_deref() == Some("--request"))
        .then(|| -> Result<ApprovedRequest> { Ok(serde_json::from_str(&input()?)?) })
        .transpose()?;
    let greeter = cfg!(unix) && mode.as_deref() == Some("--greeter");
    let standby = greeter || mode.as_deref() == Some("--access");
    let persistent = greeter || (standby && std::env::args().any(|v| v == "--routed"));
    let mut policy = match mode.as_deref() {
        #[cfg(unix)]
        Some("--greeter") => Policy::greeter()?,
        Some("--access") => Policy::load()?,
        Some("--request") => Policy::default(),
        _ => anyhow::bail!("unknown host mode"),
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
    // cannot send DESKTOP OPEN or clipboard commands to this worker.
    #[cfg(unix)]
    if greeter {
        handoff::init(&policy)?;
        local::watch_greeter();
    } else if persistent && std::env::args().any(|a| a == "--background") {
        local::watch_background_clipboard();
    }
    let mut local = Local::watch(!greeter, standby, policy.managed_grants());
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
    let mut listener: Option<Listener> = None;
    #[cfg(unix)]
    let mut registration = None;
    let mut last_network_check = Instant::now();
    #[cfg(unix)]
    let selection = policy.listen.clone();
    let network = || -> Vec<Ipv4Addr> {
        #[cfg(unix)]
        if let Some(listen) = &selection {
            let mut addresses = listen.current();
            if let Some(bound) = mini_core::network::routed_addresses() {
                addresses.retain(|ip| bound.contains(ip));
            }
            return addresses;
        }
        vec![ip]
            .into_iter()
            .filter(|addr| mini_core::desktop::local().addresses.contains(addr))
            .collect()
    };
    let mut ips = network();
    ensure!(!ips.is_empty(), "interface unavailable");
    let result = (|| -> Result<()> {
        let mut exclusive = None;
        if let Some(request) = request {
            let desktop = desktop_state();
            ensure!(!desktop.locked);
            let (link, remote, endpoint) = receive_request(ip, request)?;
            let local_ip = link.local_ipv4()?;
            ensure!(local_ip == ip, "request arrived on a different interface");
            // Keep the desktop route for the entire one-use session. Otherwise
            // a background login could enter before this controller leaves.
            exclusive = Some(endpoint);
            let displays = admission_layout()?;
            ensure!(active() && desktop == desktop_state());
            next_id += 1;
            sessions.push(Session::start(
                next_id,
                Controller::new(remote, &link, "request".into())?,
                ip,
                link,
                displays,
                desktop,
                false,
            )?);
        }
        let mut refresh = None;
        while active() {
            if let Some(raw) = refresh.take().or_else(|| local.updates.try_recv().ok()) {
                let update: mini_core::host_policy::DesktopUpdate = serde_json::from_str(&raw)?;
                let serial = update.serial;
                policy.refresh(update)?;
                retries.retain(|key, _| policy.allowed.contains(key));
                if !policy.unattended() {
                    listener = None;
                } else if let Some(l) = listener.as_mut() {
                    // Keep the routed socket (and its exclusive desktop lease).
                    l.announcement = Listener::announce(&policy, desktop_state().locked)?;
                    l.announce_on(&ips);
                }
                for s in &mut sessions {
                    let method = &s.controller.method;
                    #[cfg(unix)]
                    if s.controller
                        .origin
                        .as_ref()
                        .is_some_and(|origin| origin.validate(&policy).is_err())
                    {
                        s.revoked = true;
                        s.control.interrupt(true);
                        continue;
                    }
                    if valid_key(method) && !policy.allowed.contains(method) {
                        s.revoked = true;
                        s.control.interrupt(true);
                    }
                    // A changed password cannot keep its old lock-screen privilege.
                    if !policy.allows_locked_method(method) {
                        s.control.lock_allowed.store(false, Ordering::Release);
                    }
                }
                println!("POLICY_APPLIED {serial}");
                if sessions.is_empty() && !policy.unattended() {
                    return Ok(());
                }
            }
            if last_network_check.elapsed() >= Duration::from_secs(2) {
                let desktop = mini_core::desktop::local();
                let current = network();
                ensure!(!current.is_empty(), "interface changed");
                if ips != current {
                    ips = current;
                    for session in &sessions {
                        if !ips.contains(&session.local_ip) {
                            session.control.interrupt(false);
                        }
                    }
                    if let Some(l) = listener.as_mut() {
                        l.announce_on(&ips);
                    }
                }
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
                    s.control.cancelled.load(Ordering::Acquire) && !s.revoked,
                    s.control.connected.load(Ordering::Acquire),
                    result.is_err(),
                ) {
                    AfterSession::Suspend => {
                        println!("SUSPEND {method}");
                        policy.allowed.retain(|key| *key != method);
                        retries.remove(&method);
                    }
                    AfterSession::AllowRetry => {
                        if !persistent && sessions.is_empty() && policy.managed_grants() {
                            println!("RETRY_ALLOWED {method}");
                        }
                        retries.insert(method, Instant::now() + RETRY_TTL);
                    }
                    AfterSession::Finish => {}
                }
                if sessions.is_empty()
                    && (!persistent || (policy.allowed.is_empty() && policy.password.is_none()))
                {
                    return result;
                }
                println!("LEFT {}", s.id);
                #[cfg(windows)]
                super::windows::remove_peer(s.id);
                if sessions.is_empty() {
                    println!("READY");
                }
            }
            let desktop = desktop_state();
            if local.admission != desktop {
                local.admission = desktop;
                listener = None;
                #[cfg(unix)]
                {
                    registration = None;
                }
                if !policy.unattended() {
                    retries.clear();
                }
            }
            if desktop.transitioning
                || (desktop.locked
                    && !(standby
                        && (policy.allows_locked_method("password")
                            || policy
                                .allowed
                                .iter()
                                .any(|k| policy.allows_locked_method(k)))))
            {
                // No new sessions while a lock is pending or a local approval
                // would be required. Existing controllers keep their transport.
                #[cfg(unix)]
                {
                    registration = None;
                }
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            if let Some(ref endpoint) = exclusive {
                endpoint.refuse_pending()?;
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            let room = sessions.len() < MAX_PEERS;
            if !room {
                #[cfg(unix)]
                {
                    registration = None;
                }
                // Refuse excess arrivals rather than keeping queued handshakes
                // across authorization changes. Also detect a dead broker.
                if let Some(ref l) = listener {
                    l.socket.refuse_pending()?;
                }
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            if !standby || (policy.allowed.is_empty() && policy.password.is_none()) {
                listener = None;
                #[cfg(unix)]
                {
                    registration = None;
                }
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            if listener.is_none() {
                match Listener::open(&ips, &policy, sessions.is_empty(), desktop.locked) {
                    Ok(socket) => listener = Some(socket),
                    Err(e) if !sessions.is_empty() => {
                        // Port contention must not disconnect an existing controller.
                        mini_core::telemetry::failure("listen_failed", &e);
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
            #[cfg(unix)]
            if let Some(pipe) = incoming.socket.take_handoff() {
                if let Err(e) =
                    handoff::admit(pipe, &ips, &policy, &mut sessions, &mut next_id, desktop)
                {
                    mini_core::telemetry::failure("handoff_refused", &e);
                }
                continue;
            }
            #[cfg(unix)]
            let relayed = relay_incoming(
                &mut registration,
                policy.relay.as_ref(),
                &policy.scope,
                &ips,
            );
            #[cfg(windows)]
            let relayed: Option<(TcpStream, Ipv4Addr)> = None;
            let next = match relayed {
                Some((s, remote)) => {
                    let first = method(&s).unwrap_or_default();
                    Some((s, remote, first, true))
                }
                None => incoming
                    .accept(&policy.scope)?
                    .map(|(s, remote, first)| (s, remote, first, false)),
            };
            let Some((s, remote, first, relayed)) = next else {
                thread::sleep(Duration::from_millis(40));
                continue;
            };
            if !s
                .local_addr()
                .is_ok_and(|a| matches!(a.ip(),IpAddr::V4(local) if ips.contains(&local)))
            {
                continue;
            }
            // Pause new trusted logins even while the selected session is still
            // releasing held keys or waiting for its video subscription to close.
            for s in &sessions {
                if s.control.cancelled.load(Ordering::Acquire) {
                    policy.allowed.retain(|key| *key != s.controller.method);
                }
            }
            let Ok(protocol) = Protocol::read(&s, first, relayed) else {
                continue;
            };
            let Protocol { identity, tag, .. } = protocol;
            if identity && greeter && policy.legacy_greeter() {
                continue;
            }
            if tag == PASSWORD_ENROLL && std::env::args().any(|v| v == "--background") {
                continue;
            }
            let auth =
                policy.authenticate(s, remote, &mut limits, &retries, desktop.locked, protocol);

            if let Ok(raw) = local.updates.try_recv() {
                refresh = Some(raw);
                continue;
            }
            let Ok((link, kind)) = auth else {
                log("auth_failed", json!({}));
                thread::sleep(Duration::from_millis(350));
                continue;
            };
            if !active() {
                break;
            }
            if desktop_state() != desktop || (desktop.locked && !policy.allows_locked_method(&kind))
            {
                continue;
            }
            // Admission is serial. Reserve the controller through negotiation
            // and teardown, and reject repeats before prompting or saving trust.
            let Ok(mut controller) = Controller::new(remote, &link, kind) else {
                log("control_direction_refused", json!({}));
                continue;
            };
            if sessions.iter().any(|s| s.controller.matches(&controller)) {
                log("duplicate_controller", json!({}));
                continue;
            }
            let kind = &mut controller.method;
            let mut link =
                if kind == "bind_password" {
                    let mut grant = None;
                    let reviewed = policy.keys.as_ref().context("trust disabled")?.review(
                        link,
                        |key, name| {
                            ensure!(!sessions.iter().any(|s| s.controller.method == key));
                            let decision =
                                local.approve(remote, "bind_password", Some((key, name)))?;
                            *kind = match decision {
                                Approval::Once => "password".to_owned(),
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
                            if kind != "bind_password" {
                                println!("REJECTED");
                            }
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    // Ordinary password and trusted logins have already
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
                    continue;
                }
                if !active() || desktop_state() != desktop {
                    continue;
                }
            }
            // A transient enumeration error must not kill the routed worker
            // or discard an otherwise valid retry ticket.
            let displays = match admission_layout() {
                Ok(displays) => displays,
                Err(_) if persistent || !sessions.is_empty() => {
                    println!("REJECTED");
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !active() || desktop_state() != desktop {
                continue;
            }
            if let Ok(raw) = local.updates.try_recv() {
                refresh = Some(raw);
                continue;
            }
            next_id += 1;
            let id = next_id;
            retries.remove(kind);
            // One routed worker serves every selected interface. Pin media to
            // the accepted socket even if the worker started on another NIC.
            let local_ip = link.local_ipv4()?;
            if !network().contains(&local_ip) {
                continue;
            }
            let lock_allowed = policy.allows_locked_method(kind);
            #[cfg(unix)]
            if greeter && !policy.legacy_greeter() && lock_allowed && link.modern {
                controller.origin = handoff::origin(&controller, local_ip, &policy)?;
            }
            sessions.push(Session::start(
                id,
                controller,
                local_ip,
                link,
                displays,
                desktop,
                lock_allowed,
            )?);
        }
        Ok(())
    })();
    super::STOP.store(true, Ordering::Release);
    #[cfg(unix)]
    drop(registration);
    drop(listener);
    for s in sessions {
        if !s.revoked
            && valid_key(&s.controller.method)
            && s.control.cancelled.load(Ordering::Acquire)
        {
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
    fn relay_cannot_bypass_the_source_allowlist_or_no_available_interface() -> Result<()> {
        let ip = Ipv4Addr::LOCALHOST;
        let local = TcpListener::bind((ip, 0))?;
        let host =
            RelayHost::generate(std::net::SocketAddrV4::new(ip, local.local_addr()?.port()))?;
        let restricted = direct::ControlScope(Some([ip].into_iter().collect()));
        let mut slot = None;
        assert!(relay_incoming(&mut slot, Some(&host), &restricted, &[ip]).is_none());
        assert!(slot.is_none());
        assert!(relay_incoming(&mut slot, Some(&host), &direct::ControlScope(None), &[]).is_none());
        assert!(slot.is_none());
        Ok(())
    }

    #[test]
    fn one_control_per_device_across_credentials_and_addresses() {
        let controller = |ip, device: Option<&str>, method: &str| Controller {
            _direction: None,
            relayed: false,
            #[cfg(unix)]
            origin: None,
            #[cfg(windows)]
            trace: None,
            #[cfg(windows)]
            ui: None,
            remote: Ipv4Addr::new(192, 168, 1, ip),
            device: device.map(str::to_owned),
            method: method.into(),
        };
        let key = "ab".repeat(32);
        let other = "cd".repeat(32);
        let a = controller(1, Some("A"), &key);
        assert!(a.matches(&controller(2, Some("A"), "password")));
        assert!(a.matches(&controller(2, Some("A"), &other)));
        assert!(a.matches(&controller(2, None, &key)));
        assert!(!a.matches(&controller(1, Some("C"), "password")));
        assert!(!a.matches(&controller(1, None, &other)));
        assert!(a.matches(&controller(1, None, "password")));
        let legacy = controller(1, None, "password");
        assert!(legacy.matches(&controller(1, None, "password")));
        assert!(!legacy.matches(&controller(2, None, "password")));
    }
}
