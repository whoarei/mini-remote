//! Authentication and the active desktop or service credentials.
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    access::*,
    host_policy::Permissions,
    signaling::{Proof, Signal},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::Read,
    net::{Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};

#[derive(Clone, Deserialize, Default)]
pub(super) struct Policy {
    #[cfg(unix)]
    pub relay: Option<mini_core::relay::Host>,
    #[cfg(unix)]
    pub listen: Option<mini_core::network::Listen>,
    #[serde(default)]
    pub scope: mini_core::signaling::direct::ControlScope,
    // Exact administrator-approved methods for this login session.
    pub locked_methods: Option<Vec<String>>,
    #[serde(skip)]
    pub(super) legacy: bool,
    #[cfg(windows)]
    #[serde(skip)]
    pub(super) interactive: bool,
    pub keys: Option<Keys>,
    pub password: Option<PasswordFile>,
    #[serde(default)]
    pub allowed: Vec<String>,
    #[cfg(unix)]
    #[serde(default)]
    pub locked: bool,
    #[cfg(unix)]
    pub login_session: Option<String>,
    pub retry: Option<String>,
    pub retry_ms: Option<u64>,
    // New GUI launches supply permissions. Standalone lab processes may
    // still send the old list of keys.
    pub(super) permissions: Option<Permissions>,
}
impl Policy {
    pub fn refresh(&mut self, update: mini_core::host_policy::DesktopUpdate) -> Result<()> {
        ensure!(
            self.managed_grants() && self.keys.as_ref().is_some_and(|k| k.public == update.host)
        );
        update.permissions.validate()?;
        ensure!(!update.permissions.paused);
        self.allowed = update.permissions.allowed();
        self.permissions = Some(update.permissions);
        self.password = update.password;
        self.locked_methods = update.locked_methods;
        self.retry = None;
        self.retry_ms = None;
        Ok(())
    }

    #[cfg(windows)]
    pub fn machine(
        keys: Keys,
        permissions: Permissions,
        password: Option<PasswordFile>,
    ) -> Result<Self> {
        permissions.validate()?;
        let allowed = permissions.allowed();
        ensure!(valid_key(&keys.public) && !permissions.paused);
        ensure!(password.is_some() || !allowed.is_empty());
        Ok(Self {
            keys: Some(keys),
            permissions: Some(permissions),
            password,
            allowed,
            ..Self::default()
        })
    }
    // Legacy LightDM credentials cannot inherit a user's device grants.
    // A new service receives only an explicit, administrator-approved subset.
    #[cfg(unix)]
    pub fn greeter() -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Login {
            relay: Option<mini_core::relay::Host>,
            password: Option<PasswordFile>,
            keys: Option<Keys>,
            identity: Option<serde_json::Value>,
            #[serde(default)]
            permissions: Permissions,
            scope: Option<mini_core::signaling::direct::ControlScope>,
            login_session: String,
            listen: Option<mini_core::network::Listen>,
        }
        let login: Login = serde_json::from_str(&super::input()?)
            .map_err(|_| anyhow::anyhow!("invalid login service configuration"))?;
        login.permissions.validate()?;
        if let Some(listen) = &login.listen {
            listen.validate()?;
        }
        let allowed = login.permissions.allowed();
        let legacy = login.keys.is_none();
        let keys = match (login.keys, login.identity) {
            (Some(keys), Some(identity)) => {
                ensure!(valid_key(&keys.public));
                mini_core::identity::use_service_snapshot(identity)?;
                keys
            }
            (None, None) if allowed.is_empty() => Keys::new()?,
            _ => bail!("missing service identity"),
        };
        let scope = if legacy {
            mini_core::signaling::direct::ControlScope(Some(Default::default()))
        } else {
            login.scope.unwrap_or_default()
        };
        scope.validate()?;
        ensure!(login.relay.is_none() || (!legacy && scope.0.is_none()));
        ensure!(!login.permissions.paused && (login.password.is_some() || !allowed.is_empty()));
        Ok(Self {
            legacy,
            relay: login.relay,
            listen: login.listen,
            scope,
            allowed,
            keys: Some(keys),
            password: login.password,
            permissions: Some(login.permissions),
            locked: true,
            login_session: Some(login.login_session),
            ..Default::default()
        })
    }

    pub fn load() -> Result<Self> {
        let mut policy: Self = serde_json::from_str(&super::input()?)
            .map_err(|_| anyhow::anyhow!("invalid access policy"))?;
        policy.scope.validate()?;
        #[cfg(unix)]
        ensure!(
            policy.relay.is_none() || policy.scope.0.is_none(),
            "限制来源时不能使用中继"
        );
        #[cfg(unix)]
        if let Some(listen) = &policy.listen {
            listen.validate()?;
        }
        if let Some(rules) = policy.permissions.as_ref() {
            rules.validate()?;
            ensure!(!rules.paused, "远程访问已暂停");
            policy.allowed = rules.allowed();
        }
        if policy
            .retry
            .as_ref()
            .is_some_and(|key| !policy.allowed.contains(key))
        {
            policy.retry = None;
        }
        Ok(policy)
    }

    pub fn legacy_greeter(&self) -> bool {
        self.legacy
    }
    pub fn managed_grants(&self) -> bool {
        self.permissions.is_some()
    }

    pub fn unattended(&self) -> bool {
        self.managed_grants()
            && self.keys.is_some()
            && (self.password.is_some() || !self.allowed.is_empty())
    }

    pub fn allows_locked_method(&self, method: &str) -> bool {
        self.unattended()
            && self
                .locked_methods
                .as_ref()
                .is_none_or(|keys| keys.iter().any(|k| k == method))
            && ((method == "password" && self.password.is_some())
                || self.allowed.iter().any(|key| key == method))
    }
}

#[derive(Default)]
pub(super) struct Limits {
    // The relay has no trustworthy per-viewer source IP. All viewers share
    // one failure budget, independent of direct connections on the same IP.
    sources: HashMap<Option<Ipv4Addr>, (Instant, u32)>,
    global: Option<(Instant, u32)>,
}
impl Limits {
    fn check(&mut self, ip: Option<Ipv4Addr>) -> Result<()> {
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
pub(super) fn method(s: &TcpStream) -> Result<u8> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut first = [0];
    (&*s).read_exact(&mut first)?;
    Ok(first[0])
}

/// The socket's local origin selects this policy, never a client-controlled
/// byte. Relayed access always requires a signed device identity and may
/// neither request enrollment nor use a one-shot control or watch ticket.
pub(super) struct Protocol {
    pub identity: bool,
    pub tag: u8,
    pub relayed: bool,
}
impl Protocol {
    pub fn read(s: &TcpStream, first: u8, relayed: bool) -> Result<Self> {
        let identity = first == b'I';
        let tag = if identity { method(s)? } else { first };
        ensure!(!relayed || (identity && matches!(tag, PASSWORD | TRUSTED | RETRY)));
        Ok(Self {
            identity,
            tag,
            relayed,
        })
    }
}

impl Policy {
    fn trust_decision(
        &self,
        key: &str,
        retry: Option<&HashMap<String, Instant>>,
    ) -> Result<Option<TrustDenied>> {
        if !self.allowed.iter().any(|k| k == key) {
            // A desktop-only grant may still exist. Never cause a client to
            // forget it merely because it wasn't approved for this machine.
            #[cfg(unix)]
            ensure!(!self.locked, "desktop grant unavailable");
            #[cfg(windows)]
            ensure!(
                self.interactive || !super::system::running(),
                "machine access unavailable"
            );
            // An old launcher supplies only a filtered list, which cannot
            // distinguish a suspended device from one that was removed.
            let rules = self.permissions.as_ref().context("trust unavailable")?;
            return Ok(Some(if rules.devices.contains_key(key) {
                TrustDenied::Paused
            } else {
                TrustDenied::Removed
            }));
        }
        if let Some(windows) = retry {
            ensure!(
                windows
                    .get(key)
                    .is_some_and(|deadline| Instant::now() < *deadline),
                "retry disabled"
            );
        }
        Ok(None)
    }

    pub fn granted(&mut self, key: &str, name: &str) -> Result<()> {
        if let Some(rules) = self.permissions.as_mut() {
            rules.grant(key, name)?;
            if !self.allowed.iter().any(|k| k == key) {
                self.allowed.push(key.to_owned());
            }
        }
        Ok(())
    }

    pub fn authenticate(
        &self,
        s: TcpStream,
        ip: Ipv4Addr,
        limits: &mut Limits,
        retry: &HashMap<String, Instant>,
        locked: bool,
        protocol: Protocol,
    ) -> Result<(Signal, String)> {
        let Protocol {
            identity,
            tag,
            relayed,
        } = protocol;
        if locked {
            ensure!(
                self.unattended() && matches!(tag, PASSWORD | TRUSTED | RETRY),
                "local approval unavailable"
            );
        }
        let (link, kind) = match tag {
            tag @ (PASSWORD | PASSWORD_ENROLL) => {
                ensure!(
                    !locked || self.allows_locked_method("password"),
                    "password unavailable"
                );
                let file = self.password.as_ref().context("password disabled")?;
                limits.check((!relayed).then_some(ip))?;
                if tag == PASSWORD_ENROLL {
                    ensure!(self.keys.is_some(), "trust disabled");
                    (
                        file.authenticate(s, true, identity.then(|| Proof::control(tag, "")))?,
                        "bind_password".to_owned(),
                    )
                } else {
                    (
                        file.authenticate(s, false, identity.then(|| Proof::control(tag, "")))?,
                        "password".to_owned(),
                    )
                }
            }
            tag @ (TRUSTED | RETRY) => {
                let (link, key) = self
                    .keys
                    .as_ref()
                    .context("trust disabled")?
                    .accept_device(s, tag == RETRY, identity, |key| {
                        ensure!(
                            !locked || self.allows_locked_method(key),
                            "machine grant unavailable"
                        );
                        self.trust_decision(key, (tag == RETRY).then_some(retry))
                    })?;
                (link, key)
            }
            _ => bail!("unsupported method"),
        };
        if relayed && tag == PASSWORD {
            // Do not exponentially delay unrelated successful logins. The
            // service-wide cap still counts every password attempt.
            limits.sources.remove(&None);
        }
        Ok((if relayed { link.via_relay()? } else { link }, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_identified_password_and_existing_grants_can_enter_from_relay() -> Result<()> {
        use std::io::Write;
        use std::net::TcpListener;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let mut client = TcpStream::connect(listener.local_addr()?)?;
        let (socket, _) = listener.accept()?;
        for tag in [PASSWORD, TRUSTED, RETRY, PASSWORD_ENROLL, b'?', b'X'] {
            assert!(Protocol::read(&socket, tag, true).is_err());
            client.write_all(&[tag])?;
            assert_eq!(
                Protocol::read(&socket, b'I', true).is_ok(),
                matches!(tag, PASSWORD | TRUSTED | RETRY)
            );
        }
        let mut limits = Limits::default();
        limits.check(None)?;
        assert!(limits.check(None).is_err());
        limits.check(Some(Ipv4Addr::LOCALHOST))?;
        assert!(limits.check(Some(Ipv4Addr::LOCALHOST)).is_err());
        Ok(())
    }
    #[cfg(windows)]
    #[test]
    fn machine_requires_a_live_grant_and_rechecks_the_retry_window() -> Result<()> {
        let peer = Keys::new()?;
        let mut permissions = Permissions::default();
        assert!(Policy::machine(Keys::new()?, permissions.clone(), None).is_err());
        permissions.grant(&peer.public, "Office")?;
        let mut blocked = permissions.clone();
        blocked.suspend(&peer.public);
        assert!(Policy::machine(Keys::new()?, blocked, None).is_err());
        let policy = Policy::machine(Keys::new()?, permissions, None)?;
        assert!(policy.password.is_none() && !policy.allows_locked_method("password"));
        assert!(policy.allows_locked_method(&peer.public));
        assert!(policy
            .trust_decision(&peer.public, Some(&HashMap::new()))
            .is_err());
        let tickets =
            HashMap::from([(peer.public.clone(), Instant::now() + Duration::from_secs(5))]);
        assert_eq!(policy.trust_decision(&peer.public, Some(&tickets))?, None);
        Ok(())
    }

    #[test]
    fn lock_allows_only_selected_methods_even_when_desktop_allows_more() -> Result<()> {
        let a = Keys::new()?.public;
        let b = Keys::new()?.public;
        let mut policy = Policy {
            keys: Some(Keys::new()?),
            password: Some(PasswordFile::register("demo-test")?),
            permissions: Some(Permissions::default()),
            allowed: vec![a.clone(), b.clone()],
            locked_methods: Some(vec![a.clone()]),
            ..Default::default()
        };
        assert!(policy.allows_locked_method(&a));
        assert!(!policy.allows_locked_method(&b));
        assert!(!policy.allows_locked_method("password"));
        policy.locked_methods = Some(vec!["password".to_string()]);
        assert!(policy.allows_locked_method("password"));
        assert!(!policy.allows_locked_method(&a));
        policy.password = None;
        assert!(!policy.allows_locked_method("password"));
        assert!(!policy.allows_locked_method("request"));
        Ok(())
    }

    #[test]
    fn only_this_grant_matters_and_expired_retries_do_not_revoke() -> Result<()> {
        let a = "ab".repeat(32);
        let b = "cd".repeat(32);
        let mut policy = Policy {
            permissions: Some(Permissions::default()),
            ..Default::default()
        };
        policy.granted(&a, "A")?;
        policy.granted(&b, "B")?;
        policy.allowed.retain(|key| key != &a);
        assert_eq!(policy.trust_decision(&a, None)?, Some(TrustDenied::Paused));
        policy.permissions.as_mut().unwrap().devices.remove(&a);
        assert_eq!(policy.trust_decision(&a, None)?, Some(TrustDenied::Removed));
        assert_eq!(policy.trust_decision(&b, None)?, None);
        assert!(policy.trust_decision(&b, Some(&HashMap::new())).is_err());
        policy.granted(&a, "A")?;
        assert_eq!(policy.trust_decision(&a, None)?, None);
        Ok(())
    }
}
