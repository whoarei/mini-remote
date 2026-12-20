use crate::linux::rpc;
use serde_json::{json, Value};
use std::path::PathBuf;

#[tauri::command]
pub async fn chat_paste_files() -> Result<Value, String> {
    rpc("--paste-files", Value::Null).await
}
#[tauri::command]
pub async fn choose_chat_files(images: bool) -> Result<Value, String> {
    rpc("--choose", json!({"images":images})).await
}
#[tauri::command]
pub async fn chat_save_as(name: String) -> Result<Value, String> {
    if name.contains(['/', '\0']) || matches!(name.as_str(), "" | "." | "..") {
        return Err("无效文件名".into());
    }
    rpc("--save-as", json!({"name":name})).await
}
#[tauri::command]
pub fn reveal_chat_file(app: tauri::AppHandle, path: Option<PathBuf>) -> Result<(), String> {
    let dir = match path {
        None => super::receive_folder(app, true)?,
        Some(p) if p.is_absolute() && p.symlink_metadata().is_ok_and(|m| m.is_file()) => {
            p.parent().ok_or("找不到目录")?.to_owned()
        }
        _ => return Err("文件已移动或删除".into()),
    };
    std::process::Command::new("xdg-open")
        .arg(dir)
        .spawn()
        .map_err(|_| "无法打开接收目录")?;
    Ok(())
}
