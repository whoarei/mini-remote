//! Inbound desktop permissions. The shells store credentials in their own
//! protected formats and pass this non-secret subset to the same worker.
use crate::access::{valid_device_name, valid_key, Approval};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub const MAX_PEERS: usize = 16;
pub const INVITATION_TTL: Duration = Duration::from_secs(120);
pub const APPROVAL_TTL: Duration = Duration::from_secs(45);
pub const COMMIT_TTL: Duration = Duration::from_secs(5);
pub const RETRY_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Control,
    Enrollment,
    LegacyEnrollment,
}

impl RequestKind {
    pub fn from_method(method: &str) -> Result<Self> {
        match method {
            "once" => Ok(Self::Control),
            "bind" => Ok(Self::LegacyEnrollment),
            "bind_code" | "bind_password" => Ok(Self::Enrollment),
            _ => anyhow::bail!("unknown approval type"),
        }
    }

    pub fn approve(self, decision: Approval) -> Result<Approval> {
        match (self, decision) {
            (Self::Control, Approval::Trust) | (Self::LegacyEnrollment, Approval::Once) => {
                anyhow::bail!("unsupported decision")
            }
            _ => Ok(decision),
        }
    }
}

/// An interrupted negotiation has never controlled the desktop. Only a
/// previously connected, still authorized peer qualifies for a short retry.
#[derive(Debug, PartialEq, Eq)]
pub enum AfterSession {
    Finish,
    Suspend,
    AllowRetry,
}

pub fn after_session(
    method: &str,
    allowed: &[String],
    disconnected: bool,
    connected: bool,
    failed: bool,
) -> AfterSession {
    if disconnected && valid_key(method) {
        AfterSession::Suspend
    } else if failed && connected && allowed.iter().any(|key| key == method) {
        AfterSession::AllowRetry
    } else {
        AfterSession::Finish
    }
}

/// Keep numeric IDs exact across the WebView bridge and distinct after restart.
pub fn request_seed() -> u64 {
    rand::random::<u64>() & ((1 << 48) - 1)
}

pub fn fingerprint(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))[..16].to_owned()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub confirm: bool,
    pub trust: bool,
    pub paused: bool,
    pub devices: BTreeMap<String, String>,
    pub blocked: BTreeSet<String>,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            confirm: true,
            trust: false,
            paused: false,
            devices: BTreeMap::new(),
            blocked: BTreeSet::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceAction {
    Pause,
    Resume,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceEdit {
    pub id: String,
    pub action: DeviceAction,
}

impl Permissions {
    pub fn allowed(&self) -> Vec<String> {
        if self.paused || !self.trust {
            return Vec::new();
        }
        self.devices
            .keys()
            .filter(|key| valid_key(key) && !self.blocked.contains(*key))
            .cloned()
            .collect()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.devices.keys().all(|key| valid_key(key)),
            "invalid grant"
        );
        ensure!(
            self.blocked.iter().all(|key| valid_key(key)),
            "invalid suspension"
        );
        Ok(())
    }

    /// Adding one explicitly approved peer cannot restore any other grant.
    pub fn grant(&mut self, key: &str, name: &str) -> Result<()> {
        ensure!(!self.paused && valid_key(key) && valid_device_name(name));
        if !self.trust {
            self.blocked.extend(self.devices.keys().cloned());
        }
        self.trust = true;
        self.blocked.remove(key);
        self.devices.insert(key.to_owned(), name.to_owned());
        Ok(())
    }

    pub fn edit(&mut self, id: &str, action: DeviceAction) -> Result<()> {
        let mut matches = self.devices.keys().filter(|key| fingerprint(key) == id);
        let key = matches
            .next()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown device"))?;
        ensure!(matches.next().is_none(), "ambiguous device");
        match action {
            DeviceAction::Remove => {
                self.devices.remove(&key);
                self.blocked.remove(&key);
            }
            DeviceAction::Pause => {
                self.blocked.insert(key);
            }
            DeviceAction::Resume => {
                self.blocked.remove(&key);
            }
        }
        Ok(())
    }

    pub fn edited(mut self, changes: Vec<DeviceEdit>) -> Result<Self> {
        for change in changes {
            self.edit(&change.id, change.action)?;
        }
        Ok(self)
    }

    pub fn suspend(&mut self, key: &str) -> bool {
        self.devices.contains_key(key) && self.blocked.insert(key.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrollment_needs_explicit_persistent_consent() {
        assert!(RequestKind::Control.approve(Approval::Trust).is_err());
        assert!(RequestKind::LegacyEnrollment
            .approve(Approval::Once)
            .is_err());
        assert!(RequestKind::from_method("unknown").is_err());
        for method in ["bind_code", "bind_password"] {
            let kind = RequestKind::from_method(method).unwrap();
            for grant in [Approval::Once, Approval::Trust] {
                assert_eq!(kind.approve(grant).unwrap(), grant);
            }
        }
    }

    #[test]
    fn disconnect_and_failure_have_different_effects() {
        use AfterSession::*;
        let key = "cd".repeat(32);
        let allowed = std::slice::from_ref(&key);
        assert_eq!(after_session(&key, allowed, false, true, true), AllowRetry);
        assert_eq!(after_session(&key, allowed, false, false, true), Finish);
        assert_eq!(after_session(&key, allowed, true, true, true), Suspend);
        assert_eq!(after_session(&key, allowed, false, true, false), Finish);
        assert_eq!(after_session(&key, &[], false, true, true), Finish);
        for method in ["code", "password", "watch"] {
            assert_eq!(after_session(method, allowed, true, true, true), Finish);
        }
    }

    #[test]
    fn explicit_grant_never_restores_disabled_devices() -> Result<()> {
        let a = "ab".repeat(32);
        let b = "ef".repeat(32);
        let mut p: Permissions = serde_json::from_str("{}")?;
        assert!(p.confirm && p.allowed().is_empty());
        p.grant(&a, "A")?;
        p.trust = false;
        p.grant(&b, "B")?;
        assert_eq!(p.allowed(), vec![b.clone()]);
        assert!(p.suspend(&b));
        assert!(!p.suspend(&b));
        assert!(p.allowed().is_empty());
        p.edit(&fingerprint(&a), DeviceAction::Resume)?;
        assert_eq!(p.allowed(), vec![a.clone()]);
        p.paused = true;
        assert!(p.allowed().is_empty());
        assert!(p.grant(&b, "B").is_err());
        p.edit(&fingerprint(&a), DeviceAction::Remove)?;
        assert!(p.edit(&fingerprint(&a), DeviceAction::Resume).is_err());
        Ok(())
    }
}
