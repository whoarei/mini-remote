use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
const MAX_LOG: u64 = 4_000_000;
static OUT: OnceLock<Mutex<Journal>> = OnceLock::new();

// A process may live in the tray for weeks. Rotate at a record boundary and
// periodically reopen so concurrent viewers follow each other's rotations.
struct Journal {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    records: u32,
}

impl Journal {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            bytes: 0,
            records: 0,
        }
    }

    fn append(&mut self, line: &[u8]) -> std::io::Result<()> {
        if self.file.is_none() || self.bytes >= MAX_LOG || self.records >= 64 {
            self.file.take();
            self.records = 0;
            let dir = self.path.parent().unwrap();
            fs::create_dir_all(dir)?;
            if let Ok(meta) = self.path.symlink_metadata() {
                if !meta.is_file() {
                    return Err(std::io::Error::other("not a regular log"));
                }
                if meta.len() >= MAX_LOG {
                    fs::rename(&self.path, self.path.with_extension("prev"))?;
                }
            }
            let mut options = File::options();
            options.append(true).create(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(&self.path)?;
            self.bytes = file.metadata()?.len();
            self.file = Some(file);
        }
        if let Err(e) = self.file.as_mut().unwrap().write_all(line) {
            self.file.take();
            return Err(e);
        }
        self.records += 1;
        self.bytes += line.len() as u64;
        Ok(())
    }
}

pub(crate) fn directory() -> Option<PathBuf> {
    let absolute = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| Path::is_absolute(p))
    };
    if cfg!(windows) {
        Some(absolute("LOCALAPPDATA")?.join("mini-remote/logs"))
    } else {
        Some(
            absolute("XDG_STATE_HOME")
                .or_else(|| absolute("HOME").map(|p| p.join(".local/state")))?
                .join("mini-remote"),
        )
    }
}

/// Only a stable classification crosses the logging boundary. Error chains
/// can contain file names, local addresses, or input from the other side.
pub fn failure(event: &'static str, error: &anyhow::Error) {
    use std::io::{Error, ErrorKind::*};
    let kind = match error.downcast_ref::<Error>().map(Error::kind) {
        Some(AddrInUse) => "port_busy",
        Some(AddrNotAvailable) => "interface_missing",
        Some(PermissionDenied) => "permission_denied",
        Some(TimedOut | WouldBlock) => "timeout",
        Some(ConnectionRefused | ConnectionReset | BrokenPipe | UnexpectedEof) => "connection_lost",
        Some(NotFound) => "not_found",
        Some(_) => "io",
        None => "application",
    };
    log(event, json!({"kind":kind}));
}
static ROLE: OnceLock<&str> = OnceLock::new();
thread_local! { static SESSION: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
pub fn init(role: &'static str) {
    init_version(role, env!("CARGO_PKG_VERSION"));
}
pub fn init_version(role: &'static str, version: &str) {
    let _ = ROLE.set(role);
    if let Some(dir) = directory() {
        let _ = OUT.set(Mutex::new(Journal::new(dir.join(format!("{role}.jsonl")))));
    }
    log("start", json!({"version":version}));
}
/// The installer, the old tray and the replacement process share one
/// bounded log. Reopen it for each rare event so cleanup and rotation work
/// across process boundaries. Never include tokens, input or error strings.
pub fn upgrade(event: &'static str, phase: &'static str, reason: &'static str, code: Option<i32>) {
    let Some(dir) = directory() else { return };
    let row = json!({
        "ts_ms":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis(),
        "pid":std::process::id(), "role":"upgrade", "event":event,
        "fields":{"version":env!("CARGO_PKG_VERSION"),"phase":phase,"reason":reason,"code":code}
    });
    let _ = Journal::new(dir.join("upgrade.jsonl")).append(format!("{row}\n").as_bytes());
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
            let _ = f.append(format!("{line}\n").as_bytes());
        }
    }
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_running_writer_rotates_without_restarting() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.jsonl");
        let mut journal = Journal::new(path.clone());
        journal.append(&vec![b'a'; MAX_LOG as usize])?;
        journal.append(b"new\n")?;
        assert_eq!(fs::read(&path)?, b"new\n");
        assert_eq!(path.with_extension("prev").metadata()?.len(), MAX_LOG);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o600);
        }
        Ok(())
    }
}
