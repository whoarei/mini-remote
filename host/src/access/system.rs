//! Machine access is a separate listener. No stdin, enrollment,
// clipboard or approval UI. Only one operator can see a sign-in at a time.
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
    fn yielding(&self) -> bool;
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
) -> Result<()> {
    ensure!(!RUNNING.swap(true, Ordering::AcqRel));
    let policy = Policy::machine(keys, grants, password)?;
    let mut retries = HashMap::<String, Instant>::new();
    let mut limits = Limits::default();
    let mut listener = None;
    let mut advertised = (false, false);
    let mut last_check = Instant::now();
    let mut available = false;
    let mut serial = 0;
    while source.live() {
        if last_check.elapsed() > Duration::from_secs(2) || !available {
            available = mini_core::desktop::local().addresses.contains(&ip) && local_peer(ip);
            last_check = Instant::now();
        }
        let allowed = source.permitted().unwrap_or_default();
        let capabilities = allowed.capabilities(&policy);
        if capabilities != advertised {
            listener = None;
            advertised = capabilities;
        }
        retries.retain(|key, until| allowed.devices.contains(key) && *until > Instant::now());
        if !available || source.yielding() || capabilities == (false, false) {
            listener = None;
            retries.clear();
            thread::sleep(Duration::from_millis(if available { 100 } else { 1000 }));
            continue;
        }
        if listener.is_none() {
            let announcement = Announcement::access(
                &policy
                    .keys
                    .as_ref()
                    .context("missing host identity")?
                    .public,
                capabilities.0,
                capabilities.1,
                false,
            )
            .without_trust_status();
            match Listener::bind(ip, announcement, true) {
                Ok(socket) => listener = Some(socket),
                Err(_) => {
                    thread::sleep(Duration::from_millis(450));
                    continue;
                }
            }
        }
        let socket = listener.as_ref().unwrap();
        let incoming = match socket.accept(false) {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                thread::sleep(Duration::from_millis(75));
                continue;
            }
            Err(_) => {
                listener = None;
                continue;
            }
        };
        let remote = incoming.1;
        let auth = authenticate(&policy, source, &mut limits, &retries, incoming);
        let Ok((link, key)) = auth else {
            log("service_auth_refused", json!({}));
            thread::sleep(Duration::from_millis(250));
            continue;
        };
        if !source.live()
            || source.yielding()
            || !source.permitted().is_ok_and(|set| set.allows(&key))
            || !mini_core::desktop::local().addresses.contains(&ip)
        {
            continue;
        }
        // The console agent is contacted only after mutual authentication.
        // Re-enumerate monitors on each connection, never reuse an old frame.
        let Some(_lease) = windows::Console::open(remote) else {
            log("console_unavailable", json!({}));
            continue;
        };
        if !source.live() || !source.permitted().is_ok_and(|set| set.allows(&key)) {
            continue;
        }
        let Ok(d) = Desktop::open() else { continue };
        serial += 1;
        let controller = Controller::new(remote, &link, key.clone());
        let session = match Session::start(
            serial,
            controller,
            ip,
            link,
            d.list.clone(),
            desktop_state(),
        ) {
            Ok(session) => session,
            Err(_) => {
                CONTROLS.lock().unwrap().remove(&serial);
                continue;
            }
        };
        retries.remove(&key);
        // Keep the socket reserved while this operator controls the desktop.
        // A transition interrupts the old transport before a new one can start.
        while !session.worker.is_finished() {
            if windows::locally_stopped() {
                session.control.interrupt(true);
            }
            if !source.live()
                || !windows::available()
                || !source.permitted().is_ok_and(|set| set.allows(&key))
                || !mini_core::desktop::local().addresses.contains(&ip)
            {
                session.control.interrupt(false);
                windows::cancel_console();
                break;
            }
            thread::sleep(Duration::from_millis(180));
        }
        let failed = !matches!(session.worker.join(), Ok(Ok(())));
        CONTROLS.lock().unwrap().remove(&serial);
        let manual =
            session.control.cancelled.load(Ordering::Acquire) || windows::locally_stopped();
        match after_session(
            &key,
            &policy.allowed,
            manual,
            session.control.connected.load(Ordering::Acquire),
            failed,
        ) {
            AfterSession::Suspend => source.suspend(&key)?,
            AfterSession::AllowRetry => {
                retries.insert(key, Instant::now() + RETRY_TTL);
            }
            AfterSession::Finish => {}
        }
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
        fn yielding(&self) -> bool {
            false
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
