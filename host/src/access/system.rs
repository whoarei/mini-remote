//! The Windows service owns the TCP port for its lifetime. It routes accepted
//! sockets to an active owner desktop, or authenticates machine grants here.
use super::*;
use crate::{windows, Desktop};
use mini_core::host_policy::Permissions;
use std::collections::BTreeSet;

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

pub trait PolicySource {
    fn live(&self) -> bool;
    fn permitted(&self) -> Result<MachineAccess>;
    fn suspend(&self, key: &str) -> Result<()>;
}

fn authenticate(
    policy: &Policy,
    source: &impl PolicySource,
    limits: &mut Limits,
    retries: &HashMap<String, Instant>,
    incoming: (TcpStream, Ipv4Addr, u8),
) -> Result<(Signal, String)> {
    let (s, remote, first) = incoming;
    let identity = first == b'I';
    let tag = if identity { method(&s)? } else { first };
    let (password, trusted) = source.permitted()?.capabilities(policy);
    ensure!(match tag {
        PASSWORD => password,
        TRUSTED | RETRY => trusted,
        _ => false,
    });
    let (mut link, key) = policy.authenticate(s, remote, limits, retries, true, (identity, tag))?;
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
    ip: Ipv4Addr,
    keys: Keys,
    grants: Permissions,
    password: Option<PasswordFile>,
    source: &impl PolicySource,
    scope: direct::ControlScope,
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
    let mut retries = HashMap::<String, Instant>::new();
    let mut limits = Limits::default();
    use std::os::windows::io::AsRawSocket;
    extern "C" {
        fn win_route_poll(ip: u32, busy: bool) -> i32;
        fn win_route_send(socket: usize) -> bool;
    }
    scope.validate()?;
    let mut listener: Option<Listener> = None;
    let mut advertised = None;
    let mut sessions = Vec::<Session>::new();
    let mut console = None;
    let mut serial = 0u64;
    let mut last_check = None::<Instant>;
    let mut available = false;
    while source.live() {
        if last_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            available = mini_core::desktop::local().addresses.contains(&ip) && local_peer(ip);
            last_check = Some(Instant::now());
        }
        let allowed = source.permitted().unwrap_or_default();
        let caps = allowed.capabilities(&policy);
        retries.retain(|key, until| allowed.devices.contains(key) && *until > Instant::now());

        if console.is_some() {
            while let Some(id) = windows::poll_disconnect() {
                disconnect(id);
            }
        }
        let mut i = 0;
        while i < sessions.len() {
            let session = &sessions[i];
            let revoked = !available || !allowed.allows(&session.controller.method);
            if !session.worker.is_finished() && !revoked && windows::available() {
                i += 1;
                continue;
            }
            let session = sessions.swap_remove(i);
            let user_stop =
                windows::locally_stopped() || session.control.cancelled.load(Ordering::Acquire);
            if revoked || user_stop {
                session.control.interrupt(true);
            } else if !session.worker.is_finished() {
                session.control.interrupt(false);
            }
            let failed = !matches!(session.worker.join(), Ok(Ok(())));
            CONTROLS.lock().unwrap().remove(&session.id);
            windows::remove_peer(session.id);
            let key = session.controller.method;
            if !revoked {
                match after_session(
                    &key,
                    &policy.allowed,
                    user_stop,
                    session.control.connected.load(Ordering::Acquire),
                    failed,
                ) {
                    AfterSession::Suspend => {
                        source.suspend(&key)?;
                        retries.remove(&key);
                    }
                    AfterSession::AllowRetry => {
                        retries.insert(key, Instant::now() + RETRY_TTL);
                    }
                    AfterSession::Finish => {}
                }
            }
        }
        if sessions.is_empty() {
            console.take();
        }
        if !available {
            listener = None;
            advertised = None;
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        if listener.is_none() {
            let a = Announcement::access(
                &policy.keys.as_ref().context("no host identity")?.public,
                caps.0,
                caps.1,
                false,
            )
            .without_trust_status();
            let Ok(socket) = Endpoint::open(ip) else {
                thread::sleep(Duration::from_millis(450));
                continue;
            };
            listener = Some(Listener {
                socket,
                announcement: a,
                discovery: None,
            });
            log("host_ready", json!({}));
        }
        let bound = listener.as_mut().unwrap();
        let route = unsafe { win_route_poll(ip.into(), !sessions.is_empty()) };
        let publish = (route != 1 && caps != (false, false)).then_some(caps);
        if publish != advertised {
            bound.discovery = None;
            if let Some((password, trust)) = publish {
                bound.announcement = Announcement::access(
                    &policy.keys.as_ref().unwrap().public,
                    password,
                    trust,
                    false,
                )
                .without_trust_status();
                bound.discovery = bound.announcement.publish(&[IpAddr::V4(ip)], 47321).ok();
            }
            advertised = publish;
        }
        if route == 1 || publish.is_none() || sessions.len() >= MAX_PEERS {
            // The worker authenticates the original connected socket. Its
            // actual source is checked here AND in the desktop process.
            if let Ok((s, addr)) = bound.socket.accept() {
                if let IpAddr::V4(remote) = addr.ip() {
                    if route == 1 && scope.allows(remote) {
                        unsafe { win_route_send(s.as_raw_socket() as usize) };
                    }
                }
            } else {
                thread::sleep(Duration::from_millis(35));
            }
            continue;
        }
        let incoming = match bound.accept(&scope) {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(_) => {
                listener = None;
                advertised = None;
                continue;
            }
        };
        let remote = incoming.1;
        let Ok((link, key)) = authenticate(&policy, source, &mut limits, &retries, incoming) else {
            log("service_auth_refused", json!({}));
            continue;
        };
        let controller = Controller::new(remote, &link, key.clone());
        if !source.live()
            || sessions.iter().any(|s| s.controller.matches(&controller))
            || !source.permitted().is_ok_and(|set| set.allows(&key))
            || !mini_core::desktop::local().addresses.contains(&ip)
        {
            continue;
        }
        if console.is_none() {
            console = windows::Console::open(remote);
            if console.is_none() {
                log("console_unavailable", json!({}));
                continue;
            }
        }
        if !source.live() || !source.permitted().is_ok_and(|set| set.allows(&key)) {
            continue;
        }
        let Ok(d) = Desktop::open() else { continue };
        serial += 1;
        match Session::start(
            serial,
            controller,
            ip,
            link,
            d.list.clone(),
            desktop_state(),
            true,
        ) {
            Ok(session) => {
                retries.remove(&key);
                sessions.push(session);
            }
            Err(_) => {
                CONTROLS.lock().unwrap().remove(&serial);
                windows::remove_peer(serial);
            }
        }
    }
    for s in &sessions {
        s.control.interrupt(true);
    }
    windows::cancel_console();
    for s in sessions {
        let _ = s.worker.join();
    }
    Ok(())
}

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
                    (socket, Ipv4Addr::LOCALHOST, first),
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
