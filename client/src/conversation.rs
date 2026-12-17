use mini_core::chat::Hub;
use serde_json::Value;
use std::sync::Arc;
use tauri::Manager;
#[tauri::command]
pub fn receive_folder(app: tauri::AppHandle) -> Result<String, String> {
    app.path()
        .download_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| "请选择接收目录".into())
}
#[tauri::command]
pub fn chat(
    hub: tauri::State<'_, Arc<Hub>>,
    request: Value,
    events: tauri::ipc::Channel<Value>,
) -> Result<(), String> {
    hub.command(
        request,
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    )
    .map_err(|_| "请检查接收开关、局域网地址或会话状态".into())
}
#[tauri::command]
pub fn chat_action(hub: tauri::State<'_, Arc<Hub>>, request: Value) -> Result<(), String> {
    if matches!(request["op"].as_str(), Some("listen" | "connect")) {
        return Err("需要事件通道".into());
    }
    hub.command(request, Arc::new(|_| {}))
        .map_err(|_| "会话不可用".into())
}
