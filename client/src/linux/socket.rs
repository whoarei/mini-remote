//! Use the same private socket and JSON Lines protocol as mrctl on Linux.
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

pub fn serve(
    dispatch: fn(Value) -> Value,
    subscribe: fn() -> mpsc::Receiver<Vec<u8>>,
) -> Result<()> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default());
    let meta = dir.symlink_metadata()?;
    let uid = unsafe { libc::geteuid() };
    ensure!(dir.is_absolute() && meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0);
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join("mini-remote.lock"))?;
    lock.try_lock()?;
    let path = dir.join("mini-remote.sock");
    if let Ok(meta) = path.symlink_metadata() {
        use std::os::unix::fs::FileTypeExt;
        ensure!(meta.file_type().is_socket() && meta.uid() == uid);
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let mut watchers = Vec::<std::thread::JoinHandle<()>>::new();
    for mut conn in listener.incoming().flatten() {
        if !same_user(&conn, uid) {
            continue;
        }
        let limit = Some(Duration::from_secs(2));
        if conn.set_read_timeout(limit).is_err() || conn.set_write_timeout(limit).is_err() {
            continue;
        }
        let mut line = String::new();
        if BufReader::new((&conn).take(4096))
            .read_line(&mut line)
            .is_err()
            || !line.ends_with('\n')
        {
            continue;
        }
        let Ok(q) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if q["cmd"] == "subscribe" {
            watchers.retain(|w| !w.is_finished());
            if watchers.len() >= 16 {
                continue;
            }
            let rx = subscribe();
            watchers.push(std::thread::spawn(move || loop {
                let msg = match rx.recv_timeout(Duration::from_secs(4)) {
                    Ok(v) => v,
                    Err(mpsc::RecvTimeoutError::Timeout) => vec![b'\n'],
                    Err(_) => break,
                };
                if conn.write_all(&msg).is_err() {
                    break;
                }
            }));
        } else if q.is_object() {
            let _ = writeln!(conn, "{}", dispatch(q));
        }
    }
    Ok(())
}
fn same_user(stream: &UnixStream, uid: u32) -> bool {
    // SAFETY: the kernel writes at most the provided ucred buffer.
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        ) == 0
            && cred.uid == uid
    }
}
