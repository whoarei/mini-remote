//! Local UI capabilities. Never advertise these as remote access permissions.
use crate::pairing::{scan, Device};
use anyhow::{Context, Result};
use std::{net::Ipv4Addr, path::PathBuf, time::Duration};

pub fn config_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(unix)]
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
            std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() => Some(ip),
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
    #[cfg(unix)]
    for device in &mut devices {
        if let Some(id) = &device.id {
            device.trust_paused =
                crate::storage::binding::Binding::load(id).is_ok_and(|b| b.paused);
        }
    }
    let _ = crate::identity::hints(&mut devices);
    Ok(devices)
}
