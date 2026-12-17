//! Local UI capabilities. Never advertise these as remote access permissions.
use crate::pairing::{scan, Device};
use anyhow::Result;
use std::{net::Ipv4Addr, time::Duration};

#[derive(serde::Serialize)]
pub struct DesktopInfo {
    pub name: String,
    pub addresses: Vec<Ipv4Addr>,
    pub controller: bool,
    pub host: bool,
}

pub fn local() -> DesktopInfo {
    let mut addresses: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() => Some(ip),
            _ => None,
        })
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(not(windows))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    DesktopInfo {
        name: name.trim().to_owned(),
        addresses,
        controller: cfg!(any(windows, target_os = "linux")),
        host: cfg!(any(windows, target_os = "linux")),
    }
}

/// Both shells list peers only, even when advertising an invitation locally.
pub fn nearby() -> Result<Vec<Device>> {
    let mut devices = scan(47321, Duration::from_millis(1800))
        .inspect_err(|e| crate::telemetry::failure("discovery_failed", e))?;
    let addresses = local().addresses;
    devices.retain(|d| !addresses.contains(&d.ip));
    Ok(devices)
}
