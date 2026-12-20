use mini_core::chat::Hub;
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use tauri::Manager;
#[cfg(windows)]
pub mod files;
#[cfg(target_os = "linux")]
#[path = "linux/files.rs"]
pub mod files;

#[tauri::command]
pub fn chat_file_bytes(
    hub: tauri::State<'_, Arc<Hub>>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .ok_or("附件参数无效")
    };
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("附件数据无效".into());
    };
    hub.file_bytes(
        header("x-chat-sid")?,
        header("x-chat-id")?,
        header("x-chat-offset")?
            .parse()
            .map_err(|_| "附件偏移无效")?,
        bytes,
    )
    .map_err(|_| "无法读取附件，请重新发送".into())
}

#[tauri::command]
pub fn receive_folder(app: tauri::AppHandle, create: bool) -> Result<PathBuf, String> {
    let dir = if let Some(Value::String(folder)) = mini_core::storage::value("receive_directory") {
        let path = PathBuf::from(folder);
        if !path.is_absolute() || !path.is_dir() {
            return Err("接收目录不可用，请更改目录或另存为".into());
        }
        path
    } else {
        app.path()
            .document_dir()
            .map_err(|_| "无法获取系统文档目录，请使用另存为")?
            .join("mini-remote")
            .join("received")
    };
    if create {
        std::fs::create_dir_all(&dir).map_err(|_| "无法创建默认接收目录，请使用另存为")?;
    }
    Ok(dir)
}
#[tauri::command]
pub fn chat(
    hub: tauri::State<'_, Arc<Hub>>,
    request: Value,
    events: tauri::ipc::Channel<Value>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if !crate::linux::chat_available() {
        return Err("桌面已锁定，解锁后再试".into());
    }
    let adding = request["op"] == "direct_add";
    hub.command(
        check_consent(request),
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    )
    .map_err(|_| {
        if adding {
            "请等待上一条添加请求结束"
        } else {
            "请检查局域网地址或会话状态"
        }
        .into()
    })
}
fn check_consent(mut request: Value) -> Value {
    if request["op"] == "direct_reply"
        && request["allow"] == true
        && (!crate::desktop_available() || crate::host_access::check_enabled().is_err())
    {
        request["allow"] = Value::Bool(false);
    }
    request
}
#[tauri::command]
pub fn chat_action(hub: tauri::State<'_, Arc<Hub>>, request: Value) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if !crate::linux::chat_available() {
        return Err("桌面已锁定".into());
    }
    if matches!(
        request["op"].as_str(),
        Some("listen" | "connect" | "save_copy" | "direct_add")
    ) {
        return Err("需要事件通道".into());
    }
    hub.command(check_consent(request), Arc::new(|_| {}))
        .map_err(|_| "会话不可用".into())
}
