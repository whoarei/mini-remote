//! Deliver commands to the same UI state machine as buttons and tray actions.
use serde_json::{json, Value};
use std::sync::{mpsc, Mutex, Once};
use tauri::ipc::Channel;

static UI: Mutex<Option<Channel<Value>>> = Mutex::new(None);
static PENDING: Mutex<Option<(u64, mpsc::Sender<Value>)>> = Mutex::new(None);
static START: Once = Once::new();

#[tauri::command]
pub fn cli_register(channel: Channel<Value>) {
    *UI.lock().unwrap() = Some(channel);
    START.call_once(|| {
        std::thread::spawn(|| {
            if mrctl::pipe::serve(dispatch).is_err() {
                mini_core::telemetry::log("cli_unavailable", json!({}));
            }
        });
    });
}

fn dispatch(request: Value) -> Value {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    *PENDING.lock().unwrap() = Some((id, tx));
    let ui = UI.lock().unwrap().clone().unwrap();
    let sent = ui.send(json!({"id":id,"request":request})).is_ok();
    let reply = if sent {
        rx.recv_timeout(std::time::Duration::from_secs(8)).ok()
    } else {
        None
    };
    PENDING.lock().unwrap().take();
    reply.unwrap_or_else(|| json!({"error":"ipc","message":"主窗口未响应，请检查状态后再试"}))
}

#[tauri::command]
pub fn cli_reply(id: u64, response: Value) {
    if let Some((pending, tx)) = PENDING.lock().unwrap().as_ref() {
        if *pending == id {
            let _ = tx.send(response);
        }
    }
}

#[tauri::command]
pub fn cli_show(app: tauri::AppHandle) {
    crate::tray::show(&app);
}

#[tauri::command]
pub fn cancel_invite() -> Result<(), String> {
    use std::io::Write;
    let mut session = crate::SESSION.try_lock().map_err(|_| "会话繁忙")?;
    let active = session
        .as_mut()
        .filter(|s| {
            matches!(
                s.activity,
                crate::Activity::Inviting | crate::Activity::Hosting
            )
        })
        .ok_or("邀请已结束")?;
    writeln!(active.pipe, "CANCEL_INVITE").map_err(|_| "无法取消邀请".into())
}
