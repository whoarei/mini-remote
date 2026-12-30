//! Linux launcher adapters. GTK/GStreamer are confined to native workers;
//! the WebView and session admission state are shared with Windows.
pub mod audio;
pub mod host_access;
pub mod socket;
pub mod tray;
pub mod update;

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager};

pub fn libexec() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("MINI_REMOTE_LIBEXEC") {
        return PathBuf::from(path);
    }
    std::env::current_exe()
        .expect("launcher path")
        .parent()
        .unwrap()
        .to_owned()
}

pub fn bridge() -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.args(["-I", "-u"])
        .arg(libexec().join("desktop_bridge.py"));
    cmd
}

fn exchange(mut cmd: Command, input: &Value) -> Result<Value> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    writeln!(child.stdin.take().unwrap(), "{input}")?;
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "平台组件运行失败");
    Ok(serde_json::from_slice(&out.stdout)?)
}
pub async fn rpc(op: &'static str, input: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut cmd = bridge();
        cmd.arg(op);
        let v = exchange(cmd, &input).map_err(|_| "无法使用本机组件，请检查安装")?;
        match v["error"].as_str() {
            Some(e) => Err(e.to_owned()),
            None => Ok(v),
        }
    })
    .await
    .map_err(|_| "本机组件运行失败")?
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct DesktopState {
    pub(crate) state: String,
    pub(crate) session: Option<String>,
    #[serde(default)]
    pub(crate) x11: bool,
    #[serde(default)]
    pub(crate) greeter: bool,
}
static DESKTOP: Mutex<Option<DesktopState>> = Mutex::new(None);
static MONITOR: Mutex<Option<std::process::ChildStdin>> = Mutex::new(None);
#[tauri::command]
pub fn desktop_state() -> DesktopState {
    DESKTOP.lock().unwrap().clone().unwrap_or_default()
}
pub fn desktop_available() -> bool {
    desktop_state().state == "OPEN"
}
pub fn chat_available() -> bool {
    matches!(desktop_state().state.as_str(), "OPEN" | "UNMANAGED")
}

pub fn prepare_host(policy: &mut Value, standby: bool) -> Result<()> {
    let state = desktop_state();
    ensure!(state.x11, "被控和屏幕分享需要本机登录 X11 桌面");
    ensure!(
        state.state == "OPEN" || (standby && state.state == "LOCKED"),
        "等待本机解锁或确认活动桌面"
    );
    if standby {
        if state.state == "LOCKED" {
            ensure!(
                policy["locked_methods"]
                    .as_array()
                    .is_some_and(|v| !v.is_empty()),
                "请先解锁本机"
            );
        }
        policy["login_session"] = json!(state.session.context("无法确认登录会话")?);
        policy["locked"] = json!(state.state == "LOCKED");
    }
    Ok(())
}
fn transition(app: &tauri::AppHandle, next: DesktopState) {
    let mut guard = DESKTOP.lock().unwrap();
    if guard.as_ref() == Some(&next) {
        return;
    }
    let switched = guard
        .as_ref()
        .is_some_and(|old| old.session != next.session || (old.x11 && !next.x11));
    *guard = Some(next.clone());
    drop(guard);
    if !chat_available() || switched {
        let hub = app.state::<Arc<mini_core::chat::Hub>>();
        let _ = hub.command(json!({"op":"stop"}), Arc::new(|_| {}));
    }
    {
        let mut sessions = crate::SESSION.lock().unwrap();
        if switched || !matches!(next.state.as_str(), "OPEN" | "LOCKED" | "LOCKING") {
            let _ = sessions.stop_all(false);
        } else {
            if next.state != "OPEN" {
                for viewer in sessions.viewers.values_mut() {
                    let _ = viewer.stop();
                }
            }
            if let Some(host) = sessions.host.as_mut() {
                host.desktop_changed(&next.state);
            }
        }
    }
    let _ = app.emit("desktop-state", next);
}
pub fn monitor(app: tauri::AppHandle) -> Result<()> {
    let mut child = bridge()
        .arg("--monitor")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    *MONITOR.lock().unwrap() = child.stdin.take();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let first = lines.next().context("桌面状态不可用")??;
    transition(&app, serde_json::from_str(&first)?);
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            let Ok(next) = serde_json::from_str(&line) else {
                break;
            };
            transition(&app, next);
        }
        transition(&app, DesktopState::default());
        let _ = child.kill();
        let _ = child.wait();
    });
    Ok(())
}
pub fn shutdown(app: &tauri::AppHandle) {
    tray::save_window(app);
    MONITOR.lock().unwrap().take();
    let _ = crate::SESSION.lock().unwrap().stop_all(false);
}
#[tauri::command]
pub fn remote_service_status() -> &'static str {
    host_access::service_status()
}
#[tauri::command]
pub async fn remote_service_manage(
    edit_id: Option<u64>,
    action: String,
    devices: Vec<String>,
    password: bool,
    restricted: bool,
    relay: Option<String>,
) -> Result<String, String> {
    crate::policy_edit::check(edit_id)?;
    if !desktop_available() || crate::SESSION.lock().unwrap().host.is_some() {
        return Err("请先解锁本机并结束被控或分享会话".into());
    }
    let state = host_access::service_status();
    let request = match (action.as_str(), state) {
        ("remove", "ready" | "stopped" | "legacy") => json!({"action":"disable"}),
        ("install", "absent") | ("update", "ready" | "stopped" | "legacy") => {
            if !desktop_state().x11 {
                return Err("请先登录本机 X11 桌面，再配置远控服务".into());
            }
            host_access::profile(&devices, password, restricted, relay.as_deref())
                .map_err(|e| e.to_string())?
        }
        _ => return Err("服务状态或管理账户已变化".into()),
    };
    let configured =
        serde_json::from_value(request["profile"]["relay"].clone()).map_err(|_| "中继配置无效")?;
    rpc("--login-configure", request).await?;
    host_access::save_relay(configured)
        .map_err(|_| "服务已更改，但未能保存本机中继配置，请重新配置")?;
    Ok(host_access::service_status().to_owned())
}
