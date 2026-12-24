use mini_core::{
    host_policy::{DeviceAction, DeviceEdit},
    local_edit::{Guard, Signal},
};
use serde::Deserialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Save {
        listen: mini_core::network::Listen,
        enabled: bool,
        trust: Option<bool>,
        #[serde(default)]
        edits: Vec<DeviceEdit>,
        password: String,
    },
    Device {
        id: String,
        action: DeviceAction,
    },
    Reset,
}

const SETTLE: Duration = Duration::from_millis(600);
const TIMEOUT: Duration = Duration::from_secs(120);
struct Editor {
    id: u64,
    started: Instant,
    _pause: Guard,
    _cancel: std::sync::mpsc::Sender<()>,
}
static EDITOR: Mutex<Option<Editor>> = Mutex::new(None);

#[tauri::command]
pub fn remote_input_active() -> bool {
    Signal::Controller.present()
}

#[tauri::command]
pub async fn begin_local_edit() -> Result<u64, String> {
    if !crate::desktop_available() {
        return Err("请先解锁本机".into());
    }
    let id = mini_core::host_policy::request_seed();
    let pause = Signal::Editing
        .hold()
        .map_err(|_| "无法暂停远程输入，未开放编辑")?;
    let (cancel, closed) = std::sync::mpsc::channel();
    *EDITOR.lock().unwrap() = Some(Editor {
        id,
        started: Instant::now(),
        _pause: pause,
        _cancel: cancel,
    });
    // Release even if the WebView hangs or is reloaded.
    std::thread::spawn(move || {
        if matches!(
            closed.recv_timeout(TIMEOUT),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            end_local_edit(id);
        }
    });
    tauri::async_runtime::spawn_blocking(move || std::thread::sleep(SETTLE))
        .await
        .map_err(|_| "无法暂停远程输入")?;
    if let Err(reason) = check(Some(id)) {
        end_local_edit(id);
        return Err(reason);
    }
    Ok(id)
}

#[tauri::command]
pub fn end_local_edit(id: u64) {
    let mut editor = EDITOR.lock().unwrap();
    if editor.as_ref().is_some_and(|e| e.id == id) {
        editor.take();
    }
}

pub fn check(edit_id: Option<u64>) -> Result<(), String> {
    #[cfg(windows)]
    let unlocked = crate::desktop_available();
    #[cfg(unix)]
    let unlocked = crate::linux::chat_available();
    if !unlocked {
        return Err("请先解锁本机".into());
    }
    let editor = EDITOR.lock().unwrap();
    let valid = editor.as_ref().map(|e| (e.id, e.started.elapsed()));
    if permits(
        edit_id,
        valid,
        remote_input_active(),
        Signal::Editing.present(),
    ) {
        return Ok(());
    }
    Err("请在本机点击「在本机修改」后再操作".into())
}

fn permits(
    edit_id: Option<u64>,
    editor: Option<(u64, Duration)>,
    controlled: bool,
    paused: bool,
) -> bool {
    match (edit_id, editor) {
        (Some(id), Some((expected, elapsed))) => {
            id == expected && (SETTLE..TIMEOUT).contains(&elapsed) && paused
        }
        (None, None) => !controlled,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_controller_cannot_write_or_reuse_a_local_edit() {
        let live = Some((7, SETTLE));
        assert!(permits(None, None, false, false));
        assert!(!permits(None, None, true, false));
        assert!(!permits(None, live, true, true));
        assert!(!permits(Some(7), Some((7, Duration::ZERO)), true, true));
        assert!(!permits(Some(7), Some((7, TIMEOUT)), true, true));
        assert!(!permits(Some(7), live, true, false));
        assert!(!permits(Some(8), live, true, true));
        assert!(!permits(Some(7), None, false, false));
        assert!(permits(Some(7), live, true, true));
    }
}
