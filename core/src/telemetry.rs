use serde_json::{json, Value};
use std::{
    fs::File,
    io::Write,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
static OUT: OnceLock<Mutex<File>> = OnceLock::new();
static ROLE: OnceLock<&str> = OnceLock::new();
thread_local! { static SESSION: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
pub fn init(role: &'static str) {
    init_version(role, env!("CARGO_PKG_VERSION"));
}
pub fn init_version(role: &'static str, version: &str) {
    let _ = ROLE.set(role);
    let base = std::env::var_os(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "HOME"
    });
    if let Some(base) = base {
        let dir = std::path::PathBuf::from(base).join(if cfg!(windows) {
            "mini-remote/logs"
        } else {
            ".local/state/mini-remote"
        });
        if std::fs::create_dir_all(&dir).is_ok() {
            let path = dir.join(format!("{role}.jsonl"));
            if path.metadata().is_ok_and(|m| m.len() > 4_000_000) {
                let _ = std::fs::rename(&path, path.with_extension("prev"));
            }
            if let Ok(f) = File::options().append(true).create(true).open(path) {
                let _ = OUT.set(Mutex::new(f));
            }
        }
    }
    log("start", json!({"version":version}));
}
pub fn session(id: String) {
    SESSION.replace(Some(id));
}
pub fn take_session() -> Option<String> {
    SESSION.take()
}
pub fn log(event: &str, fields: Value) {
    let line = json!({"ts_ms":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
 "pid":std::process::id(),"role":ROLE.get(),"session":SESSION.with_borrow(Clone::clone),"event":event,"fields":fields});
    if let Some(f) = OUT.get() {
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{line}");
        }
    }
    let _ = writeln!(std::io::stderr(), "{line}");
}
