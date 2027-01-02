//! The Windows service owns discovery, authentication and every remote session.
//! The optional user process supplies short-lived desktop consent and user I/O.
mod bridge;
mod desktop;
mod media;
use super::*;
use crate::windows;
pub(crate) use bridge::Ui;
use bridge::{Bridge, DesktopLink, Once};
pub use desktop::desktop;
pub(crate) use media::Media;
use mini_core::host_policy::Permissions;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handoff {
    Streaming,
    LockScreen,
    WaitingForPrompt,
    Prompt,
    Waiting,
    Reauthenticate,
}

impl Handoff {
    pub(super) fn initial(console: Option<(u32, windows::Station)>) -> (Option<u32>, Self) {
        use windows::Station;
        match console {
            Some((id, Station::LockScreen)) => (Some(id), Self::LockScreen),
            Some((id, Station::Login | Station::UnlockPrompt)) => (Some(id), Self::Streaming),
            _ => (None, Self::Streaming),
        }
    }

    fn pause(self) -> Self {
        if self == Self::LockScreen {
            Self::WaitingForPrompt
        } else {
            Self::Waiting
        }
    }

    fn target(self, station: windows::Station) -> Option<Self> {
        use windows::Station;
        match (self, station) {
            (Self::WaitingForPrompt, Station::UnlockPrompt) => Some(Self::Prompt),
            (Self::WaitingForPrompt | Self::Waiting, Station::Owner) => Some(Self::Streaming),
            _ => None,
        }
    }
}

impl Control {
    /// Publish only an independently checked replacement. Never substitute
    /// it for the original registration in admission, retains or handoff.
    fn refresh_clipboard(
        &self,
        key: &str,
        machine: &Policy,
        allowed: &MachineAccess,
        desktop: Option<&DesktopLink>,
        confirm: impl FnOnce(&Ui) -> bool,
    ) {
        let Some(original) = self.ui.as_ref().filter(|ui| !ui.active()) else {
            return;
        };
        let candidate = desktop.filter(|d| {
            self.login.is_none()
                && self.lock_allowed.load(Ordering::Acquire)
                && self.connected.load(Ordering::Acquire)
                && !self.cancelled.load(Ordering::Acquire)
                && !self.restarting.load(Ordering::Acquire)
                && original.clipboard.load(Ordering::Acquire)
                && allowed.allows(key)
                && d.ui.session == original.session
                && d.ui.active()
                && d.ui.clipboard.load(Ordering::Acquire)
                && (!original.tcp_files.load(Ordering::Acquire)
                    || d.ui.tcp_files.load(Ordering::Acquire))
                && (!original.file_reads.load(Ordering::Acquire)
                    || d.ui.file_reads.load(Ordering::Acquire))
                && d.policy
                    .as_ref()
                    .is_some_and(|p| machine_method(machine, p, key))
                && d.allows(key)
        });
        let Some(d) = candidate else {
            self.clipboard_ui.lock().unwrap().take();
            return;
        };
        if self
            .clipboard_ui
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|ui| Arc::ptr_eq(ui, &d.ui))
        {
            return;
        }
        // The service has checked the pipe client's console and machine
        // identity. Ask the console agent about the actual input desktop too.
        if confirm(&d.ui) && d.ui.active() && !self.cancelled.load(Ordering::Acquire) {
            *self.clipboard_ui.lock().unwrap() = Some(d.ui.clone());
        }
    }

    fn waiting(&self) -> bool {
        matches!(
            *self.handoff.lock().unwrap(),
            Handoff::Waiting | Handoff::WaitingForPrompt | Handoff::Reauthenticate
        )
    }

    fn can_resume(&self) -> Result<bool> {
        match *self.handoff.lock().unwrap() {
            Handoff::Streaming | Handoff::Prompt => Ok(true),
            Handoff::Reauthenticate => anyhow::bail!("console changed; reauthenticate"),
            Handoff::Waiting | Handoff::WaitingForPrompt | Handoff::LockScreen => Ok(false),
        }
    }
}

pub(crate) fn resume(
    peer: &crate::Peer,
    id: u64,
    control: &Control,
    mut timeline: crate::Timeline,
) -> Result<()> {
    // stream() has dropped the old subscription, held inputs and desktop.
    // Only the service loop may bind a new agent, after every member drains.
    loop {
        timeline.pause(peer)?;
        {
            let mut stage = control.handoff.lock().unwrap();
            *stage = stage.pause();
        }
        let start = Instant::now();
        let mut ping = start;
        while !control.can_resume()? {
            if control.cancelled.load(Ordering::Acquire) || !crate::wait_desktop(peer, &mut ping)? {
                return Ok(());
            }
            ensure!(
                start.elapsed() < Duration::from_secs(40),
                "desktop handoff timed out"
            );
            thread::sleep(Duration::from_millis(5));
        }
        ensure!(!control.cancelled.load(Ordering::Acquire) && windows::available());
        let prompt = *control.handoff.lock().unwrap() == Handoff::Prompt;
        let desktop = crate::open_desktop()?;
        let result = crate::stream(peer, desktop, id, true, control, None, &mut timeline);
        // Only the intermediate lock-screen -> credential prompt transition
        // may be followed by one more handoff, to the verified owner.
        if !prompt
            || result.is_ok()
            || control.cancelled.load(Ordering::Acquire)
            || !control.lock_allowed.load(Ordering::Acquire)
            || windows::available()
            || windows::locally_stopped()
        {
            return result;
        }
    }
}

static RUNNING: AtomicBool = AtomicBool::new(false);
pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

/// Effective permissions, narrowed by the current user's saved settings.
/// A password session has no device grant and never acquires one.
#[derive(Default)]
pub struct MachineAccess {
    pub devices: BTreeSet<String>,
    pub password: bool,
}

impl MachineAccess {
    fn allows(&self, method: &str) -> bool {
        if method == "password" {
            self.password
        } else {
            self.devices.contains(method)
        }
    }

    fn capabilities(&self, policy: &Policy) -> (bool, bool) {
        (
            self.password && policy.password.is_some(),
            policy.allowed.iter().any(|k| self.devices.contains(k)),
        )
    }
}

pub trait PolicySource: Sync {
    fn listening(&self, _addresses: &[Ipv4Addr]) {}
    fn live(&self) -> bool;
    fn permitted(&self) -> Result<MachineAccess>;
    fn suspend(&self, key: &str) -> Result<()>;
}

fn authenticate(
    policy: &Policy,
    source: &impl PolicySource,
    limits: &mut Limits,
    retries: &HashMap<String, Instant>,
    incoming: (TcpStream, Ipv4Addr, u8, bool),
) -> Result<(Signal, String)> {
    let (s, remote, first, relayed) = incoming;
    let protocol = Protocol::read(&s, first, relayed)?;
    let tag = protocol.tag;
    let (password, trusted) = source.permitted()?.capabilities(policy);
    ensure!(match tag {
        PASSWORD => password,
        TRUSTED | RETRY => trusted,
        _ => false,
    });
    let (mut link, key) = policy.authenticate(s, remote, limits, retries, true, protocol)?;
    ensure!(source.permitted()?.allows(&key));
    if tag != PASSWORD {
        ensure!(policy.allowed.contains(&key));
        let host = &policy
            .keys
            .as_ref()
            .context("missing host identity")?
            .public;
        link.bind_identity(host, &key, false)?;
    }
    Ok((link, key))
}

pub fn run(
    listen: mini_core::network::Listen,
    keys: Keys,
    grants: Permissions,
    password: Option<PasswordFile>,
    source: &impl PolicySource,
    scope: direct::ControlScope,
    relay: Option<RelayHost>,
) -> Result<()> {
    ensure!(!RUNNING.swap(true, Ordering::AcqRel));
    let policy = if grants.devices.is_empty() && password.is_none() {
        // Desktop-only installation. No system credentials, even after the
        // interactive worker disconnects.
        ensure!(valid_key(&keys.public) && !grants.paused);
        Policy {
            keys: Some(keys),
            ..Policy::default()
        }
    } else {
        Policy::machine(keys, grants, password)?
    };
    scope.validate()?;
    ensure!(
        relay.is_none() || scope.0.is_none(),
        "限制来源时不能使用中继"
    );
    let owner = mini_core::identity::current()?;
    let policy = Arc::new(policy);
    thread::scope(|threads| {
        let mut service = Service::new(listen, scope, policy, owner);
        let mut pending: Option<Pending<'_>> = None;
        while source.live() {
            service.refresh(source)?;
            if let Some(task) = &pending {
                // Reject even a completed login if its credentials were replaced
                // while the handshake was in flight.
                let current = task.policy.as_ref().is_none_or(|old| {
                    service
                        .bridge
                        .link
                        .as_ref()
                        .and_then(|d| d.policy.as_ref())
                        .is_some_and(|p| Arc::ptr_eq(p, old))
                });
                if task.worker.is_finished() {
                    let task = pending.take().unwrap();
                    let admitted = match task.worker.join() {
                        Ok(Ok(verified)) if current => service
                            .admit(verified, source)
                            .map_err(|e| {
                                mini_core::telemetry::failure("service_admission_failed", &e)
                            })
                            .is_ok(),
                        _ => {
                            log("service_auth_refused", json!({}));
                            false
                        }
                    };
                    if let Some(ui) = task.ui {
                        if ui.reviewing.swap(false, Ordering::AcqRel) && !admitted {
                            ui.status("REJECTED".into());
                        }
                    }
                } else if !current
                    || !service.available
                    || task.ui.as_ref().is_some_and(|ui| !ui.active())
                {
                    let _ = task.interrupt.shutdown(std::net::Shutdown::Both);
                }
            }
            if let Some(incoming) = service.next(pending.is_none(), relay.as_ref()) {
                let (socket, remote, relayed) = incoming;
                let mut auth = service.auth();
                auth.relayed = relayed;
                let ui = auth.ui.clone();
                let policy = auth.desktop.clone();
                if let Ok(interrupt) = socket.try_clone() {
                    let worker = threads.spawn(move || {
                        let mut result = auth.verify(source, socket, remote)?;
                        result.controller.trace = mini_core::telemetry::take_session();
                        Ok(result)
                    });
                    pending = Some(Pending {
                        policy,
                        worker,
                        interrupt,
                        ui,
                    });
                }
            }
            thread::sleep(Duration::from_millis(
                if service
                    .bridge
                    .last_file
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
                {
                    1
                } else if service.bridge.link.is_some() {
                    10
                } else {
                    35
                },
            ));
        }
        if let Some(pending) = pending {
            let _ = pending.interrupt.shutdown(std::net::Shutdown::Both);
        }
        Ok(())
    })
}

struct Pending<'a> {
    policy: Option<Arc<Policy>>,
    worker: thread::ScopedJoinHandle<'a, Result<Verified>>,
    interrupt: TcpStream,
    ui: Option<Arc<Ui>>,
}
struct Verified {
    link: Signal,
    controller: Controller,
    grant: Option<(String, String)>,
    machine: bool,
}
struct Authentication {
    relayed: bool,
    machine: Arc<Policy>,
    desktop: Option<Arc<Policy>>,
    once: Option<Once>,
    ui: Option<Arc<Ui>>,
    limits: Arc<Mutex<Limits>>,
    retries: HashMap<String, Instant>,
    occupied: BTreeSet<String>,
}
impl Authentication {
    fn verify(
        self,
        source: &impl PolicySource,
        socket: TcpStream,
        remote: Ipv4Addr,
    ) -> Result<Verified> {
        let Some(ui) = self.ui else {
            let first = method(&socket)?;
            let (link, key) = authenticate(
                &self.machine,
                source,
                &mut self.limits.lock().unwrap(),
                &self.retries,
                (socket, remote, first, self.relayed),
            )?;
            let controller = Controller::new(remote, &link, key)?;
            return Ok(Verified {
                link,
                controller,
                grant: None,
                machine: true,
            });
        };
        ensure!(ui.active());
        if let Some(request) = self.once {
            ensure!(!self.relayed);
            ensure!(request.remote == remote && Instant::now() < request.until);
            ensure!(socket.local_addr()?.ip() == IpAddr::V4(request.local));
            let link =
                mini_core::chat::request::accept(socket, &request.ticket, &request.expected)?;
            ensure!(ui.active() && Instant::now() < request.until);
            let mut controller = Controller::new(remote, &link, "request".into())?;
            controller.ui = Some(ui);
            return Ok(Verified {
                link,
                controller,
                grant: None,
                machine: false,
            });
        }
        let policy = self.desktop.context("desktop policy absent")?;
        let first = method(&socket)?;
        let protocol = Protocol::read(&socket, first, self.relayed)?;
        let tag = protocol.tag;
        let (mut link, mut key) = policy.authenticate(
            socket,
            remote,
            &mut self.limits.lock().unwrap(),
            &self.retries,
            false,
            protocol,
        )?;
        let mut controller = Controller::new(remote, &link, key.clone())?;
        let mut grant = None;
        if key == "bind_password" {
            let peer = link.identity().map(|p| p.0);
            let keys = policy.keys.as_ref().context("missing host")?;
            link = keys.review(link, |device, name| {
                ensure!(ui.active() && !self.occupied.contains(device));
                ui.pin(device, peer.clone(), None)?;
                let decision = ui.approve(remote, device, name)?;
                key = match decision {
                    Approval::Once => "password".into(),
                    Approval::Trust => {
                        grant = Some((device.into(), name.into()));
                        device.into()
                    }
                };
                Ok(decision)
            })?;
        }
        if valid_key(&key) {
            ensure!(!self.occupied.contains(&key));
            let host = &policy.keys.as_ref().context("missing host")?.public;
            ui.pin(&key, link.identity().map(|p| p.0), None)?;
            if tag == RETRY {
                link.bind_identity(host, &key, false)?;
            } else {
                link.bind_desktop_identity(host, &key, |id, commit| {
                    ui.pin(&key, Some(id.into()), Some(commit))
                })?;
            }
        }
        ensure!(ui.active());
        // A temporary approval or a changed password can never turn into a
        // machine session just because the desktop disconnects later.
        let machine = tag != PASSWORD_ENROLL
            && machine_method(&self.machine, &policy, &key)
            && source.permitted().is_ok_and(|allowed| allowed.allows(&key));
        controller.method = key;
        controller.ui = Some(ui);
        Ok(Verified {
            link,
            controller,
            grant,
            machine,
        })
    }
}

fn machine_method(machine: &Policy, desktop: &Policy, key: &str) -> bool {
    if key == "password" {
        machine.password.is_some() && machine.password == desktop.password
    } else {
        valid_key(key) && machine.allowed.iter().any(|d| d == key)
    }
}

struct Service {
    registration: Option<Registration>,
    listen: mini_core::network::Listen,
    bound: Vec<Ipv4Addr>,
    scope: direct::ControlScope,
    machine: Arc<Policy>,
    owner: String,
    listener: Option<Listener>,
    advertised: Option<(bool, bool, bool, String)>,
    queue: Vec<(TcpStream, Ipv4Addr, Instant)>,
    bridge: Bridge,
    sessions: Vec<Session>,
    serial: u64,
    console: Option<windows::Console>,
    limits: Arc<Mutex<Limits>>,
    retries: HashMap<String, Instant>,
    available: bool,
    last_check: Option<Instant>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.bridge.close();
        for s in &self.sessions {
            s.control.interrupt(true);
        }
        windows::cancel_console();
        for s in self.sessions.drain(..) {
            let _ = s.worker.join();
            CONTROLS.lock().unwrap().remove(&s.id);
        }
    }
}

impl Service {
    fn new(
        listen: mini_core::network::Listen,
        scope: direct::ControlScope,
        machine: Arc<Policy>,
        owner: String,
    ) -> Self {
        Self {
            registration: None,
            listen,
            bound: vec![],
            scope,
            machine,
            owner,
            listener: None,
            advertised: None,
            queue: vec![],
            bridge: Bridge::default(),
            sessions: vec![],
            serial: 0,
            console: None,
            limits: Arc::default(),
            retries: HashMap::new(),
            available: false,
            last_check: None,
        }
    }
    fn auth(&self) -> Authentication {
        let desktop = self.bridge.link.as_ref();
        Authentication {
            relayed: false,
            machine: self.machine.clone(),
            desktop: desktop.and_then(|d| d.policy.clone()),
            ui: desktop.map(|d| d.ui.clone()),
            once: desktop.and_then(|d| d.once.clone()),
            retries: self.retries.clone(),
            occupied: self
                .sessions
                .iter()
                .map(|s| s.controller.method.clone())
                .collect(),
            limits: self.limits.clone(),
        }
    }
    fn refresh(&mut self, source: &impl PolicySource) -> Result<()> {
        if self
            .last_check
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            let wanted = self.listen.current();
            let listener = self.listener.get_or_insert_with(|| Listener {
                socket: Endpoint::Group(Default::default(), Default::default()),
                announcement: Announcement::access(
                    &self.machine.keys.as_ref().unwrap().public,
                    false,
                    false,
                    false,
                )
                .without_trust_status(),
                discovery: None,
            });
            let bound = listener.socket.refresh_group(&wanted, 47321);
            if self.last_check.is_none() || self.bound != bound {
                source.listening(&bound);
                if self.bound.is_empty() && !bound.is_empty() {
                    log("host_ready", json!({}));
                }
                self.bound = bound;
                listener.discovery = None;
                self.advertised = None;
                self.queue.retain(|(s, _, _)| {
                    s.local_addr().is_ok_and(|a| match a.ip() {
                        IpAddr::V4(ip) => self.bound.contains(&ip),
                        _ => false,
                    })
                });
            }
            self.available = !self.bound.is_empty();
            self.last_check = Some(Instant::now());
        }
        if !self.available {
            self.bridge.close();
            self.listener = None;
        } else {
            self.bridge
                .poll(&self.bound, &self.machine, &self.owner, &self.sessions);
        }
        let allowed = source.permitted().unwrap_or_default();
        self.reap(source, &allowed)?;
        if let Some(d) = self.bridge.link.as_mut() {
            d.present(&self.sessions);
        }
        let desktop = self.bridge.link.as_ref();
        self.retries.retain(|k, until| {
            *until > Instant::now()
                && (allowed.devices.contains(k)
                    || desktop
                        .and_then(|d| d.policy.as_ref())
                        .is_some_and(|p| p.allowed.contains(k)))
        });
        let Some(listener) = &mut self.listener else {
            return Ok(());
        };
        let publish = capabilities(&self.machine, &allowed, desktop);
        if publish != self.advertised {
            listener.discovery = None;
            if let Some((password, trust, interactive, name)) = &publish {
                let host = &self.machine.keys.as_ref().unwrap().public;
                let mut ad = Announcement::access(host, *password, *trust, *interactive);
                if *interactive {
                    ad.rename(name);
                } else {
                    ad = ad.without_trust_status();
                }
                listener.announcement = ad;
                listener.announce_on(&self.bound);
            }
            self.advertised = publish;
        }
        Ok(())
    }

    // Peek without blocking the accept loop. Queries never consume a ticket,
    // depend on a tray round-trip or wait behind an approval dialog.
    fn next(
        &mut self,
        free: bool,
        config: Option<&RelayHost>,
    ) -> Option<(TcpStream, Ipv4Addr, bool)> {
        let enabled = self.available
            && self.advertised.is_some()
            && self.sessions.len() < MAX_PEERS
            && self.bridge.link.as_ref().is_none_or(|d| d.once.is_none());
        let relay = relay_incoming(
            &mut self.registration,
            config.filter(|_| enabled),
            &self.scope,
            &self.bound,
        );
        let listener = self.listener.as_ref()?;
        for _ in 0..8 {
            let Ok(Some((s, ip))) = listener.incoming(&self.scope) else {
                break;
            };
            if self.queue.len() < 32 && s.set_nonblocking(true).is_ok() {
                self.queue.push((s, ip, Instant::now()));
            }
        }
        self.consume(free && relay.is_none())
            .map(|(s, ip)| (s, ip, false))
            .or_else(|| relay.filter(|_| free).map(|(s, ip)| (s, ip, true)))
    }

    fn consume(&mut self, free: bool) -> Option<(TcpStream, Ipv4Addr)> {
        let listener = self.listener.as_ref()?;
        let mut login = None;
        let mut i = 0;
        while i < self.queue.len() {
            let (s, _, started) = &self.queue[i];
            let mut byte = [0];
            let peek = s.peek(&mut byte);
            if matches!(&peek, Err(e) if e.kind() == io::ErrorKind::WouldBlock)
                && started.elapsed() < Duration::from_secs(2)
            {
                i += 1;
                continue;
            }
            let (s, ip, _) = self.queue.swap_remove(i);
            if !matches!(peek, Ok(1)) || s.set_nonblocking(false).is_err() {
                continue;
            }
            if byte[0] == direct::QUERY {
                if self.advertised.is_some() && direct::take_query(&s).unwrap_or(false) {
                    let _ = listener.announcement.answer(&s);
                }
                continue;
            }
            let acceptable =
                if let Some(request) = self.bridge.link.as_ref().and_then(|d| d.once.as_ref()) {
                    request.remote == ip
                        && self.sessions.is_empty()
                        && Instant::now() < request.until
                        && s.local_addr()
                            .is_ok_and(|a| a.ip() == IpAddr::V4(request.local))
                } else {
                    self.advertised.is_some()
                };
            if acceptable && free && login.is_none() && self.sessions.len() < MAX_PEERS {
                login = Some((s, ip));
            }
        }
        login
    }
    fn admit(&mut self, verified: Verified, source: &impl PolicySource) -> Result<()> {
        let Verified {
            link,
            controller,
            grant,
            machine,
        } = verified;
        let key = &controller.method;
        let remote = controller.remote;
        let ip = link.local_ipv4()?;
        ensure!(
            source.live()
                && self.available
                && !self.sessions.iter().any(|s| s.control.waiting())
                && self.bound.contains(&ip)
                && self.listen.current().contains(&ip)
        );
        ensure!(
            self.sessions.len() < MAX_PEERS
                && !self
                    .sessions
                    .iter()
                    .any(|s| s.controller.matches(&controller))
        );
        if let Some(ui) = &controller.ui {
            let desktop = self.bridge.link.as_mut().context("desktop closed")?;
            ensure!(Arc::ptr_eq(ui, &desktop.ui) && ui.active());
            if let Some((k, name)) = grant {
                Arc::make_mut(desktop.policy.as_mut().context("no desktop policy")?)
                    .granted(&k, &name)?;
            }
            ensure!(desktop.allows(key));
        } else {
            ensure!(machine && self.bridge.link.as_ref().is_none_or(|d| d.once.is_none()));
        }
        if machine {
            ensure!(source.permitted()?.allows(key));
        }
        if self.console.is_none() {
            self.console = windows::Console::open(remote);
            ensure!(self.console.is_some(), "console unavailable");
        }
        let displays = admission_layout()?;
        if let Some(ui) = &controller.ui {
            // A local user cannot authorize access to Winlogon, a secure
            // desktop, or another interactive session through the UI pipe.
            self.bridge
                .validate_desktop(ui, windows::interactive_session())?;
        }
        ensure!(source.live());
        if machine {
            ensure!(source.permitted()?.allows(key));
        }
        self.serial += 1;
        let id = self.serial;
        let method = key.clone();
        match Session::start(id, controller, ip, link, displays, desktop_state(), machine) {
            Ok(session) => {
                self.retries.remove(&method);
                self.sessions.push(session);
                if let Some(d) = self.bridge.link.as_mut() {
                    d.present(&self.sessions);
                }
            }
            Err(e) => {
                CONTROLS.lock().unwrap().remove(&id);
                windows::remove_peer(id);
                return Err(e);
            }
        }
        Ok(())
    }

    // Never change the authorization class of an existing connection.
    fn retains(
        &self,
        allowed: &MachineAccess,
        key: &str,
        machine: bool,
        original: Option<&Arc<Ui>>,
    ) -> bool {
        if machine {
            return allowed.allows(key);
        }
        original.is_some_and(|ui| {
            ui.active()
                && self.bridge.link.as_ref().is_some_and(|d| {
                    Arc::ptr_eq(&d.ui, ui)
                        && ((key == "password" && d.policy.is_some()) || d.allows(key))
                })
        })
    }

    fn reap(&mut self, source: &impl PolicySource, allowed: &MachineAccess) -> Result<()> {
        if self.console.is_some() {
            while let Some(id) = windows::poll_disconnect() {
                disconnect(id);
            }
        }
        let mut i = 0;
        while i < self.sessions.len() {
            let s = &self.sessions[i];
            let key = &s.controller.method;
            let permitted = self.retains(
                allowed,
                key,
                s.control.lock_allowed.load(Ordering::Acquire),
                s.control.ui.as_ref(),
            );
            let network_lost = !self.bound.contains(&s.local_ip);
            let revoked = self.bridge.stopped.remove(&s.id) || !permitted;
            let manual = windows::locally_stopped() || s.control.cancelled.load(Ordering::Acquire);
            if !s.worker.is_finished()
                && !network_lost
                && !revoked
                && !manual
                && (windows::available() || s.control.login.is_some())
            {
                s.control.refresh_clipboard(
                    key,
                    &self.machine,
                    allowed,
                    self.bridge.link.as_ref(),
                    |ui| {
                        windows::interactive_session() == Some(ui.session)
                            && self.bridge.connected(ui)
                    },
                );
                i += 1;
                continue;
            }
            let s = self.sessions.swap_remove(i);
            if revoked || manual {
                s.control.interrupt(true);
            } else if !s.worker.is_finished() {
                s.control.interrupt(false);
            }
            let failed = !matches!(s.worker.join(), Ok(Ok(())));
            CONTROLS.lock().unwrap().remove(&s.id);
            if !s.control.waiting() {
                windows::remove_peer(s.id);
            }
            let key = s.controller.method;
            let active = self.bridge.link.as_mut();
            let methods = active
                .as_ref()
                .and_then(|d| d.policy.as_ref())
                .map_or(&self.machine.allowed, |p| &p.allowed);
            if !revoked || manual {
                match after_session(
                    &key,
                    methods,
                    manual,
                    s.control.connected.load(Ordering::Acquire),
                    failed || network_lost,
                ) {
                    AfterSession::Suspend => {
                        source.suspend(&key)?;
                        self.retries.remove(&key);
                        if let Some(d) = self.bridge.link.as_mut() {
                            if let Some(p) = &mut d.policy {
                                Arc::make_mut(p).allowed.retain(|k| *k != key);
                            }
                            d.ui.status(format!("SUSPEND {key}"));
                        }
                    }
                    AfterSession::AllowRetry => {
                        self.retries.insert(key, Instant::now() + RETRY_TTL);
                    }
                    AfterSession::Finish => {}
                }
            }
            if let Some(d) = self.bridge.link.as_mut() {
                d.left(s.id);
            }
        }
        if self.sessions.is_empty() {
            if let Some(d) = &self.bridge.link {
                if d.policy.as_ref().is_some_and(|p| !p.unattended()) {
                    let _ = d.ui.send(bridge::Notice::End);
                }
            }
            self.console.take();
        } else if self.sessions.iter().all(|s| s.control.waiting()) {
            self.rebind(source, windows::active_console());
        }
        Ok(())
    }

    // Never transfer a live connection to a different console. End the
    // worker as a transport loss so reap() can issue the usual short retry
    // only to a still-authorized, previously connected trusted device.
    fn require_reauthentication(&self) {
        for s in &self.sessions {
            *s.control.handoff.lock().unwrap() = Handoff::Reauthenticate;
        }
        log("handoff_refused", json!({"reason":"console_changed"}));
    }

    fn rebind(&mut self, source: &impl PolicySource, active: Option<u32>) {
        // A console can briefly be detached. A definite change is observable
        // even if the replacement agent has not yet created its pipe.
        let Some(active) = active else { return };
        if self
            .sessions
            .iter()
            .any(|s| *s.control.handoff.lock().unwrap() == Handoff::Reauthenticate)
        {
            return;
        }
        if self
            .sessions
            .iter()
            .any(|s| s.control.login != Some(active))
        {
            self.require_reauthentication();
            return;
        }
        let first = &self.sessions[0];
        if !windows::available() {
            self.console.take();
            self.console = windows::Console::retry(first.controller.remote);
        }
        let Some((id, station)) = windows::console_state() else {
            return;
        };
        if id != active {
            self.require_reauthentication();
            return;
        }
        if station == windows::Station::Other {
            self.bridge
                .stopped
                .extend(self.sessions.iter().map(|s| s.id));
            log("handoff_refused", json!({"reason":"account_changed"}));
            return;
        }
        let Some(target) = first.control.handoff.lock().unwrap().target(station) else {
            return;
        };
        if self
            .sessions
            .iter()
            .any(|s| s.control.handoff.lock().unwrap().target(station) != Some(target))
        {
            return;
        }
        let Ok(grants) = source.permitted() else {
            return;
        };
        if !source.live()
            || !self.available
            || self.sessions.iter().any(|s| {
                s.control.login != Some(id)
                    || !grants.allows(&s.controller.method)
                    || s.control.cancelled.load(Ordering::Acquire)
            })
        {
            return;
        }
        if admission_layout().is_err() {
            return;
        }
        for s in &self.sessions {
            if windows::add_peer(s.id, s.controller.remote, false, s.controller.relayed).is_err() {
                self.console.take();
                return;
            }
            windows::connected(s.id);
        }
        if windows::console_state() != Some((id, station))
            || !source.live()
            || !source.permitted().is_ok_and(|allowed| {
                self.sessions.iter().all(|s| {
                    allowed.allows(&s.controller.method)
                        && !s.control.cancelled.load(Ordering::Acquire)
                })
            })
        {
            self.console.take();
            return;
        }
        for s in &self.sessions {
            *s.control.handoff.lock().unwrap() = target;
        }
    }
}

impl DesktopLink {
    fn allows(&self, key: &str) -> bool {
        match &self.policy {
            Some(p) if key == "password" => p.password.is_some(),
            Some(p) => p.allowed.iter().any(|k| k == key),
            None => self.once.is_some() && key == "request",
        }
    }
}

fn capabilities(
    machine: &Policy,
    allowed: &MachineAccess,
    desktop: Option<&DesktopLink>,
) -> Option<(bool, bool, bool, String)> {
    let caps = if let Some(d) = desktop {
        let p = d.policy.as_ref()?;
        (
            p.password.is_some(),
            !p.allowed.is_empty(),
            true,
            d.name.clone(),
        )
    } else {
        let (password, trust) = allowed.capabilities(machine);
        (password, trust, false, String::new())
    };
    (caps.0 || caps.1).then_some(caps)
}

#[cfg(test)]
mod bridge_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Source {
        password_reads: AtomicUsize,
        device: Option<String>,
    }

    impl PolicySource for Source {
        fn permitted(&self) -> Result<MachineAccess> {
            Ok(MachineAccess {
                devices: self.device.clone().into_iter().collect(),
                password: self
                    .password_reads
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_ok(),
            })
        }
        fn suspend(&self, _: &str) -> Result<()> {
            unreachable!()
        }
        fn live(&self) -> bool {
            true
        }
    }

    #[test]
    fn locked_owner_can_pass_through_one_prompt_without_reusing_desktop_access() {
        use windows::Station;
        let (session, screen) = Handoff::initial(Some((1, Station::LockScreen)));
        assert_eq!(session, Some(1));
        let waiting = screen.pause();
        for invalid in [
            Station::Pending,
            Station::Other,
            Station::Login,
            Station::LockScreen,
        ] {
            assert_eq!(waiting.target(invalid), None);
        }
        assert_eq!(waiting.target(Station::Owner), Some(Handoff::Streaming));
        let prompt = waiting.target(Station::UnlockPrompt).unwrap();
        assert_eq!(prompt, Handoff::Prompt);
        assert_eq!(prompt.pause().target(Station::UnlockPrompt), None);
        assert_eq!(
            prompt.pause().target(Station::Owner),
            Some(Handoff::Streaming)
        );
        for station in [Station::Login, Station::UnlockPrompt] {
            let (id, origin) = Handoff::initial(Some((1, station)));
            assert_eq!(id, Some(1));
            assert_eq!(origin.pause().target(Station::UnlockPrompt), None);
            assert_eq!(
                origin.pause().target(Station::Owner),
                Some(Handoff::Streaming)
            );
        }
        for station in [Station::Owner, Station::Other, Station::Pending] {
            assert_eq!(Handoff::initial(Some((1, station))).0, None);
        }
        assert_eq!(Handoff::initial(None).0, None);
    }

    #[test]
    fn changed_console_ends_old_stream_and_requires_fresh_trusted_login() -> Result<()> {
        let host = Keys::new()?;
        let id = host.public.clone();
        let client = Keys::new()?;
        let mut grants = Permissions::default();
        grants.grant(&client.public, "Office")?;
        let policy = Arc::new(Policy::machine(host, grants, None)?);
        let ip = Ipv4Addr::LOCALHOST;
        let mut service = Service::new(
            Default::default(),
            Default::default(),
            policy,
            "owner".into(),
        );
        service.available = true;
        service.bound.push(ip);
        let source = Source {
            password_reads: AtomicUsize::new(0),
            device: Some(client.public.clone()),
        };
        let control = Arc::new(Control {
            display_lease: Default::default(),
            login: Some(2),
            handoff: Mutex::new(Handoff::Waiting),
            ui: None,
            clipboard_ui: Mutex::new(None),
            admission: desktop_state(),
            lock_allowed: AtomicBool::new(true),
            cancelled: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            connected: AtomicBool::new(true),
            signaling: Mutex::new(None),
        });
        let worker = control.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        service.sessions.push(Session {
            id: 9001,
            local_ip: ip,
            controller: Controller {
                _direction: None,
                relayed: false,
                trace: None,
                ui: None,
                remote: ip,
                device: None,
                method: client.public.clone(),
            },
            control: control.clone(),
            revoked: false,
            worker: thread::spawn(move || {
                rx.recv_timeout(Duration::from_secs(5))?;
                worker.can_resume().map(|_| ())
            }),
        });
        service.rebind(&source, None);
        assert!(!control.can_resume()?);
        service.rebind(&source, Some(1));
        assert!(control.can_resume().is_err());
        assert!(!control.cancelled.load(Ordering::Acquire));
        assert!(service.console.is_none() && service.bridge.stopped.is_empty());
        tx.send(())?;
        let start = Instant::now();
        while !service.sessions[0].worker.is_finished() {
            ensure!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        service.reap(&source, &source.permitted()?)?;
        assert!(service.sessions.is_empty());
        assert!(service.retries.contains_key(&client.public));
        let retry = |srv: &Service| -> Result<bool> {
            let listener = TcpListener::bind((ip, 0))?;
            let c = TcpStream::connect(listener.local_addr()?)?;
            let (s, _) = listener.accept()?;
            let auth = srv.auth();
            thread::scope(|scope| {
                let task = scope.spawn(|| auth.verify(&source, s, ip));
                let login = client.login(c, &id, true);
                let verified = task.join().unwrap();
                assert_eq!(login.is_ok(), verified.is_ok());
                Ok(verified.is_ok_and(|v| v.machine && v.controller.method == client.public))
            })
        };
        assert!(retry(&service)?);
        service.retries.clear();
        assert!(!retry(&service)?);
        Ok(())
    }

    fn attempt(
        policy: &Policy,
        source: &Source,
        login: impl FnOnce(TcpStream) -> Result<Signal>,
    ) -> Result<String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        let (socket, _) = listener.accept()?;
        thread::scope(|scope| {
            let worker = scope.spawn(|| -> Result<String> {
                let first = method(&socket)?;
                let (mut link, kind) = authenticate(
                    policy,
                    source,
                    &mut Limits::default(),
                    &HashMap::new(),
                    (socket, Ipv4Addr::LOCALHOST, first, false),
                )?;
                link.send("offer")?;
                Ok(kind)
            });
            let received = login(client).and_then(|mut link| link.recv());
            let result = worker.join().unwrap();
            assert_eq!(
                received.as_deref().ok(),
                result.as_ref().ok().map(|_| "offer")
            );
            result
        })
    }

    #[test]
    fn password_only_service_rechecks_permission_and_rejects_enrollment() -> Result<()> {
        let password = "test-only-password";
        let policy = Policy::machine(
            Keys::new()?,
            Permissions::default(),
            Some(PasswordFile::register(password)?),
        )?;
        assert!(policy.allows_locked_method("password"));
        let source = |n| Source {
            password_reads: AtomicUsize::new(n),
            device: None,
        };
        let login = |s| password_login(s, password);
        assert_eq!(attempt(&policy, &source(2), login)?, "password");
        assert!(attempt(&policy, &source(0), login).is_err());
        assert!(attempt(&policy, &source(1), login).is_err());
        assert!(attempt(&policy, &source(2), |s| password_login(s, "incorrect")).is_err());
        assert!(attempt(&policy, &source(2), |s| {
            Keys::new()?
                .request_trust(s, password, "Office")
                .map(|v| v.0)
        })
        .is_err());
        assert!(policy.allowed.is_empty());
        Ok(())
    }

    #[test]
    fn mixed_service_checks_each_method_independently() -> Result<()> {
        let host = Keys::new()?;
        let id = host.public.clone();
        let controller = Keys::new()?;
        let mut grants = Permissions::default();
        grants.grant(&controller.public, "Office")?;
        let password = "test-only-password";
        let policy = Policy::machine(host, grants, Some(PasswordFile::register(password)?))?;
        let trusted = Source {
            password_reads: AtomicUsize::new(0),
            device: Some(controller.public.clone()),
        };
        let login = |s| controller.login(s, &id, false);
        assert_eq!(attempt(&policy, &trusted, login)?, controller.public);
        assert!(attempt(&policy, &trusted, |s| password_login(s, password)).is_err());
        let only_password = Source {
            password_reads: AtomicUsize::new(8),
            device: None,
        };
        assert!(attempt(&policy, &only_password, login).is_err());
        assert_eq!(
            attempt(&policy, &only_password, |s| password_login(s, password))?,
            "password"
        );
        Ok(())
    }
}
