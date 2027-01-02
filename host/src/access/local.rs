//! Local launcher commands. The worker owns the approval deadline and
//! checks the exact request number before asking either shell to commit trust.
use super::{active, desktop_state, disconnect, input, DesktopState, CONTROLS};
use anyhow::{ensure, Result};
use mini_core::{
    access::Approval,
    host_policy::{fingerprint, RequestKind, APPROVAL_TTL, COMMIT_TTL},
};
use std::{
    net::Ipv4Addr,
    sync::{
        atomic::Ordering,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
pub(super) fn watch_greeter() {
    // Fail closed even if the logind supervisor stalls or loses its bus.
    // The pipe is private to the supervisor. A line renews the lease for
    // at most a second, EOF and all other messages revoke it immediately.
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        while let Ok(line) = input() {
            if line == "HANDOFF\n" && super::handoff::detach() {
                for control in CONTROLS.lock().unwrap().values() {
                    control.interrupt(false);
                }
            } else if let Some(key) = line
                .strip_prefix("DROP ")
                .filter(|_| super::handoff::leaving())
            {
                for control in CONTROLS.lock().unwrap().values() {
                    if control
                        .origin
                        .as_ref()
                        .is_some_and(|o| o.method == key.trim_end())
                    {
                        control.interrupt(true);
                    }
                }
                continue;
            } else if line != "ACTIVE\n" {
                break;
            }
            if tx.send(Instant::now()).is_err() {
                return;
            }
        }
    });
    thread::spawn(move || {
        let ttl = Duration::from_secs(1);
        while rx.recv_timeout(ttl).is_ok_and(|sent| sent.elapsed() < ttl) {}
        super::handoff::revoke();
        crate::STOP.store(true, Ordering::Release);
        for control in CONTROLS.lock().unwrap().values() {
            control.interrupt(false);
        }
    });
}

/// If the resident user agent took over a login before the tray started,
/// the tray's CLIPBOARD commands go to a different process. Follow the same
/// user setting while a validated handoff is active, off the media thread.
#[cfg(unix)]
pub(super) fn watch_background_clipboard() {
    thread::spawn(|| {
        while active() {
            let attached = CONTROLS.lock().unwrap().values().any(|c| {
                c.clipboard_eligible
                    && c.connected.load(Ordering::Acquire)
                    && !c.cancelled.load(Ordering::Acquire)
            });
            let enabled =
                attached && !desktop_state().locked && mini_core::storage::clipboard_sharing();
            let mode = if enabled {
                mini_core::storage::clipboard_options().wire(true, false)
            } else {
                "OFF"
            };
            if enabled != crate::text::allowed() || (mode == "ON") != crate::text::files_allowed() {
                println!("CLIPBOARD {mode}");
                crate::text::set_allowed(mode);
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

pub(super) struct Local {
    pub updates: Receiver<String>,
    commands: Receiver<(DesktopState, String)>,
    pub admission: DesktopState,
    request: u64,
    managed_grants: bool,
}

impl Local {
    pub fn watch(managed: bool, standby: bool, managed_grants: bool) -> Self {
        let (tx, commands) = mpsc::channel();
        let (refresh, updates) = mpsc::channel();
        let admission = desktop_state();
        if managed {
            thread::spawn(move || {
                while let Ok(line) = input() {
                    let cmd = line.trim();
                    #[cfg(unix)]
                    if let Some(action) = cmd.strip_prefix("INPUT ") {
                        crate::physical::command(action);
                        continue;
                    }
                    #[cfg(unix)]
                    if let Some(state) = cmd.strip_prefix("DESKTOP ") {
                        super::DESKTOP.lock().unwrap().update(state);
                        if state != "OPEN" {
                            for control in CONTROLS.lock().unwrap().values() {
                                if !control.connected.load(Ordering::Acquire) {
                                    control.interrupt(false);
                                }
                            }
                        }
                        continue;
                    }
                    if cmd == "CLOSE_WINDOW" {
                        // Both shells can still be waiting for ADMITTED when the user
                        // closes the launcher. Serialize with the first admission.
                        let controls = CONTROLS.lock().unwrap();
                        if !standby && controls.is_empty() {
                            crate::STOP.store(true, Ordering::Release);
                            drop(controls);
                            println!("CLOSING");
                            return;
                        }
                        continue;
                    }
                    if let Some(raw) = cmd.strip_prefix("POLICY ") {
                        if standby && managed_grants {
                            let _ = refresh.send(raw.to_owned());
                        }
                        continue;
                    }
                    if let Some(state) = cmd.strip_prefix("CLIPBOARD ") {
                        crate::text::set_allowed(state);
                        continue;
                    }
                    #[cfg(unix)]
                    if let Some(result) = cmd.strip_prefix("CLIP ") {
                        crate::text::reply(result);
                        continue;
                    }
                    if let Some(id) = cmd.strip_prefix("DISCONNECT ") {
                        if let Ok(id) = id.parse() {
                            disconnect(id);
                        }
                        continue;
                    }
                    if matches!(cmd, "STOP" | "DISCONNECT_ALL" | "UPDATE_STOP") {
                        let controls = CONTROLS.lock().unwrap();
                        if cmd == "UPDATE_STOP" {
                            for control in controls.values() {
                                control.restarting.store(true, Ordering::Release);
                            }
                        }
                        crate::STOP.store(true, Ordering::Release);
                        for control in controls.values() {
                            control.interrupt(cmd == "DISCONNECT_ALL");
                        }
                        return;
                    }
                    if tx.send((desktop_state(), cmd.to_owned())).is_err() {
                        break;
                    }
                }
                crate::STOP.store(true, Ordering::Release);
            });
        }
        Self {
            commands,
            updates,
            admission,
            request: if managed_grants {
                mini_core::host_policy::request_seed()
            } else {
                0
            },
            managed_grants,
        }
    }

    fn wait_for(&self, id: u64, deadline: Instant) -> Result<String> {
        while active() && self.admission == desktop_state() && Instant::now() < deadline {
            let Ok((state, command)) = self.commands.recv_timeout(Duration::from_millis(50)) else {
                continue;
            };
            if state != self.admission {
                continue;
            }
            if let Some((verb, value)) = command.split_once(' ') {
                if value.parse::<u64>().ok() == Some(id) {
                    ensure!(
                        active() && self.admission == desktop_state() && Instant::now() < deadline,
                        "审批已过期"
                    );
                    return Ok(verb.to_owned());
                }
            }
        }
        anyhow::bail!("审批已结束")
    }

    pub fn approve(
        &mut self,
        remote: Ipv4Addr,
        method: &str,
        binding: Option<(&str, &str)>,
    ) -> Result<Approval> {
        self.request += 1;
        let id = self.request;
        let deadline = Instant::now() + APPROVAL_TTL;
        *crate::input::PAUSED.lock().unwrap() = true;
        let result = (|| {
            if let Some((key, name)) = binding {
                let display = if self.managed_grants {
                    fingerprint(key)
                } else {
                    key.to_owned()
                };
                println!("APPROVE {method} {remote} {display} {name} {id}");
            } else {
                println!("APPROVE once {remote} {method} {id}");
            }
            let verb = self.wait_for(id, deadline).inspect_err(|_| {
                if Instant::now() >= deadline {
                    mini_core::telemetry::log("approval_timeout", serde_json::json!({}));
                }
            })?;
            let kind = RequestKind::from_method(if binding.is_some() { method } else { "once" })?;
            let decision = kind.approve(match verb.as_str() {
                "YES" => Approval::Once,
                "TRUST" => Approval::Trust,
                _ => anyhow::bail!("未获本机授权"),
            })?;
            if decision == Approval::Trust && self.managed_grants {
                let Some((key, name)) = binding else {
                    anyhow::bail!("缺少绑定请求")
                };
                println!("PERSIST {id} {key} {name}");
                if !matches!(
                    self.wait_for(id, Instant::now() + COMMIT_TTL).as_deref(),
                    Ok("SAVED")
                ) {
                    mini_core::telemetry::log("grant_failed", serde_json::json!({}));
                    anyhow::bail!("无法保存可信设备");
                }
            }
            ensure!(active(), "本机不可用");
            Ok(decision)
        })();
        *crate::input::PAUSED.lock().unwrap() = false;
        if result.is_err() {
            println!("REJECTED {id}");
        }
        result
    }
}
