//! Authentication and the permitted credentials for this worker's lifetime.
use anyhow::{bail, ensure, Context, Result};
use mini_core::{
    access::*,
    host_policy::Permissions,
    pairing::{Proof, Signal},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::Read,
    net::{Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};

#[derive(Deserialize, Default)]
pub(super) struct Policy {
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
    permissions: Option<Permissions>,
}
impl Policy {
    #[cfg(windows)]
    pub fn machine(keys: Keys, permissions: Permissions) -> Result<Self> {
        permissions.validate()?;
        let allowed = permissions.allowed();
        ensure!(valid_key(&keys.public) && !allowed.is_empty());
        Ok(Self {
            keys: Some(keys),
            permissions: Some(permissions),
            allowed,
            ..Self::default()
        })
    }
    // There is no user profile and nobody to approve grants on the greeter.
    // Never deserialize ordinary desktop permissions in this mode.
    #[cfg(unix)]
    pub fn greeter() -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Login {
            password: PasswordFile,
            login_session: String,
        }
        let login: Login = serde_json::from_str(&super::input()?)
            .map_err(|_| anyhow::anyhow!("invalid login service configuration"))?;
        Ok(Self {
            keys: Some(Keys::new()?),
            password: Some(login.password),
            permissions: Some(Permissions::default()),
            locked: true,
            login_session: Some(login.login_session),
            ..Default::default()
        })
    }

    pub fn load(standby: bool, managed: bool) -> Result<Self> {
        if !managed {
            return Ok(Self::default());
        }
        let mut policy: Self = serde_json::from_str(&super::input()?)
            .map_err(|_| anyhow::anyhow!("invalid access policy"))?;
        if let Some(rules) = policy.permissions.as_ref() {
            rules.validate()?;
            ensure!(!rules.paused, "远程访问已暂停");
            policy.allowed = rules.allowed();
        }
        if !standby {
            policy.allowed.clear();
            policy.password = None;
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
            && ((method == "password" && self.password.is_some())
                || self.allowed.iter().any(|key| key == method))
    }
}

#[derive(Default)]
pub(super) struct Limits {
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
pub(super) fn method(s: &TcpStream) -> Result<u8> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut first = [0];
    ensure!(s.peek(&mut first)? == 1);
    if first[0] != b'A' {
        (&*s).read_exact(&mut first)?;
    }
    Ok(first[0])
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
            #[cfg(windows)]
            ensure!(!super::system::running(), "machine access unavailable");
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
        protocol: (bool, u8),
    ) -> Result<(Signal, String)> {
        let (identity, tag) = protocol;
        if locked {
            ensure!(
                self.unattended() && matches!(tag, PASSWORD | TRUSTED | RETRY),
                "local approval unavailable"
            );
        }
        let (link, kind) = match tag {
            tag @ (PASSWORD | PASSWORD_ENROLL) => {
                let file = self.password.as_ref().context("password disabled")?;
                limits.check(ip)?;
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
                        self.trust_decision(key, (tag == RETRY).then_some(retry))
                    })?;
                (link, key)
            }
            _ => bail!("unsupported method"),
        };
        Ok((link, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn machine_requires_a_live_grant_and_rechecks_the_retry_window() -> Result<()> {
        let peer = Keys::new()?;
        let mut permissions = Permissions::default();
        assert!(Policy::machine(Keys::new()?, permissions.clone()).is_err());
        permissions.grant(&peer.public, "Office")?;
        let mut blocked = permissions.clone();
        blocked.suspend(&peer.public);
        assert!(Policy::machine(Keys::new()?, blocked).is_err());
        let policy = Policy::machine(Keys::new()?, permissions)?;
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
