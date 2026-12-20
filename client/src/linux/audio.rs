use serde_json::{json, Value};
#[tauri::command]
pub async fn audio_settings() -> Result<Value, String> {
    super::rpc("--audio-settings", Value::Null).await
}
#[tauri::command]
pub async fn save_audio(config: mini_core::audio::Config) -> Result<(), String> {
    super::rpc("--audio-save", json!(config)).await.map(|_| ())
}
