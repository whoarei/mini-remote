use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
#[cfg(windows)]
use std::{
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};
use tauri::{AppHandle, Manager};
#[cfg(windows)]
use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

const MANUAL: &[u8] = include_bytes!("../../dist/mini-remote-help.html");
const TOPICS: &[&str] = &[
    "top",
    "controller",
    "relay",
    "conversations",
    "trust",
    "host",
    "settings",
    "tray",
    "share",
    "quality",
    "cli-setup",
    "allow-sound",
    "update",
    "faq",
    "missing",
    "waiting",
    "many",
];

// The WebView can request a topic, never a path, URL, or command line.
fn prepare(root: &Path, topic: &str) -> io::Result<PathBuf> {
    if !TOPICS.contains(&topic) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "未知帮助章节"));
    }
    let dir = root.join("help").join(env!("CARGO_PKG_VERSION"));
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!("mini-remote-help-{topic}.html"));
    if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() == MANUAL.len() as u64)
        || !fs::read(&file).is_ok_and(|bytes| bytes == MANUAL)
    {
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(MANUAL)?;
        // Windows may briefly deny replacement while another process reads
        // the old HTML. Keep the original intact and retry the same rename.
        for attempt in 0..=5 {
            match tmp.persist(&file) {
                Ok(_) => break,
                Err(e) if attempt < 5 && matches!(e.error.raw_os_error(), Some(5 | 32 | 33)) => {
                    tmp = e.file;
                    std::thread::sleep(std::time::Duration::from_millis(25 << attempt));
                }
                Err(e) => return Err(e.error),
            }
        }
    }
    Ok(file)
}

#[tauri::command]
pub fn open_help(app: AppHandle, topic: String) -> Result<(), String> {
    let root = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    let file = prepare(&root, &topic).map_err(|e| format!("无法准备离线帮助，{e}"))?;
    #[cfg(target_os = "linux")]
    std::process::Command::new("xdg-open")
        .arg(&file)
        .spawn()
        .map_err(|_| "无法打开离线帮助，请检查默认浏览器")?;
    #[cfg(windows)]
    {
        let path: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: path is a live, NUL-terminated absolute HTML file name. No arguments.
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                path.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err("无法打开离线帮助，请检查默认浏览器或 HTML 文件关联".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn temporary_reader_cannot_prevent_a_manual_update() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let file = prepare(root.path(), "top").unwrap();
        fs::write(&file, b"old").unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ, without FILE_SHARE_DELETE
            .open(&file)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            drop(reader);
        });
        let updated = prepare(root.path(), "top");
        release.join().unwrap();
        assert_eq!(fs::read(updated.unwrap()).unwrap(), MANUAL);
    }

    #[test]
    fn cached_manual_matches_build_and_accepts_only_local_topics() {
        let root = tempfile::tempdir().unwrap();
        let html = std::str::from_utf8(MANUAL).unwrap();
        assert!(html.contains(concat!("操作帮助　/　v", env!("CARGO_PKG_VERSION"))));
        for topic in TOPICS {
            assert!(html.contains(&format!("id=\"{topic}\"")), "{topic}");
            let file = prepare(root.path(), topic).unwrap();
            assert_eq!(fs::read(&file).unwrap(), MANUAL);
            fs::write(&file, b"old").unwrap();
            assert_eq!(
                fs::read(prepare(root.path(), topic).unwrap()).unwrap(),
                MANUAL
            );
        }
        for invalid in ["", "../a", "file:///a", "https://example.com", "top#share"] {
            assert!(prepare(root.path(), invalid).is_err());
        }
    }
}
