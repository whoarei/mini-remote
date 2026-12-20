//! Deliver commands to the same UI state machine as buttons and tray actions.
use serde_json::{json, Value};
use std::sync::{mpsc, Mutex, Once};
use tauri::ipc::Channel;

static UI: Mutex<Option<Channel<Value>>> = Mutex::new(None);
static PENDING: Mutex<Option<(u64, mpsc::Sender<Value>)>> = Mutex::new(None);
static START: Once = Once::new();
struct Feed {
    snapshot: Vec<u8>,
    listeners: Vec<mpsc::SyncSender<Vec<u8>>>,
}
static FEED: Mutex<Feed> = Mutex::new(Feed {
    snapshot: Vec::new(),
    listeners: Vec::new(),
});

fn subscribe() -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel(64);
    let mut feed = FEED.lock().unwrap();
    feed.listeners
        .retain(|sender| sender.try_send(vec![b'\n']).is_ok());
    if !feed.snapshot.is_empty() {
        let _ = tx.try_send(feed.snapshot.clone());
    }
    feed.listeners.push(tx);
    rx
}

#[tauri::command]
pub fn cli_publish(state: Value) {
    let mut bytes = state.to_string().into_bytes();
    bytes.push(b'\n');
    let mut feed = FEED.lock().unwrap();
    if feed.snapshot != bytes {
        feed.listeners
            .retain(|tx| tx.try_send(bytes.clone()).is_ok());
        feed.snapshot = bytes;
    }
}

#[tauri::command]
pub fn cli_register(channel: Channel<Value>) {
    *UI.lock().unwrap() = Some(channel);
    START.call_once(|| {
        std::thread::spawn(|| {
            #[cfg(target_os = "linux")]
            if crate::linux::socket::serve(dispatch, subscribe).is_err() {
                mini_core::telemetry::log("cli_unavailable", json!({}));
            }
            #[cfg(windows)]
            if mrctl::pipe::serve_events(subscribe).is_err() {
                mini_core::telemetry::log("cli_events_unavailable", json!({}));
            }
            #[cfg(windows)]
            if mrctl::pipe::serve(dispatch).is_err() {
                mini_core::telemetry::log("cli_unavailable", json!({}));
            }
        });
    });
}

fn dispatch(mut request: Value) -> Value {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    #[cfg(target_os = "linux")]
    if !crate::linux::chat_available()
        && !matches!(
            request["cmd"].as_str(),
            Some(
                "status"
                    | "host.status"
                    | "host.pause"
                    | "host.stop"
                    | "client.disconnect"
                    | "client.disconnect_all"
            )
        )
    {
        return json!({"error":"busy","message":"请先解锁本机"});
    }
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
    // Only forward explicitly authorized viewer commands. Raw pixels and
    // worker replies stay on the native pipes, outside the WebView.
    let worker = reply
        .as_ref()
        .filter(|v| v["worker"] == true)
        .and_then(|v| v["session"].as_str());
    let reply = if let Some(sid) = worker {
        if request["cmd"] == "client.route" {
            request["cmd"] = request["operation"].take();
        }
        if forward(id, sid, &request) {
            rx.recv_timeout(std::time::Duration::from_secs(7))
                .ok()
                .map(|mut value| {
                    value["session"] = sid.into();
                    value
                })
        } else {
            Some(json!({"error":"not_ready","message":"远控会话未就绪"}))
        }
    } else {
        reply
    };
    PENDING.lock().unwrap().take();
    reply.unwrap_or_else(|| json!({"error":"ipc","message":"主窗口未响应，请检查状态后再试"}))
}

fn forward(id: u64, sid: &str, request: &Value) -> bool {
    use std::io::Write;
    let Ok(mut guard) = crate::SESSION.try_lock() else {
        return false;
    };
    let Some(pipe) = guard.viewers.get_mut(sid).and_then(|v| v.pipe.as_mut()) else {
        return false;
    };
    writeln!(pipe, "CLI {id} {request}").is_ok()
}

pub fn worker_reply(line: &str) {
    if let Some((id, payload)) = line.split_once(' ') {
        if let (Ok(id), Ok(value)) = (id.parse(), serde_json::from_str(payload)) {
            cli_reply(id, value)
        }
    }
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
