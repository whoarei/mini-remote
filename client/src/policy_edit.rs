use mini_core::host_policy::{DeviceAction, DeviceEdit};
use serde::Deserialize;
use std::net::Ipv4Addr;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Save {
        ip: Ipv4Addr,
        enabled: bool,
        trust: Option<bool>,
        #[serde(default)]
        edits: Vec<DeviceEdit>,
        password: String,
    },
    Device {
        id: String,
        action: DeviceAction,
    },
    Reset,
}
