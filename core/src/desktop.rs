//! Local UI capabilities. Never advertise these as remote access permissions.
use crate::signaling::{direct, is_device_ipv4, Device};
use anyhow::{Context, Result};
use std::{net::Ipv4Addr, path::PathBuf, time::Duration};

pub fn config_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "android")]
    let dir = Some(crate::storage::android::root()?);
    #[cfg(all(unix, not(target_os = "android")))]
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    Ok(dir
        .filter(|p| p.is_absolute())
        .context("找不到用户配置目录")?
        .join("mini-remote"))
}

#[derive(serde::Serialize)]
pub struct DesktopInfo {
    pub name: String,
    pub hostname: String,
    pub addresses: Vec<Ipv4Addr>,
    pub controller: bool,
    pub host: bool,
}

pub fn local() -> DesktopInfo {
    let mut addresses: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if is_device_ipv4(ip) => Some(ip),
            _ => None,
        })
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    let hostname = crate::device_name::hostname();
    DesktopInfo {
        name: crate::device_name::custom().unwrap_or_else(|| hostname.clone()),
        hostname,
        addresses,
        controller: cfg!(any(windows, target_os = "linux", target_os = "android")),
        host: cfg!(any(windows, target_os = "linux")),
    }
}

/// Both shells list peers only, even when advertising access locally.
pub fn nearby() -> Result<Vec<Device>> {
    nearby_with_hints(&[])
}

/// A filled-in LAN address can still answer when Wi-Fi filters multicast.
/// This never stores a direct peer or grants access to it.
pub fn nearby_with_hints(hints: &[Ipv4Addr]) -> Result<Vec<Device>> {
    Ok(primary_devices(nearby_endpoints(hints)?))
}

fn primary_devices(mut devices: Vec<Device>) -> Vec<Device> {
    let mut seen = std::collections::BTreeSet::new();
    devices.retain(|d| d.id.as_ref().is_none_or(|id| seen.insert(id.clone())));
    devices.sort_by_key(|d| d.ip);
    devices
}

/// Desktop pickers need all addresses, including their individual capabilities.
/// The first result for a given control ID is the default for new connections.
pub fn nearby_endpoints(hints: &[Ipv4Addr]) -> Result<Vec<Device>> {
    let mut devices = direct::peers(Duration::from_millis(1800), hints)?;
    #[cfg(unix)]
    for device in &mut devices {
        if let Some(id) = &device.id {
            device.trust_paused =
                crate::storage::binding::Binding::load(id).is_ok_and(|b| b.paused);
        }
    }
    let _ = crate::identity::hints(&mut devices);
    rank_endpoints(&mut devices);
    Ok(devices)
}

fn rank_endpoints(devices: &mut Vec<Device>) {
    // Private IPv4 is only a tie-breaker. Never infer reachability or trust
    // from the subnet, and never combine capabilities from different IPs.
    devices.sort_by_key(|d| {
        (
            d.control_reachable == Some(false),
            d.control_reachable != Some(true),
            d.chat_reachable != Some(true),
            d.expected.is_none(),
            !d.ip.is_private(),
            d.ip,
        )
    });
    let mut seen = std::collections::BTreeSet::new();
    devices.retain(|d| {
        d.id.as_ref()
            .is_none_or(|id| seen.insert((id.clone(), d.ip)))
    });
}

#[cfg(test)]
#[test]
fn multi_adapter_discovery_prefers_reachable_control_without_merging_by_name() {
    let device = |id: Option<&str>, n, reachable| Device {
        probe: true,
        control_reachable: Some(reachable),
        chat_reachable: None,
        identity: false,
        expected: None,
        ip: Ipv4Addr::new(10, 0, 0, n),
        idle: id.is_none(),
        enroll_v2: false,
        utf8_name: true,
        id: id.map(str::to_owned),
        password: true,
        trusted: false,
        trust_status: false,
        trust_paused: false,
        name: Some("same".to_owned()),
        os: None,
    };
    let mut rows = vec![
        device(Some("a"), 1, false),
        device(Some("a"), 2, true),
        device(Some("b"), 3, true),
        device(None, 4, true),
        device(None, 5, true),
    ];
    rows.push(rows[1].clone());
    rank_endpoints(&mut rows);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].ip, Ipv4Addr::new(10, 0, 0, 2));
    assert_eq!(rows[4].control_reachable, Some(false));
    let primary = primary_devices(rows);
    assert_eq!(primary.len(), 4);
    assert_eq!(primary[0].ip, Ipv4Addr::new(10, 0, 0, 2));

    let mut lan = device(Some("a"), 1, true);
    lan.ip = Ipv4Addr::new(172, 16, 0, 42);
    let mut vpn = device(Some("a"), 2, true);
    vpn.ip = Ipv4Addr::new(100, 64, 0, 42);
    let mut addresses = vec![vpn.clone(), lan.clone()];
    rank_endpoints(&mut addresses);
    assert_eq!(addresses, [lan.clone(), vpn.clone()]);
    lan.control_reachable = Some(false);
    let mut addresses = vec![lan.clone(), vpn.clone()];
    rank_endpoints(&mut addresses);
    assert_eq!(addresses, [vpn, lan]);
}
