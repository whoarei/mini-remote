#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{audio, desktop_available, host_access, tray, update};
#[cfg(windows)]
use mini_host::desktop_available;
mod access;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod autostart;
mod cli;
mod conversation;
#[cfg(windows)]
mod display;
mod help;
#[cfg(windows)]
mod host_access;
mod host_session;
mod policy_edit;
mod relay;
#[cfg(windows)]
mod session_service;
#[cfg(windows)]
mod taskbar;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod update;
#[cfg(windows)]
mod viewer;
#[cfg(windows)]
mod viewer_cli;
#[cfg(windows)]
mod window_state;
use access::Request;
use anyhow::{ensure, Context, Result};
use mini_core::{
    desktop,
    telemetry::{init_version, log},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[tauri::command]
async fn diagnostics(state: mini_core::diagnostics::Health) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || mini_core::diagnostics::report(state))
        .await
        .map_err(|_| "暂时无法读取诊断信息".into())
}

#[tauri::command]
fn local_desktop() -> desktop::DesktopInfo {
    desktop::local()
}

#[tauri::command]
fn suggest_device_name(taken: std::collections::HashSet<String>) -> Result<String, String> {
    mini_core::device_name::suggest(&taken).map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_device_name(name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || mini_core::device_name::save(&name))
        .await
        .map_err(|_| "无法保存设备名称")?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn direct_peers(remove: Option<std::net::Ipv4Addr>) -> Result<Vec<std::net::Ipv4Addr>, String> {
    use mini_core::signaling::direct;
    if let Some(ip) = remove {
        direct::remove(ip).map_err(|e| e.to_string())?;
    }
    direct::configured()
        .map(|set| set.into_iter().collect())
        .map_err(|_| "无法读取直连地址".to_owned())
}

#[tauri::command]
fn needs_direct(ip: std::net::Ipv4Addr) -> bool {
    mini_core::signaling::direct::needs_setup(ip)
}

#[tauri::command]
async fn direct_status() -> Result<Vec<mini_core::signaling::direct::Status>, String> {
    tauri::async_runtime::spawn_blocking(mini_core::signaling::direct::status)
        .await
        .map_err(|_| "检测服务暂不可用")?
        .map_err(|_| "无法读取直连地址".to_owned())
}

#[tauri::command]
async fn list_devices(trusted_ip: Option<std::net::Ipv4Addr>) -> Result<Vec<access::Row>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let start = Instant::now();
        let direct = trusted_ip.and_then(mini_core::signaling::direct::trusted_login_hint);
        let targeted = direct.is_some();
        let result = match direct {
            Some(endpoint) => Ok(vec![endpoint]),
            None => desktop::nearby_endpoints(&[]),
        };
        log(
            "discovery",
            json!({"elapsed_ms":start.elapsed().as_millis(),
            "count":result.as_ref().ok().map(Vec::len),"ok":result.is_ok(),"targeted":targeted}),
        );
        let failed = result.is_err();
        let rows = access::rows(result.unwrap_or_default());
        if failed && rows.is_empty() {
            return Err("未能获取局域网设备".to_owned());
        }
        Ok(rows)
    })
    .await
    .map_err(|_| "发现服务异常，请重试".to_owned())?
}
#[tauri::command]
fn forget(id: String) -> Result<(), String> {
    access::forget(&id).map_err(|_| "无法移除本地凭据".into())
}

static WINDOW_THEME: AtomicU64 = AtomicU64::new(0x225de9_92baff);
static SESSION: Mutex<Sessions> = Mutex::new(Sessions {
    host: None,
    viewers: BTreeMap::new(),
});
static EXITING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activity {
    Listening,
    Sharing,
    Starting,
    Hosting,
    Viewing(usize),
    HostingAndViewing,
}

#[derive(PartialEq, Eq)]
enum ControlTarget {
    Direct(std::net::Ipv4Addr),
    Relay(String),
}

#[derive(Default)]
struct ViewSession {
    // The slot remains reserved while a trusted connection is rediscovered.
    pipe: Option<std::process::ChildStdin>,
    pid: Option<u32>,
    target: Option<ControlTarget>,
    watch: bool,
    cancelled: Arc<AtomicBool>,
}
impl ViewSession {
    fn stop(&mut self) -> std::io::Result<()> {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(pipe) = &mut self.pipe {
            writeln!(pipe, "STOP")?;
        }
        Ok(())
    }
}

struct Sessions {
    host: Option<host_session::Session>,
    viewers: BTreeMap<String, ViewSession>,
}
impl Sessions {
    fn claim_target(&mut self, id: &str, target: ControlTarget) -> Result<Option<String>> {
        if let Some((existing, _)) = self
            .viewers
            .iter()
            .find(|(key, viewer)| key.as_str() != id && viewer.target.as_ref() == Some(&target))
        {
            return Ok(Some(existing.clone()));
        }
        self.viewers.get_mut(id).context("会话已结束")?.target = Some(target);
        Ok(None)
    }

    fn idle(&self) -> bool {
        self.host.is_none() && self.viewers.is_empty()
    }

    fn can_host(&self, watch: bool) -> bool {
        self.host.is_none()
            && (self.viewers.is_empty() || (!watch && !self.viewers.values().any(|v| v.watch)))
    }

    fn can_connect(&self, watch: bool) -> bool {
        self.host
            .as_ref()
            .is_none_or(|host| !watch && host.allows_control())
    }

    fn activity(&self) -> Option<Activity> {
        match (self.host.as_ref().map(|h| h.activity), self.viewers.len()) {
            (host, 0) => host,
            (None | Some(Activity::Listening), count) => Some(Activity::Viewing(count)),
            _ => Some(Activity::HostingAndViewing),
        }
    }

    fn stop_viewers(&mut self) -> Result<(), String> {
        let mut failed = false;
        for v in self.viewers.values_mut() {
            failed |= v.stop().is_err();
        }
        if failed {
            Err("部分会话已结束或无法通知，请检查会话状态".into())
        } else {
            Ok(())
        }
    }

    fn stop_both(
        &mut self,
        stop: impl FnOnce(&mut host_session::Session) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let host = self.host.as_mut().map_or(Ok(()), stop);
        self.stop_viewers()?;
        host.map_err(|_| "无法通知被控进程".into())
    }

    fn stop_all(&mut self, disconnect: bool) -> Result<(), String> {
        self.stop_both(|h| h.stop(disconnect))
    }

    fn stop_from_tray(&mut self) -> Result<(), String> {
        if let Some(host) = &mut self.host {
            if host.activity == Activity::Listening && !self.viewers.is_empty() {
                return self.stop_viewers();
            }
            if host.listening() {
                host.stop(false).map_err(|_| "无法通知被控进程")?;
                host.pause_on_exit = true;
                return Ok(());
            }
        }
        self.stop_all(true)
    }
}

struct ClearSession(tauri::AppHandle, Option<String>);
impl Drop for ClearSession {
    fn drop(&mut self) {
        let activity = {
            let mut session = SESSION.lock().unwrap();
            if let Some(id) = &self.1 {
                session.viewers.remove(id);
            } else {
                session.host = None;
            }
            session.activity()
        };
        if EXITING.load(Ordering::SeqCst) && activity.is_none() {
            self.0.exit(0);
        } else {
            tray::activity(&self.0, activity);
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum DisconnectScope {
    Host,
    Viewers,
    Update,
}

#[tauri::command]
fn disconnect(
    client_id: Option<String>,
    idle_only: Option<bool>,
    suspend: Option<bool>,
    pause: Option<bool>,
    edit_id: Option<u64>,
    for_settings: Option<bool>,
    scope: Option<DisconnectScope>,
) -> Result<(), String> {
    let mut session = SESSION.try_lock().map_err(|_| "正在启动或更新")?;
    if let Some(id) = client_id {
        let viewer = session.viewers.get_mut(&id).ok_or("远控会话已结束")?;
        return viewer.stop().map_err(|_| "无法通知远控窗口".into());
    }
    match scope.ok_or("请选择要断开的会话")? {
        DisconnectScope::Viewers => return session.stop_viewers(),
        DisconnectScope::Update => {
            return session.stop_both(host_session::Session::stop_for_update)
        }
        DisconnectScope::Host => {}
    }
    if pause == Some(true) || for_settings == Some(true) {
        crate::policy_edit::check(edit_id)?;
    }
    if idle_only == Some(true) && !session.host.as_ref().is_some_and(|h| h.listening()) {
        return Err("已有新的连接或审批请求，请先确认会话状态".into());
    }
    // The host tab, access settings and CLI host commands only own inbound sessions.
    let host = session.host.as_mut().ok_or("被控会话已结束")?;
    host.stop(suspend.unwrap_or(false))
        .map_err(|_| "无法通知被控进程")?;
    host.pause_on_exit |= pause.unwrap_or(false);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn focus_viewer(client_id: String) -> Result<(), String> {
    let mut sessions = SESSION.lock().unwrap();
    let pipe = sessions
        .viewers
        .get_mut(&client_id)
        .and_then(|v| v.pipe.as_mut())
        .ok_or("远控窗口尚未就绪")?;
    writeln!(pipe, "FOCUS").map_err(|_| "无法切换窗口".into())
}

#[cfg(windows)]
#[tauri::command]
fn focus_viewer(client_id: String) -> Result<(), String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindowAsync,
        SW_RESTORE,
    };
    let pid = SESSION
        .lock()
        .unwrap()
        .viewers
        .get(&client_id)
        .and_then(|viewer| viewer.pid)
        .ok_or("远控窗口尚未就绪")?;
    // The launcher owns the foreground click. Match the worker, never a title.
    unsafe {
        let mut hwnd = null_mut();
        loop {
            hwnd = FindWindowExW(
                null_mut(),
                hwnd,
                windows_sys::w!("MiniRemoteNative"),
                null(),
            );
            if hwnd.is_null() {
                return Err("远控窗口尚未就绪".into());
            }
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == pid {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                }
                return if SetForegroundWindow(hwnd) != 0 {
                    Ok(())
                } else {
                    Err("请从任务栏切回远控窗口".into())
                };
            }
        }
    }
}

#[tauri::command]
async fn connect(
    app: tauri::AppHandle,
    client_id: String,
    request: Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String, String> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let activity = {
        let mut sessions = SESSION.try_lock().map_err(|_| "正在更新或启动会话")?;
        #[cfg(target_os = "linux")]
        if !desktop_available() {
            return Err("请先解锁本机".into());
        }
        let watch = request.mode == "watch";
        if !sessions.can_connect(watch) || EXITING.load(Ordering::SeqCst) {
            return Err("请先处理当前请求或结束屏幕分享".into());
        }
        if client_id.is_empty() || sessions.viewers.contains_key(&client_id) {
            return Err("会话编号无效或重复".into());
        }
        sessions.viewers.insert(
            client_id.clone(),
            ViewSession {
                cancelled: cancelled.clone(),
                watch,
                ..Default::default()
            },
        );
        sessions.activity()
    };
    let clear = ClearSession(app.clone(), Some(client_id.clone()));
    tray::activity(&app, activity);
    tauri::async_runtime::spawn_blocking(move || {
        let _clear = clear;
        view_loop(&client_id, &cancelled, request, status).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn view_loop(
    id: &str,
    cancelled: &AtomicBool,
    mut request: Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String> {
    request.client_id = id.to_string();
    request.prepare_relay()?;
    let mut deadline = Instant::now();
    let mut retried_handshake = false;
    let mut resumed_update = false;
    loop {
        if request.mode != "watch" {
            let (ip, identity) = request.resolve()?;
            if cancelled.load(Ordering::SeqCst) {
                return Ok("closed".into());
            }
            let target = if request.relay.is_some() {
                ControlTarget::Relay(request.expected.clone())
            } else {
                ControlTarget::Direct(ip)
            };
            if let Some(existing) = SESSION.lock().unwrap().claim_target(id, target)? {
                return Ok(format!("existing {existing}"));
            }
            let expected = (!request.expected.is_empty()).then_some(request.expected.as_str());
            mini_core::control::direction::Direction::Outgoing.check(
                ip,
                request.relay.is_some(),
                expected,
            )?;
            if request.relay.is_none()
                && !identity
                && expected.is_none()
                && request.mode != "request"
                && request.retry_ms == 0
            {
                request.identity = mini_core::signaling::direct::supports_identity(ip);
            }
            if request.retry_ms > 0 {
                request.ip = ip.to_string();
                request.identity = identity;
                let _ = status.send(format!("TARGET {ip}"));
            }
        }
        let result = run_worker(id, cancelled, &request, status.clone())?;
        if result == "closed" || cancelled.load(Ordering::SeqCst) {
            return Ok("closed".into());
        }
        if result == "restarting" {
            ensure!(
                request.relay.is_none(),
                "对方正在更新，完成后请使用中继连接码重新连接"
            );
            // A restarted listener has no transport-retry ticket. Wait for
            // the desktop, then perform one normal, pinned trusted login.
            ensure!(!resumed_update, "对方再次重启，请手动连接");
            resumed_update = true;
            status
                .send("RETRYING".into())
                .map_err(|_| anyhow::anyhow!("主窗口已关闭"))?;
            let ip = request.resolve()?.0;
            let start = Instant::now();
            let mut discover_at = Duration::from_secs(5);
            loop {
                for _ in 0..10 {
                    if cancelled.load(Ordering::SeqCst) {
                        return Ok("closed".into());
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(120),
                    "等待对方升级超时，请手动连接"
                );
                if start.elapsed() < Duration::from_secs(3) {
                    continue;
                }
                let mut ready =
                    mini_core::signaling::direct::desktop_ready(ip, &request.id).then_some(ip);
                if ready.is_none() && start.elapsed() >= discover_at {
                    discover_at = start.elapsed() + Duration::from_secs(6);
                    if let Ok(devices) = desktop::nearby() {
                        ready = devices
                            .iter()
                            .find(|d| {
                                d.ip != ip
                                    && d.id.as_deref() == Some(&request.id)
                                    && mini_core::signaling::direct::desktop_ready(
                                        d.ip,
                                        &request.id,
                                    )
                            })
                            .map(|d| d.ip);
                    }
                }
                if cancelled.load(Ordering::SeqCst) {
                    return Ok("closed".into());
                }
                if let Some(address) = ready.filter(|_| start.elapsed() < Duration::from_secs(120))
                {
                    ensure!(
                        !mini_core::storage::binding::Binding::load(&request.id)?.paused,
                        "设备授权已暂停"
                    );
                    request.ip = address.to_string();
                    let _ = status.send(format!("TARGET {address}"));
                    break;
                }
            }
            request.retry_ms = 0;
            continue;
        }
        if result == "lost" {
            deadline = Instant::now() + Duration::from_secs(30);
            retried_handshake = false;
        } else if result == "interrupted" {
            ensure!(!retried_handshake, "重连握手中断，请检查网络和设备授权");
            retried_handshake = true;
        }
        status
            .send("RETRYING".into())
            .map_err(|_| anyhow::anyhow!("主窗口已关闭"))?;
        // Discovery can change the address, never the saved identity.
        if request.relay.is_some() {
            // Never probe the relay as a desktop or switch to a LAN route.
            std::thread::sleep(Duration::from_millis(900));
        } else if let Ok(devices) = desktop::nearby_endpoints(&[]) {
            // Keep an explicitly chosen route while its service still answers.
            let previous = request.ip.parse().ok();
            if let Some(found) = devices
                .iter()
                .filter(|d| {
                    (d.trust_status || d.trusted) && d.id.as_deref() == Some(request.id.as_str())
                })
                .min_by_key(|d| d.control_reachable != Some(true) || Some(d.ip) != previous)
            {
                request.ip = found.ip.to_string();
            }
        } else {
            std::thread::sleep(Duration::from_millis(300));
        }
        if cancelled.load(Ordering::SeqCst) {
            return Ok("closed".into());
        }
        request.retry_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        ensure!(request.retry_ms > 0, "30 秒内未能恢复连接");
    }
}

fn run_worker(
    id: &str,
    cancelled: &AtomicBool,
    request: &Request,
    status: tauri::ipc::Channel<String>,
) -> Result<String> {
    use std::io::{BufRead, BufReader};
    if cancelled.load(Ordering::SeqCst) {
        return Ok("closed".into());
    }
    #[cfg(windows)]
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(target_os = "linux")]
    let mut command = linux::bridge();
    let mut worker = command
        .arg("--worker")
        .env(
            "MINI_REMOTE_WINDOW_THEME",
            WINDOW_THEME.load(Ordering::Relaxed).to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = worker.stdin.take().unwrap();
    {
        let clipboard = host_session::CLIPBOARD.lock().unwrap();
        let mut sessions = SESSION.lock().unwrap();
        let slot = sessions.viewers.get_mut(id).context("会话已结束")?;
        if cancelled.load(Ordering::SeqCst) {
            drop(sessions);
            let _ = worker.kill();
            let _ = worker.wait();
            return Ok("closed".into());
        }
        let color = WINDOW_THEME.load(Ordering::Relaxed);
        writeln!(pipe, "{}\nTHEME {color}", serde_json::to_string(request)?)?;
        let sharing = if slot.watch {
            "OFF"
        } else {
            clipboard.wire(true)
        };
        writeln!(pipe, "CLIPBOARD {sharing}")?;
        slot.pipe = Some(pipe);
        slot.pid = Some(worker.id());
    }
    let stdout = worker.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut error = String::new();
        let mut connected = false;
        let mut reboot = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(reply) = line.strip_prefix("CLI ") {
                cli::worker_reply(reply);
            } else if line.starts_with("CONNECTED ") {
                connected = true;
                let _ = tx.send(());
                let _ = status.send(line);
            } else if connected && line == "HOST_RESTARTING" {
                reboot = true;
            } else if line.starts_with("STATS ") || line == "ACCESS_ONCE" {
                let _ = status.send(line);
            } else {
                error = line;
            }
        }
        (error, reboot)
    });
    {
        let start = Instant::now();
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(Duration::from_millis(100))
        {
            if cancelled.load(Ordering::SeqCst)
                || (request.retry_ms > 0
                    && start.elapsed().as_millis() >= u128::from(request.retry_ms.min(30000)))
            {
                let _ = worker.kill();
                let _ = worker.wait();
                let _ = reader.join();
                anyhow::bail!("连接已停止");
            }
        }
    }
    let status = worker.wait()?;
    if let Some(viewer) = SESSION.lock().unwrap().viewers.get_mut(id) {
        viewer.pipe = None;
        viewer.pid = None;
    }
    let (message, reboot) = reader.join().unwrap_or_default();
    if cancelled.load(Ordering::SeqCst) {
        return Ok("closed".into());
    }
    worker_result(status.code(), request, message, reboot)
}

fn worker_result(
    code: Option<i32>,
    request: &Request,
    message: String,
    reboot: bool,
) -> Result<String> {
    if reboot && code == Some(0) {
        ensure!(request.mode == "trusted", "对方正在更新，完成后请重新连接");
        return Ok("restarting".into());
    }
    match code {
        Some(0) => Ok("closed".into()),
        Some(2) if request.mode == "trusted" => Ok("lost".into()),
        Some(3) if request.retry_ms > 0 => Ok("offline".into()),
        Some(4) if request.mode == "trusted" && request.retry_ms > 0 => Ok("interrupted".into()),
        _ => anyhow::bail!(
            "{}",
            if message.is_empty() {
                "连接进程异常结束"
            } else {
                &message
            }
        ),
    }
}
#[cfg(test)]
#[test]
fn lost_desktop_only_automatically_reauthenticates_trusted_devices() {
    let mut request = Request {
        mode: "trusted".into(),
        ..Default::default()
    };
    assert_eq!(
        worker_result(Some(2), &request, String::new(), false).unwrap(),
        "lost"
    );
    assert_eq!(
        worker_result(Some(0), &request, String::new(), false).unwrap(),
        "closed"
    );
    assert_eq!(
        worker_result(Some(0), &request, String::new(), true).unwrap(),
        "restarting"
    );
    assert!(worker_result(Some(1), &request, String::new(), true).is_err());
    for mode in ["password", "enroll_password", "request", "watch"] {
        request.mode = mode.into();
        assert!(worker_result(Some(0), &request, String::new(), true).is_err());
        let error = worker_result(Some(2), &request, "请重新验证身份".into(), false).unwrap_err();
        assert_eq!(error.to_string(), "请重新验证身份");
    }
}
#[tauri::command]
fn open_data_directory() -> Result<(), String> {
    let path = mini_core::desktop::config_dir().map_err(|_| "找不到数据目录")?;
    Command::new(if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    })
    .arg(path)
    .spawn()
    .map_err(|_| "无法打开目录".to_string())?;
    Ok(())
}
#[tauri::command]
async fn storage(request: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || mini_core::storage::request(request))
        .await
        .map_err(|_| "存储服务异常")?
        .map_err(|_| "数据操作失败，请检查文件、密码或目录权限".to_string())
}
fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    #[cfg(windows)]
    {
        if cmd == "--export-broker" {
            let ok = std::env::current_exe().ok().is_some_and(|exe| {
                std::fs::File::create_new(exe.with_file_name("MiniRemoteSession.exe"))
                    .and_then(|mut f| f.write_all(session_service::SERVICE))
                    .is_ok()
            });
            std::process::exit(if ok { 0 } else { 1 });
        }
        if cmd == "--manual-update" {
            match update::manual() {
                Ok(()) => std::process::exit(0),
                Err(err) => {
                    tray::message(&err.to_string(), false);
                    std::process::exit(1)
                }
            }
        }
        if cmd == "--access-service" {
            std::process::exit(session_service::dispatch());
        }
        if cmd == "--remove-session-service" {
            std::process::exit(if session_service::remove_for_uninstall() {
                0
            } else {
                1
            });
        }
        if cmd == "--cleanup-uninstall" {
            let ok = mini_core::storage::request(serde_json::json!({"op":"purge_history"})).is_ok();
            std::process::exit(if ok { 0 } else { 1 });
        }
        if cmd == "--host" {
            let Some(ip) = std::env::args().nth(2).and_then(|s| s.parse().ok()) else {
                std::process::exit(1)
            };
            if let Err(e) = mini_host::windows_host(ip) {
                mini_core::telemetry::failure("failure", &e);
                std::process::exit(1);
            }
            return;
        }
        if matches!(cmd.as_str(), "--worker" | "--smoke") {
            viewer::run(cmd == "--smoke");
            return;
        }
    }
    init_version("discovery", env!("CARGO_PKG_VERSION"));
    let builder = tauri::Builder::default();
    #[cfg(target_os = "linux")]
    let builder = builder.append_invoke_initialization_script(";window.__MINI_LINUX__=true;");
    builder
        .manage(Arc::new(mini_core::chat::Hub::default()))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.get(1).map(String::as_str) != Some("--tray") {
                tray::show(app);
            }
        }))
        .setup(move |app| {
            if let Err(e) = mini_core::storage::initialize() {
                mini_core::telemetry::failure("migration_error", &e);
            }
            #[cfg(windows)]
            if let Ok(v) = winreg::HKCU
                .open_subkey(r"Software\mini-remote")
                .and_then(|k| k.get_value::<u32, _>("SessionBar"))
            {
                let _ = mini_core::storage::session_bar(v);
            }
            tray::setup(app, cmd == "--tray")?;
            #[cfg(windows)]
            update::confirm_start(false);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            storage,
            open_data_directory,
            tray::set_theme_icon,
            tray::login_setting,
            diagnostics,
            help::open_help,
            #[cfg(windows)]
            session_service::virtual_driver_status,
            #[cfg(windows)]
            session_service::open_virtual_driver,
            #[cfg(windows)]
            session_service::remote_service_status,
            #[cfg(windows)]
            session_service::remote_service_manage,
            #[cfg(target_os = "linux")]
            linux::remote_service_status,
            #[cfg(target_os = "linux")]
            linux::remote_service_manage,
            #[cfg(target_os = "linux")]
            linux::desktop_state,
            cli::cli_register,
            cli::cli_publish,
            cli::cli_reply,
            cli::cli_show,
            local_desktop,
            suggest_device_name,
            save_device_name,
            audio::audio_settings,
            audio::save_audio,
            host_session::share,
            host_session::approve_share,
            policy_edit::remote_input_active,
            policy_edit::begin_local_edit,
            policy_edit::end_local_edit,
            host_access::access_status,
            host_access::access_change,
            host_access::set_access_paused,
            relay::inspect_relay,
            relay::inspect_registration,
            relay::relay_invitation,
            relay::relay_status,
            conversation::chat,
            conversation::chat_action,
            conversation::chat_file_bytes,
            conversation::files::chat_paste_files,
            conversation::receive_folder,
            conversation::files::choose_chat_files,
            conversation::files::chat_save_as,
            conversation::files::reveal_chat_file,
            host_session::clipboard_setting,
            host_session::clipboard_options,
            host_session::disconnect_peer,
            host_session::show_control_request,
            disconnect,
            focus_viewer,
            connect,
            list_devices,
            direct_peers,
            direct_status,
            needs_direct,
            forget,
            update::check_update,
            update::prepare_update,
            update::discard_update,
            update::authorize_update,
            update::install_update,
        ])
        .build(tauri::generate_context!())
        .expect("unable to start UI")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                #[cfg(windows)]
                window_state::flush(app);
                #[cfg(target_os = "linux")]
                linux::shutdown(app);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_can_start_in_either_order_but_watch_stays_separate() {
        let mut sessions = Sessions {
            host: Some(host_session::Session::new(Activity::Hosting)),
            viewers: BTreeMap::new(),
        };
        assert!(sessions.can_connect(false));
        assert!(!sessions.can_connect(true));
        assert!(!sessions.can_host(false));
        sessions.host = Some(host_session::Session::new(Activity::Sharing));
        assert!(!sessions.can_connect(false));
        sessions.host = None;
        sessions.viewers.insert("c1".into(), ViewSession::default());
        assert!(sessions.can_host(false));
        assert!(!sessions.can_host(true));
        sessions.viewers.get_mut("c1").unwrap().watch = true;
        assert!(!sessions.can_host(false));
    }

    #[test]
    fn tray_preserves_idle_access_and_updates_close_both_directions() {
        let mut sessions = Sessions {
            host: Some(host_session::Session::new(Activity::Listening)),
            viewers: BTreeMap::from([("c1".into(), ViewSession::default())]),
        };
        assert!(matches!(sessions.activity(), Some(Activity::Viewing(1))));
        sessions.stop_from_tray().unwrap();
        assert!(!sessions.host.as_ref().unwrap().stopped());
        assert!(sessions.viewers["c1"].cancelled.load(Ordering::SeqCst));
        sessions.viewers.insert("c1".into(), ViewSession::default());
        sessions.host.as_mut().unwrap().activity = Activity::Hosting;
        assert!(matches!(
            sessions.activity(),
            Some(Activity::HostingAndViewing)
        ));
        sessions
            .stop_both(host_session::Session::stop_for_update)
            .unwrap();
        assert!(sessions.host.as_ref().unwrap().stopped());
        assert!(sessions.viewers["c1"].cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn discovered_targets_and_retries_reserve_one_address_per_controller() -> Result<()> {
        let mut sessions = Sessions {
            host: None,
            viewers: BTreeMap::new(),
        };
        for id in ["c1", "c2"] {
            sessions.viewers.insert(id.into(), ViewSession::default());
        }
        let b = "192.168.1.2".parse()?;
        let c = "192.168.1.3".parse()?;
        use ControlTarget::{Direct, Relay};
        assert_eq!(sessions.claim_target("c1", Direct(b))?, None);
        assert_eq!(sessions.claim_target("c1", Direct(b))?, None);
        assert_eq!(
            sessions.claim_target("c2", Direct(b))?.as_deref(),
            Some("c1")
        );
        assert_eq!(sessions.claim_target("c2", Direct(c))?, None);
        sessions.viewers.get_mut("c1").unwrap().stop()?;
        assert_eq!(
            sessions.claim_target("c2", Direct(b))?.as_deref(),
            Some("c1")
        );
        assert_eq!(sessions.claim_target("c1", Relay("A".into()))?, None);
        assert_eq!(sessions.claim_target("c2", Relay("B".into()))?, None);
        assert_eq!(
            sessions.claim_target("c2", Relay("A".into()))?.as_deref(),
            Some("c1")
        );
        sessions.viewers.remove("c1");
        assert_eq!(sessions.claim_target("c2", Direct(b))?, None);
        Ok(())
    }
}
