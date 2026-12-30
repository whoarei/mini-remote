//! Keep the verified release metadata and staging directory outside the WebView.
use super::rpc;
use anyhow::{ensure, Context, Result};
use mini_core::telemetry::upgrade;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::Mutex,
};
static CHECKED: Mutex<Option<Value>> = Mutex::new(None);
struct Staged {
    release: Value,
    previous: Value,
    dir: tempfile::TempDir,
}
static READY: Mutex<Option<Staged>> = Mutex::new(None);
static ARMED: Mutex<Option<(String, Child)>> = Mutex::new(None);

#[tauri::command]
pub async fn check_update() -> Result<Value, String> {
    let release = rpc("--check-update", Value::Null).await?;
    let answer = json!({"current":env!("CARGO_PKG_VERSION"),"available":!release.is_null(),
        "latest":release["version"],"package":"deb"});
    *CHECKED.lock().unwrap() = (!release.is_null()).then_some(release);
    Ok(answer)
}
#[tauri::command]
pub async fn prepare_update(version: String, package: String) -> Result<(), String> {
    let release = CHECKED
        .lock()
        .unwrap()
        .clone()
        .filter(|r| r["version"] == version && package == "deb")
        .ok_or("请重新检查更新")?;
    let dir = tempfile::tempdir().map_err(|_| "无法创建临时目录")?;
    upgrade("upgrade_phase", "download", "started", None);
    let previous = rpc(
        "--download-update",
        json!({"release":release,"directory":dir.path()}),
    )
    .await
    .inspect_err(|_| upgrade("upgrade_failed", "download", "prepare_failed", None))?;
    *READY.lock().unwrap() = Some(Staged {
        release,
        previous,
        dir,
    });
    Ok(())
}
#[tauri::command]
pub fn discard_update() {
    READY.lock().unwrap().take();
    if let Some((_, mut worker)) = ARMED.lock().unwrap().take() {
        upgrade("upgrade_cancelled", "await_commit", "no_commit", None);
        drop(worker.stdin.take());
        std::thread::spawn(move || worker.wait());
    }
}

fn authorize(version: String) -> Result<()> {
    let staged = READY.lock().unwrap().take().context("请重新下载更新")?;
    ensure!(
        staged.release["version"] == version
            && staged.previous["version"] == env!("CARGO_PKG_VERSION"),
        "版本已变化"
    );
    ensure!(super::chat_available(), "请先解锁桌面");
    ensure!(
        matches!(super::host_access::service_status(), "ready" | "absent"),
        "请检查远控服务和管理账户"
    );
    let mut cmd = Command::new("/usr/bin/pkexec");
    cmd.args([
        "--disable-internal-agent",
        "/usr/lib/mini-remote/install-update",
        "--prepare",
    ]);
    let mut files = vec![];
    for metadata in [&staged.release, &staged.previous] {
        let v = metadata["version"].as_str().context("版本无效")?;
        let hash = metadata["sha256"].as_str().context("摘要无效")?;
        let size = metadata["size"].as_u64().context("长度无效")?;
        ensure!(
            v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
                && (1..=128 * 1024 * 1024).contains(&size),
            "更新包无效"
        );
        cmd.args([v, hash, &size.to_string()]);
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            _ => anyhow::bail!("当前架构没有可用的安装包"),
        };
        let f = std::fs::File::open(
            staged
                .dir
                .path()
                .join(format!("mini-remote_{v}_{arch}.deb")),
        )?;
        ensure!(f.metadata()?.len() == size, "安装包已变化");
        files.push((f, size));
    }
    upgrade("upgrade_phase", "authorization", "started", None);
    let mut worker = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    let prepared = (|| -> Result<()> {
        for (f, n) in files {
            ensure!(std::io::copy(&mut f.take(n), worker.stdin.as_mut().unwrap())? == n);
        }
        let mut line = String::new();
        BufReader::new(worker.stdout.take().unwrap()).read_line(&mut line)?;
        ensure!(line.trim() == "READY");
        Ok(())
    })();
    if prepared.is_err() {
        drop(worker.stdin.take());
        let code = worker.wait()?.code();
        upgrade("upgrade_failed", "authorization", "helper_not_ready", code);
        if matches!(code, Some(126 | 127)) {
            anyhow::bail!("未获得管理员授权，已取消安装")
        }
        anyhow::bail!("安装助手未就绪，请检查软件包、系统服务和磁盘空间")
    }
    upgrade("upgrade_phase", "await_commit", "ready", None);
    *ARMED.lock().unwrap() = Some((version, worker));
    Ok(())
}

#[tauri::command]
pub async fn authorize_update(version: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || authorize(version))
        .await
        .map_err(|_| "无法启动安装助手")?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, version: String) -> Result<(), String> {
    let (target, mut child) = ARMED.lock().unwrap().take().ok_or("请重新授权")?;
    {
        let guard = crate::SESSION.try_lock().map_err(|_| "会话繁忙")?;
        if target != version || !guard.idle() || !super::chat_available() {
            return Err("版本或会话状态已变化，已取消安装".into());
        }
        crate::EXITING.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let status = tauri::async_runtime::spawn_blocking(move || {
        upgrade("upgrade_phase", "install", "started", None);
        writeln!(child.stdin.take().unwrap(), "INSTALL")?;
        child.wait()
    })
    .await;
    match status {
        Ok(Ok(code)) if code.success() => {
            let _ = Command::new("/usr/bin/systemctl")
                .args(["--user", "try-restart", "mini-remote-desktop.service"])
                .status();
            upgrade("upgrade_success", "install", "confirmed", code.code());
            app.restart()
        }
        result => {
            crate::EXITING.store(false, std::sync::atomic::Ordering::SeqCst);
            let code = result.ok().and_then(Result::ok).and_then(|s| s.code());
            if code == Some(3) {
                upgrade("upgrade_restored", "rollback", "previous_package", code);
                Err("安装未完成，已恢复原版本，请重新连接".into())
            } else {
                upgrade(
                    "upgrade_failed",
                    "install",
                    "install_or_recovery_failed",
                    code,
                );
                Err("安装或恢复失败，请检查系统软件包和远控服务".into())
            }
        }
    }
}
