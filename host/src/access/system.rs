//! Machine access is a separate listener. No stdin, invitations, password,
// clipboard or approval UI. Only one operator can see a sign-in at a time.
use super::*;
use crate::{windows, Desktop};
use mini_core::host_policy::Permissions;
use std::collections::BTreeSet;

static RUNNING: AtomicBool = AtomicBool::new(false);
pub(crate) fn running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub trait PolicySource {
    fn live(&self) -> bool;
    fn permitted(&self) -> Result<BTreeSet<String>>;
    fn suspend(&self, key: &str) -> Result<()>;
    fn yielding(&self) -> bool;
}

pub fn run(
    ip: Ipv4Addr,
    keys: Keys,
    grants: Permissions,
    source: &impl PolicySource,
) -> Result<()> {
    ensure!(!RUNNING.swap(true, Ordering::AcqRel));
    let policy = Policy::machine(keys, grants)?;
    let mut retries = HashMap::<String, Instant>::new();
    let mut limits = Limits::default();
    let mut listener = None;
    let mut last_check = Instant::now();
    let mut available = false;
    let mut serial = 0;
    while source.live() {
        if last_check.elapsed() > Duration::from_secs(2) || !available {
            available = mini_core::desktop::local().addresses.contains(&ip) && local_peer(ip);
            last_check = Instant::now();
        }
        let allowed = source.permitted().unwrap_or_default();
        if !available
            || source.yielding()
            || !policy.allowed.iter().any(|key| allowed.contains(key))
        {
            listener = None;
            retries.clear();
            thread::sleep(Duration::from_millis(if available { 100 } else { 1000 }));
            continue;
        }
        if listener.is_none() {
            match Listener::open(ip, &policy, false, true, 0, true) {
                Ok(socket) => listener = Some(socket),
                Err(_) => {
                    thread::sleep(Duration::from_millis(450));
                    continue;
                }
            }
        }
        let socket = listener.as_ref().unwrap();
        let incoming = match socket.accept() {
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
        let (s, remote) = incoming;
        let auth = (|| -> Result<_> {
            let first = method(&s)?;
            let identity = first == b'I';
            let tag = if identity { method(&s)? } else { first };
            ensure!(matches!(tag, TRUSTED | RETRY));
            let (mut link, key) =
                policy.authenticate(s, remote, &mut limits, &retries, true, (identity, tag))?;
            ensure!(policy.allowed.contains(&key) && source.permitted()?.contains(&key));
            let host = &policy
                .keys
                .as_ref()
                .context("missing host identity")?
                .public;
            link.bind_identity(host, &key, false)?;
            Ok((link, key))
        })();
        let Ok((link, key)) = auth else {
            log("service_auth_refused", json!({}));
            thread::sleep(Duration::from_millis(250));
            continue;
        };
        if !source.live()
            || source.yielding()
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
        if !source.live() || !source.permitted().is_ok_and(|set| set.contains(&key)) {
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
                || !source.permitted().is_ok_and(|set| set.contains(&key))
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
