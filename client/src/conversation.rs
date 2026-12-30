use mini_core::chat::Hub;
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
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
pub fn receive_folder(create: bool) -> Result<PathBuf, String> {
    mini_core::files::receive_folder(create).map_err(|e| e.to_string())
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
            "请检查设备地址或会话状态"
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
