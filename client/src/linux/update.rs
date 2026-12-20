//! Keep the verified release metadata and staging directory outside the WebView.
use super::rpc;
use serde_json::{json, Value};
use std::sync::Mutex;
static CHECKED: Mutex<Option<Value>> = Mutex::new(None);
static READY: Mutex<Option<(Value, tempfile::TempDir)>> = Mutex::new(None);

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
    rpc(
        "--download-update",
        json!({"release":release,"directory":dir.path()}),
    )
    .await?;
    *READY.lock().unwrap() = Some((release, dir));
    Ok(())
}
#[tauri::command]
pub fn discard_update() {
    READY.lock().unwrap().take();
}
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, version: String) -> Result<(), String> {
    let (release, dir) = READY
        .lock()
        .unwrap()
        .take()
        .filter(|(r, _)| r["version"] == version)
        .ok_or("请重新下载更新")?;
    {
        let guard = crate::SESSION.try_lock().map_err(|_| "会话繁忙")?;
        if !guard.idle() || !super::chat_available() {
            return Err("请先解锁并结束会话".into());
        }
        crate::EXITING.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let result = rpc(
        "--install-update",
        json!({"release":release,"directory":dir.path()}),
    )
    .await;
    drop(dir);
    if let Err(e) = result {
        crate::EXITING.store(false, std::sync::atomic::Ordering::SeqCst);
        return Err(e);
    }
    app.restart()
}
