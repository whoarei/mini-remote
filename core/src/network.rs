//! Listening policy is independent of the addresses leased to an adapter.
use crate::signaling::is_device_ipv4;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Listen {
    #[default]
    All,
    Selected {
        ids: BTreeSet<String>,
    },
    // An unmappable legacy address never grants access to a new interface.
    Pending,
}

#[derive(Clone, Debug, Serialize)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub addresses: BTreeSet<Ipv4Addr>,
}

pub fn adapters() -> Vec<Adapter> {
    let mut rows = BTreeMap::new();
    for a in if_addrs::get_if_addrs().unwrap_or_default() {
        let IpAddr::V4(ip) = a.ip() else { continue };
        if !is_device_ipv4(ip) {
            continue;
        }
        #[cfg(windows)]
        let id = a.adapter_name.to_ascii_lowercase();
        #[cfg(unix)]
        let id = a.name.clone();
        if id.is_empty() {
            continue;
        }
        rows.entry(id.clone())
            .or_insert_with(|| Adapter {
                id,
                name: a.name,
                addresses: BTreeSet::new(),
            })
            .addresses
            .insert(ip);
    }
    rows.into_values().collect()
}

impl Listen {
    pub fn single(id: String) -> Self {
        Self::Selected {
            ids: BTreeSet::from([id]),
        }
    }
    pub fn migrate(ip: Ipv4Addr, rows: &[Adapter]) -> Self {
        let mut matches = rows.iter().filter(|r| r.addresses.contains(&ip));
        match (matches.next(), matches.next()) {
            (Some(r), None) => Self::single(r.id.clone()),
            _ => Self::Pending,
        }
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::All => Ok(()),
            Self::Selected { ids } => {
                ensure!(
                    (1..=64).contains(&ids.len())
                        && ids.iter().all(|s| !s.is_empty()
                            && s.len() <= 256
                            && !s.chars().any(char::is_control)),
                    "请至少选择一张有效网卡"
                );
                Ok(())
            }
            Self::Pending => anyhow::bail!("无法识别旧地址所属网卡，请重新选择"),
        }
    }
    pub fn validate_change(&self, old: &Self, rows: &[Adapter]) -> Result<()> {
        self.validate()?;
        if let Self::Selected { ids } = self {
            ensure!(
                ids.iter().all(|id| rows.iter().any(|r| &r.id == id)
                    || matches!(old, Self::Selected{ids} if ids.contains(id))),
                "网卡已变化，请刷新后重新选择"
            );
        }
        Ok(())
    }
    pub fn addresses(&self, rows: &[Adapter]) -> Vec<Ipv4Addr> {
        let mut allowed = BTreeSet::<Ipv4Addr>::new();
        let mut excluded = BTreeSet::<Ipv4Addr>::new();
        for r in rows {
            let selected = match self {
                Self::All => true,
                Self::Selected { ids } => ids.contains(&r.id),
                Self::Pending => false,
            };
            if selected {
                allowed.extend(&r.addresses)
            } else {
                excluded.extend(&r.addresses)
            }
        }
        // Binding an address shared by a selected and an excluded NIC is ambiguous.
        allowed.difference(&excluded).copied().collect()
    }
    pub fn current(&self) -> Vec<Ipv4Addr> {
        self.addresses(&adapters())
    }
}

/// The router publishes only successfully bound addresses. This is a hint
/// for discovery and route selection, never a source of additional addresses.
#[cfg(unix)]
pub fn routed_addresses() -> Option<Vec<Ipv4Addr>> {
    let dir = std::path::PathBuf::from("/run/mini-remote-login");
    #[cfg(debug_assertions)]
    let dir = std::env::var_os("MINI_REMOTE_TEST_SERVICE_DIR")
        .map(Into::into)
        .unwrap_or(dir);
    let raw = std::fs::read(dir.join("listeners.json")).ok()?;
    serde_json::from_slice(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn nic(id: &str, n: u8) -> Adapter {
        Adapter {
            id: id.into(),
            name: id.into(),
            addresses: BTreeSet::from([Ipv4Addr::new(10, 0, 0, n)]),
        }
    }
    #[test]
    fn dhcp_multiple_links_and_legacy_migration() {
        let rows = [nic("lan", 1), nic("wifi", 2), nic("vpn", 3)];
        let old = Listen::migrate(Ipv4Addr::new(10, 0, 0, 1), &rows);
        assert_eq!(old, Listen::single("lan".into()));
        assert_eq!(
            old.addresses(&[nic("lan", 7)]),
            [Ipv4Addr::new(10, 0, 0, 7)]
        );
        assert!(old.addresses(&rows[1..]).is_empty());
        let selected = Listen::Selected {
            ids: BTreeSet::from(["lan".into(), "vpn".into()]),
        };
        assert_eq!(selected.addresses(&rows).len(), 2);
        assert_eq!(selected.addresses(&rows[1..]).len(), 1);
        assert_eq!(Listen::default().addresses(&rows).len(), 3);
        assert!(Listen::Selected {
            ids: BTreeSet::new()
        }
        .validate()
        .is_err());
        assert!(Listen::single("unknown".into())
            .validate_change(&old, &rows)
            .is_err());
        let ambiguous = [nic("lan", 1), nic("wifi", 1)];
        for ip in [1, 9] {
            assert_eq!(
                Listen::migrate(Ipv4Addr::new(10, 0, 0, ip), &ambiguous),
                Listen::Pending
            );
        }
        assert!(old.addresses(&ambiguous).is_empty());
    }
}
