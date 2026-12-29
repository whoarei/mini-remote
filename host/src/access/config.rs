//! Unix helper actions. Credentials only cross anonymous pipes.
use super::input;
use anyhow::{bail, Result};
use mini_core::{
    access::{Keys, PasswordFile},
    host_policy::{DeviceAction, DeviceEdit, Permissions},
    signaling::{direct, Presence},
};
use serde::Deserialize;
use serde_json::json;
use std::{io, sync::Arc};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Edit {
    Grant { key: String, name: String },
    Device { id: String, action: DeviceAction },
    Batch { edits: Vec<DeviceEdit> },
    Suspend { keys: Vec<String> },
}

fn edit_permissions() -> Result<()> {
    let (mut permissions, edit): (Permissions, Edit) = serde_json::from_str(&input()?)?;
    permissions.validate()?;
    match edit {
        Edit::Grant { key, name } => permissions.grant(&key, &name)?,
        Edit::Device { id, action } => permissions.edit(&id, action)?,
        Edit::Batch { edits } => permissions = permissions.edited(edits)?,
        Edit::Suspend { keys } => {
            for key in keys {
                permissions.suspend(&key);
            }
        }
    }
    println!("{}", serde_json::to_string(&permissions)?);
    Ok(())
}

pub fn configure(action: &str) -> Result<()> {
    match action {
        "--validate-service" => {
            let raw: serde_json::Value = serde_json::from_str(&input()?)?;
            let keys: Keys = serde_json::from_value(raw["keys"].clone())?;
            let rules: Permissions = serde_json::from_value(raw["permissions"].clone())?;
            let _password: Option<PasswordFile> = serde_json::from_value(raw["password"].clone())?;
            let scope: direct::ControlScope = serde_json::from_value(raw["scope"].clone())?;
            let relay: Option<mini_core::relay::Host> =
                serde_json::from_value(raw["relay"].clone())?;
            rules.validate()?;
            scope.validate()?;
            anyhow::ensure!(relay.is_none() || scope.0.is_none());
            anyhow::ensure!(
                mini_core::access::valid_key(&keys.public)
                    && !rules.paused
                    && rules.devices.len() <= 64
                    && rules.devices.len() == rules.allowed().len()
            );
            mini_core::identity::use_service_snapshot(raw["identity"].clone())?;
        }
        "--relay-invite" | "--relay-qr" => {
            let (host, binding): (mini_core::relay::Host, String) =
                serde_json::from_str(&input()?)?;
            let invite = if action == "--relay-qr" {
                mini_core::relay::invitation_qr(&host, &binding)?
            } else {
                mini_core::relay::invitation(&host, &binding)?
            };
            println!("{}", json!(invite));
        }
        "--relay-status" => {
            let host: mini_core::relay::Host = serde_json::from_str(&input()?)?;
            println!("{}", host.online()?);
        }
        "--storage" => {
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            println!(
                "{}",
                mini_core::storage::request(serde_json::from_str(&line)?)?
            );
        }
        "--diagnostics" => {
            let state = serde_json::from_str(&input()?)?;
            println!("{}", mini_core::diagnostics::report(state));
        }
        "--permissions" => edit_permissions()?,
        "--conversation" => {
            let hub = Arc::new(mini_core::chat::Hub::default());
            let output: Arc<dyn Fn(serde_json::Value) + Send + Sync> =
                Arc::new(|e| println!("{e}"));
            let mut request = json!({"op":"listen","on":true});
            let mut retrying = false;
            loop {
                let listening = request["op"] == "listen";
                let dial = request["op"] == "connect";
                let adding = request["op"] == "direct_add";
                let ip = request["ip"].clone();
                let message = (request["sid"].clone(), request["id"].clone());
                if hub.command(request, output.clone()).is_err() {
                    if listening {
                        retrying = true;
                        output(json!({"t":"listen_failed"}));
                    } else if dial {
                        output(json!({"t":"closed","sid":"","ip":ip,"out":true,"failed":true}));
                    } else if adding {
                        output(
                            json!({"t":"direct_result","sid":message.0,"error":"请等待上一条添加请求结束"}),
                        );
                    } else {
                        output(
                            json!({"t":"error","sid":message.0,"id":message.1,"message":"会话不可用，请检查设备地址或会话状态"}),
                        );
                    }
                } else if listening {
                    output(json!({"t":if retrying {"listen_restored"} else {"listen_ready"}}));
                    retrying = false;
                }
                let Ok(line) = input() else { break };
                request = serde_json::from_str(&line)?;
            }
        }
        "--presence" => {
            let _presence = Presence::start()?;
            // GTK owns the write end. EOF also covers an unexpected UI exit.
            let _ = io::stdin().read_line(&mut String::new())?;
        }
        "--local-desktop" => println!("{}", serde_json::to_string(&mini_core::desktop::local())?),
        "--suggest-device-name" => {
            let taken = serde_json::from_str(&input()?)?;
            println!("{}", json!(mini_core::device_name::suggest(&taken)?));
        }
        "--save-device-name" => {
            let name: String = serde_json::from_str(&input()?)?;
            let reply = match mini_core::device_name::save(&name) {
                Ok(name) => json!({"name":name}),
                Err(e) => json!({"error":e.to_string()}),
            };
            println!("{reply}");
        }
        "--direct-peers" => {
            let value: Option<String> = serde_json::from_str(&input()?)?;
            if let Some(value) = value {
                if let Err(error) = direct::save(&value) {
                    println!("{}", json!({"error": error.to_string()}));
                    return Ok(());
                }
            }
            println!("{}", json!({"addresses": direct::configured()?}));
        }
        "--direct-status" => println!("{}", serde_json::to_string(&direct::status()?)?),
        "--direct-remove" => {
            direct::remove(serde_json::from_str(&input()?)?)?;
            println!("{}", json!({"addresses": direct::configured()?}));
        }
        "--needs-direct" => println!("{}", direct::needs_setup(serde_json::from_str(&input()?)?)),
        "--nearby" => println!("{}", serde_json::to_string(&mini_core::desktop::nearby()?)?),
        "--known" => println!("{}", serde_json::to_string(&crate::view::known()?)?),
        "--forget" => {
            crate::view::forget(&serde_json::from_str::<String>(&input()?)?)?;
            println!("true");
        }
        "--keys" => println!("{}", serde_json::to_string(&Keys::new()?)?),
        "--password" => {
            let pass: String =
                serde_json::from_str(&input()?).map_err(|_| anyhow::anyhow!("invalid request"))?;
            println!(
                "{}",
                serde_json::to_string(&PasswordFile::register(&pass)?)?
            );
        }
        _ => bail!("unknown setting"),
    }
    Ok(())
}
