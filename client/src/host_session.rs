//! Reserve the host synchronously before submitting any blocking startup work.
//! A stop during startup cancels that reservation. Only the worker releases it.
mod approval;
use crate::{host_access, tray, Activity, ClearSession, EXITING, SESSION};
use anyhow::{ensure, Result};
use approval::Review;
use mini_core::{desktop, host_policy::RETRY_TTL};
#[cfg(windows)]
use std::process::Command;
use std::{
    io::Write,
    process::{ChildStdin, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        LazyLock, Mutex,
    },
    time::Instant,
};
use tauri::Manager;

static GENERATION: AtomicU64 = AtomicU64::new(0);
// Take this lock before SESSION. A new pipe sees the latest choice even if
// the user flips the switch while its worker is still starting.
use mini_core::storage::ClipboardOptions;

pub(crate) struct Sharing {
    enabled: bool,
    options: ClipboardOptions,
}
impl Sharing {
    pub fn wire(&self, viewer: bool) -> &'static str {
        self.options.wire(self.enabled, viewer)
    }
}
pub(crate) static CLIPBOARD: LazyLock<Mutex<Sharing>> = LazyLock::new(|| {
    Mutex::new(Sharing {
        enabled: mini_core::storage::clipboard_sharing(),
        options: mini_core::storage::clipboard_options(),
    })
});

// Only a worker that reached CONNECTED can issue a bounded restart ticket.
// Neither the key nor the ticket crosses the WebView boundary.
static RETRY: Mutex<Option<(String, Instant)>> = Mutex::new(None);

pub fn clear_retry() {
    RETRY.lock().unwrap().take();
}

enum Input {
    Starting,
    Running(ChildStdin),
    Stopped,
}

pub struct Session {
    pub activity: Activity,
    pub pause_on_exit: bool,
    input: Input,
    watch: bool,
    pending: Option<Review>,
    closing: bool,
    standby: bool,
    applying: Option<(u64, std::sync::mpsc::Sender<()>)>,
}

impl Session {
    pub(crate) fn new(activity: Activity) -> Self {
        Self {
            activity,
            pause_on_exit: false,
            input: Input::Starting,
            watch: false,
            pending: None,
            closing: false,
            standby: false,
            applying: None,
        }
    }

    pub fn pipe(&mut self) -> Result<&mut ChildStdin, String> {
        match &mut self.input {
            Input::Running(pipe) => Ok(pipe),
            _ => Err("会话正在启动或已结束".into()),
        }
    }

    fn apply_clipboard(&mut self, state: &str) -> std::io::Result<()> {
        if !self.watch {
            if let Input::Running(pipe) = &mut self.input {
                writeln!(pipe, "CLIPBOARD {state}")?;
            }
        }
        Ok(())
    }

    pub(crate) fn stopped(&self) -> bool {
        matches!(self.input, Input::Stopped)
    }

    pub fn listening(&self) -> bool {
        self.activity == Activity::Listening && self.pending.is_none()
    }

    pub fn allows_control(&self) -> bool {
        matches!(self.activity, Activity::Listening | Activity::Hosting)
            && self.pending.is_none()
            && !self.closing
            && !self.stopped()
    }

    pub fn stop_for_update(&mut self) -> std::io::Result<()> {
        if let Input::Running(pipe) = &mut self.input {
            writeln!(pipe, "UPDATE_STOP")?;
        }
        self.pending = None;
        self.input = Input::Stopped;
        Ok(())
    }

    pub fn stop(&mut self, disconnect: bool) -> std::io::Result<()> {
        if let Input::Running(pipe) = &mut self.input {
            let command = if disconnect { "DISCONNECT_ALL" } else { "STOP" };
            #[cfg(windows)]
            let command = if EXITING.load(Ordering::SeqCst)
                || (!disconnect && self.activity == Activity::Listening && self.pending.is_none())
            {
                "DETACH"
            } else {
                command
            };
            writeln!(pipe, "{command}")?;
        }
        self.pending = None;
        self.input = Input::Stopped;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn desktop_changed(&mut self, state: &str) {
        if state != "OPEN" {
            self.pending = None;
            if matches!(self.activity, Activity::Sharing | Activity::Starting) {
                let _ = self.stop(false);
                return;
            }
        }
        if let Input::Running(pipe) = &mut self.input {
            let _ = writeln!(pipe, "DESKTOP {state}");
        }
    }

    fn close_window(&mut self) -> std::io::Result<()> {
        if self.activity == Activity::Starting && !self.closing {
            if let Input::Running(pipe) = &mut self.input {
                writeln!(pipe, "CLOSE_WINDOW")?;
                self.closing = true;
            } else {
                self.input = Input::Stopped;
            }
        }
        Ok(())
    }
}

// Only a running, persistent listener needs an in-place policy update.
// A one-shot control or watch ticket never consults desktop credentials.
pub fn check_edit(
    sessions: &crate::Sessions,
    change: &crate::policy_edit::Change,
    edit_id: Option<u64>,
) -> Result<bool, String> {
    crate::policy_edit::check(edit_id)?;
    let Some(host) = sessions.host.as_ref() else {
        return Ok(false);
    };
    if host.activity == Activity::Hosting && edit_id.is_none() {
        return Err("请在本机修改远程访问设置".into());
    }
    if host.pending.is_some()
        || host.closing
        || host.applying.is_some()
        || !matches!(host.input, Input::Running(_))
    {
        return Err("请先处理当前请求或等待会话就绪".into());
    }
    match change {
        crate::policy_edit::Change::Reset => return Err("撤销全部授权前请先断开被控或分享".into()),
        crate::policy_edit::Change::Save { listen, .. }
            if host.standby && !host_access::same_network(listen) =>
        {
            return Err("切换监听网卡前请先停止被控".into())
        }
        _ => {}
    }
    Ok(host.standby)
}

pub fn refresh(
    mut sessions: std::sync::MutexGuard<'_, crate::Sessions>,
    standby: bool,
) -> Result<(), String> {
    clear_retry();
    if !standby {
        return Ok(());
    }
    let serial = mini_core::host_policy::request_seed();
    let host = sessions.host.as_mut().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut send = || -> Result<()> {
        let update = host_access::desktop_update(serial)?;
        let payload = serde_json::to_string(&update)?;
        writeln!(host.pipe().map_err(anyhow::Error::msg)?, "POLICY {payload}")?;
        Ok(())
    };
    if send().is_err() {
        let _ = host.stop(false);
        return Err("配置已保存，更新监听失败，正在停止被控".into());
    }
    host.applying = Some((serial, tx));
    drop(sessions);
    if rx.recv_timeout(std::time::Duration::from_secs(5)).is_err() {
        if let Some(host) = SESSION.lock().unwrap().host.as_mut() {
            if host.applying.as_ref().is_some_and(|(n, _)| *n == serial) {
                let _ = host.stop(false);
            }
        }
        return Err("配置已保存，监听未确认更新，已请求停止原监听".into());
    }
    Ok(())
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub fn close_window(expected: u64) -> Result<(), String> {
    let mut sessions = SESSION.lock().map_err(|_| "无法读取会话状态")?;
    // A delayed system-close request must never cancel the next connection.
    if expected == generation() {
        if let Some(host) = sessions.host.as_mut() {
            host.close_window()
                .map_err(|_| "无法取消连接，请检查会话状态")?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn show_control_request(app: tauri::AppHandle) -> Result<(), String> {
    if !crate::desktop_available() || host_access::check_enabled().is_err() {
        return Err("本机无法接收控制请求".into());
    }
    tray::show(&app);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    Standby,
}

#[tauri::command]
pub fn share(
    window: tauri::Window,
    ip: std::net::Ipv4Addr,
    access: Option<DesktopMode>,
    watch: Option<serde_json::Value>,
    request: Option<serde_json::Value>,
    status: tauri::ipc::Channel<String>,
) -> Result<(), String> {
    if access.is_some() as u8 + watch.is_some() as u8 + request.is_some() as u8 != 1 {
        return Err("被控方式冲突".into());
    }
    let activity = if access == Some(DesktopMode::Standby) {
        Activity::Listening
    } else {
        Activity::Starting
    };
    let combined = {
        let mut sessions = SESSION
            .try_lock()
            .map_err(|_| "正在更新或启动会话，请稍后再试")?;
        if !sessions.can_host(watch.is_some()) || EXITING.load(Ordering::SeqCst) {
            return Err("请先结束当前会话或等待退出".into());
        }
        let mut host = Session::new(activity);
        host.standby = access.is_some();
        host.watch = watch.is_some();
        sessions.host = Some(host);
        GENERATION.fetch_add(1, Ordering::Release);
        sessions.activity()
    };
    let clear = ClearSession(window.app_handle().clone(), None);
    tray::activity(window.app_handle(), combined);
    let events = status.clone();
    let worker = tauri::async_runtime::spawn_blocking(move || {
        let _clear = clear;
        let result = share_worker(window, ip, access, watch, request, &events);
        if SESSION
            .lock()
            .unwrap()
            .host
            .as_ref()
            .is_some_and(|s| s.pause_on_exit)
        {
            let event = if host_access::save_pause(true).is_ok() {
                "PAUSED"
            } else {
                "ACCESS_ERROR"
            };
            let _ = events.send(event.to_owned());
        }
        result
    });
    // Keep notifications, including completion, ordered on one channel.
    tauri::async_runtime::spawn(async move {
        let end = match worker.await {
            Ok(Ok(())) => "HOST_ENDED".to_owned(),
            Ok(Err(e)) => format!("HOST_ERROR {e}"),
            Err(_) => "HOST_ERROR 被控任务异常结束".to_owned(),
        };
        let _ = status.send(end);
    });
    Ok(())
}

fn share_worker(
    window: tauri::Window,
    ip: std::net::Ipv4Addr,
    access: Option<DesktopMode>,
    watch: Option<serde_json::Value>,
    request: Option<serde_json::Value>,
    status: &tauri::ipc::Channel<String>,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    ensure!(
        desktop::local().addresses.contains(&ip),
        "请重新选择本机 IPv4 地址"
    );
    let standby = access == Some(DesktopMode::Standby);
    let viewing = watch.is_some();
    let requested = request.is_some();
    if let Some(request) = request.as_ref() {
        let remote = serde_json::from_value(request["remote"].clone())?;
        mini_core::control::direction::Direction::Incoming.check(
            remote,
            false,
            request["expected"].as_str(),
        )?;
    }
    #[cfg(target_os = "linux")]
    if let Some(request) = request.as_ref() {
        host_access::check_request_source(request)?;
    }
    let mut policy = match watch.or(request) {
        Some(v) => {
            host_access::check_enabled()?;
            v
        }
        None => host_access::policy(ip)?,
    };
    let ticket = RETRY.lock().unwrap().take();
    #[cfg(windows)]
    ensure!(crate::desktop_available(), "请先解锁本机");
    #[cfg(target_os = "linux")]
    crate::linux::prepare_host(&mut policy, standby)?;
    let routed = !viewing && host_access::use_service(ip)?;
    ensure!(!standby || routed, "请先安装并启用远控服务");
    if standby {
        if let Some((key, at)) = ticket {
            let remaining = RETRY_TTL.saturating_sub(at.elapsed()).as_millis() as u64;
            if remaining > 0 {
                policy["retry"] = key.into();
                policy["retry_ms"] = remaining.into();
            }
        }
    }
    if SESSION.lock().unwrap().host.as_ref().unwrap().stopped() {
        return Ok(());
    }
    #[cfg(windows)]
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(target_os = "linux")]
    let mut command = crate::linux::bridge();
    command.arg("--host").arg(ip.to_string()).arg(if viewing {
        "--watch"
    } else if requested {
        "--request"
    } else {
        "--access"
    });
    if routed {
        #[cfg(windows)]
        command.arg("--service-ui");
        #[cfg(unix)]
        command.arg("--routed");
    }
    let mut worker = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = worker.stdin.take().unwrap();
    let prepare = || -> Result<bool> {
        writeln!(pipe, "{policy}")?;
        let clipboard = CLIPBOARD.lock().unwrap();
        let mut guard = SESSION.lock().unwrap();
        let host = guard.host.as_mut().unwrap();
        if host.stopped() {
            return Ok(false);
        }
        #[cfg(target_os = "linux")]
        {
            let state = crate::linux::desktop_state();
            ensure!(
                state.state == "OPEN" || (standby && state.state == "LOCKED"),
                "桌面状态已变化"
            );
            if standby {
                ensure!(policy["login_session"] == serde_json::json!(state.session));
            }
            writeln!(pipe, "DESKTOP {}", state.state)?;
        }
        host.input = Input::Running(pipe);
        if clipboard.enabled {
            host.apply_clipboard(clipboard.wire(false))?;
        }
        Ok(true)
    };
    match prepare() {
        Ok(true) => {}
        result => {
            let _ = worker.kill();
            let _ = worker.wait();
            return result.map(|_| ());
        }
    }
    for mut line in BufReader::new(worker.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
    {
        if let Some(serial) = line.strip_prefix("POLICY_APPLIED ") {
            if let Some(host) = SESSION.lock().unwrap().host.as_mut() {
                if host
                    .applying
                    .as_ref()
                    .is_some_and(|(n, _)| serial.parse().ok() == Some(*n))
                {
                    let _ = host.applying.take().unwrap().1.send(());
                }
            }
            continue;
        }
        if let Some(key) = line.strip_prefix("RETRY_ALLOWED ") {
            if standby && mini_core::access::valid_key(key) && crate::desktop_available() {
                *RETRY.lock().unwrap() = Some((key.to_owned(), Instant::now()));
            }
            continue;
        }
        if let Some(grant) = line.strip_prefix("PERSIST ") {
            let mut guard = SESSION.lock().unwrap();
            let host = guard.host.as_mut().unwrap();
            let fields: Vec<_> = grant.splitn(3, ' ').collect();
            let [id, key, name] = fields.as_slice() else {
                let _ = host.stop(false);
                continue;
            };
            let expected = !host.closing
                && !host.stopped()
                && host
                    .pending
                    .take()
                    .is_some_and(|p| id.parse().is_ok_and(|i| p.matches_grant(i, key, name)));
            let saved = expected
                && matches!(worker.try_wait(), Ok(None))
                && host_access::grant(key, name).is_ok();
            let reply = if saved { "SAVED" } else { "NO" };
            if let Ok(pipe) = host.pipe() {
                if writeln!(pipe, "{reply} {id}").is_err() {
                    let _ = host.stop(false);
                }
            }
            drop(guard);
            let _ = status.send(if saved { "GRANTED" } else { "GRANT_FAILED" }.to_owned());
            continue;
        }
        if let Some(key) = line.strip_prefix("SUSPEND ") {
            let saved = {
                let _guard = SESSION.lock().unwrap();
                host_access::pause(key)
            };
            if saved.is_err() {
                let _ = status.send("ACCESS_ERROR".to_owned());
            } else {
                let _ = status.send("ACCESS_CHANGED".to_owned());
            }
            continue;
        }
        if line == "CLOSING" {
            continue;
        }
        #[cfg(windows)]
        if standby && (line == "READY" || line.starts_with("ADMITTED ")) {
            crate::update::confirm_start(true);
        }
        if line == "READY" && standby {
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.activity = Activity::Listening;
                active.pending = None;
            }
            let activity = SESSION.lock().unwrap().activity();
            tray::activity(window.app_handle(), activity);
        }
        if line.starts_with("APPROVE ") {
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                if active.stopped() || active.closing {
                    continue;
                }
                let Ok(review) = Review::parse(&line) else {
                    let _ = active.stop(false);
                    continue;
                };
                active.pending = Some(review);
            }
            let mut parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() >= 5 && mini_core::access::valid_key(parts[3]) {
                parts[3] = "trusted";
                line = parts.join(" ");
            }
            tray::show(window.app_handle());
        } else if line == "REJECTED" || line.starts_with("REJECTED ") {
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.pending = None;
            }
        } else if line.starts_with("ADMITTED ") {
            if let Some((prefix, key)) = line.rsplit_once(' ') {
                if mini_core::access::valid_key(key) {
                    line = format!("{prefix} trusted");
                }
            }
            let activity = if viewing {
                Activity::Sharing
            } else {
                Activity::Hosting
            };
            if let Some(active) = SESSION.lock().unwrap().host.as_mut() {
                active.activity = activity;
                active.pending = None;
                active.closing = false;
            }
            let combined = SESSION.lock().unwrap().activity();
            tray::activity(window.app_handle(), combined);
        }
        if status.send(line).is_err() {
            if let Ok(mut guard) = SESSION.lock() {
                if let Some(active) = guard.host.as_mut() {
                    let _ = active.stop(false);
                }
            }
            break;
        }
    }
    // EOF or a failed channel write leaves no way to review incoming
    // requests. Reap a stuck worker before releasing its session slot.
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    let result = loop {
        if let Some(result) = worker.try_wait()? {
            break result;
        }
        if Instant::now() >= deadline {
            let _ = worker.kill();
            worker.wait()?;
            mini_core::telemetry::log("host_unresponsive", serde_json::json!({}));
            anyhow::bail!("被控进程未响应，已停止。请重新连接");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    ensure!(
        result.success(),
        "被控会话已停止，请检查网卡、端口及系统视频编码支持"
    );
    Ok(())
}

fn notify_clipboard(settings: &Sharing) -> Result<(), String> {
    let mut sessions = SESSION.lock().map_err(|_| "无法读取会话")?;
    let state = settings.wire(true);
    for viewer in sessions.viewers.values_mut().filter(|v| !v.watch) {
        if let Some(pipe) = &mut viewer.pipe {
            let _ = writeln!(pipe, "CLIPBOARD {state}");
        }
    }
    if let Some(active) = sessions.host.as_mut() {
        if active.apply_clipboard(settings.wire(false)).is_err() {
            // Drop a broken pipe so the worker cannot keep a stale grant.
            active.input = Input::Stopped;
            return Err("无法通知被控进程，正在结束本次被控".into());
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn clipboard_options(
    options: Option<ClipboardOptions>,
) -> Result<ClipboardOptions, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut current = CLIPBOARD.lock().map_err(|_| "无法读取剪贴板设置")?;
        if let Some(next) = options {
            // Apply revocations before disk I/O. Never enable a new permission
            // until it has been saved successfully.
            let restricted = ClipboardOptions {
                files: current.options.files && next.files,
                auto_download: current.options.auto_download && next.auto_download,
            };
            if restricted != current.options {
                current.options = restricted;
                notify_clipboard(&current)?;
            }
            mini_core::storage::save_clipboard_options(next)
                .map_err(|_| "无法保存文件共享设置，重启后请检查")?;
            if next != current.options {
                current.options = next;
                notify_clipboard(&current)?;
            }
        }
        Ok(current.options)
    })
    .await
    .map_err(|_| "剪贴板设置服务异常")?
}

#[tauri::command]
pub async fn clipboard_setting(enabled: Option<bool>) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut current = CLIPBOARD.lock().map_err(|_| "无法读取剪贴板设置")?;
        let Some(enabled) = enabled else {
            return Ok(current.enabled);
        };
        if enabled {
            mini_core::storage::save_clipboard_sharing(true)
                .map_err(|_| "无法保存设置，未开启剪贴板共享")?;
            current.enabled = true;
            notify_clipboard(&current)?;
        } else {
            // Revoke before disk I/O, including when the database is busy.
            current.enabled = false;
            let notified = notify_clipboard(&current);
            mini_core::storage::save_clipboard_sharing(false)
                .map_err(|_| "本次运行已关闭共享，重启后请检查剪贴板设置")?;
            notified?;
        }
        Ok(enabled)
    })
    .await
    .map_err(|_| "剪贴板设置服务异常")?
}

#[tauri::command]
pub fn approve_share(request: u64, allow: bool, trust: Option<bool>) -> Result<(), String> {
    let mut session = SESSION.lock().map_err(|_| "无法读取会话状态")?;
    let active = session.host.as_mut().ok_or("请求已结束")?;
    if active.closing || active.stopped() || allow && !crate::desktop_available() {
        return Err("请求已结束或桌面已锁定".into());
    }
    let review = active.pending.as_ref().ok_or("请求已结束")?;
    let decision = review
        .decision(request, allow, trust.unwrap_or(false))
        .map_err(|_| "请求已过期或不支持该授权")?;
    writeln!(active.pipe()?, "{decision} {request}").map_err(|_| "请求已结束")?;
    active.pending.as_mut().unwrap().mark_sent(decision);
    Ok(())
}

#[tauri::command]
pub fn disconnect_peer(id: u64) -> Result<(), String> {
    let mut session = SESSION.try_lock().map_err(|_| "会话繁忙，请重试")?;
    let host = session
        .host
        .as_mut()
        .filter(|s| matches!(s.activity, Activity::Hosting | Activity::Sharing))
        .ok_or("被控会话已结束")?;
    writeln!(host.pipe()?, "DISCONNECT {id}").map_err(|_| "无法断开此连接".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_updates_the_same_pipe_and_skips_watch_sessions() {
        // Echo worker commands without accessing the desktop or its clipboard.
        #[cfg(windows)]
        let mut echo = std::process::Command::new("findstr.exe");
        #[cfg(windows)]
        echo.arg("CLIPBOARD");
        #[cfg(unix)]
        let mut echo = std::process::Command::new("cat");
        let mut child = echo
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut host = Session::new(Activity::Listening);
        host.input = Input::Running(child.stdin.take().unwrap());
        host.apply_clipboard("ON").unwrap();
        host.activity = Activity::Hosting;
        host.apply_clipboard("OFF").unwrap();
        host.apply_clipboard("ON").unwrap();
        host.watch = true;
        host.activity = Activity::Starting;
        host.apply_clipboard("ON").unwrap();
        host.activity = Activity::Sharing;
        host.apply_clipboard("ON").unwrap();
        drop(host);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["CLIPBOARD ON", "CLIPBOARD OFF", "CLIPBOARD ON"]
        );
    }

    #[test]
    fn close_only_cancels_the_first_connection() {
        let mut pending = Session::new(Activity::Starting);
        pending.close_window().unwrap();
        assert!(pending.stopped());
        for activity in [Activity::Listening, Activity::Hosting, Activity::Sharing] {
            let mut host = Session::new(activity);
            host.close_window().unwrap();
            assert!(!host.stopped());
            host.stop(false).unwrap();
            assert!(host.stopped());
        }
    }

    #[test]
    fn close_waits_for_a_busy_session_and_ignores_stale_requests() {
        let mut guard = SESSION.lock().unwrap();
        assert!(guard.idle());
        guard.host = Some(Session::new(Activity::Starting));
        let current = generation();
        let pending = std::thread::spawn(move || close_window(current));
        drop(guard);
        pending.join().unwrap().unwrap();
        let mut guard = SESSION.lock().unwrap();
        assert!(guard.host.take().unwrap().stopped());
        guard.host = Some(Session::new(Activity::Starting));
        GENERATION.fetch_add(1, Ordering::Release);
        drop(guard);
        close_window(current).unwrap();
        assert!(!SESSION.lock().unwrap().host.take().unwrap().stopped());
    }

    #[test]
    fn an_approval_is_not_an_idle_listener() {
        let mut host = Session::new(Activity::Listening);
        assert!(host.listening());
        host.pending = Some(Review::parse("APPROVE once 192.168.1.2 password 1").unwrap());
        assert!(!host.listening());
    }
}
