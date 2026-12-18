//! Native pickers keep local paths on this computer. Only the leaf name
//! is sent in a file offer. The shell is asked to select, never run, a file.
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use tauri::Manager;
use windows_sys::Win32::{
    System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
    System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
    System::Ole::CF_HDROP,
    UI::{
        Controls::Dialogs::*,
        Shell::{
            DragQueryFileW, ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

type DialogResult<T> = Result<T, String>;
const FAILED: &str = "无法打开文件对话框，请稍后重试";

// Explorer's copied files have real paths. A screenshot (no CF_HDROP)
// stays in the browser and is supplied in bounded binary batches instead.
#[tauri::command]
pub fn chat_paste_files() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // SAFETY: read the borrowed HDROP only while the clipboard is open.
    // DragQueryFileW writes at most the provided number of UTF-16 units.
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return paths;
        }
        let drop = GetClipboardData(CF_HDROP.into());
        if !drop.is_null() {
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            for i in 0..count.min(17) {
                let len = DragQueryFileW(drop, i, null_mut(), 0);
                if !(1..=32767).contains(&len) {
                    continue;
                }
                let mut path = vec![0; len as usize + 1];
                if DragQueryFileW(drop, i, path.as_mut_ptr(), len + 1) == len {
                    if let Ok(text) = String::from_utf16(&path[..len as usize]) {
                        let path = PathBuf::from(text);
                        if path.is_absolute() {
                            paths.push(path);
                        }
                    }
                }
            }
        }
        CloseClipboard();
    }
    paths
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn selection(buffer: &[u16], multi: bool) -> DialogResult<Vec<PathBuf>> {
    let mut parts = buffer
        .split(|c| *c == 0)
        .take_while(|s| !s.is_empty())
        .map(|s| String::from_utf16(s).map_err(|_| String::from("无法识别文件名")));
    let root = PathBuf::from(parts.next().ok_or(FAILED)??);
    if !root.is_absolute() {
        return Err(FAILED.into());
    }
    // Save returns a single terminated path. Bytes after the terminator
    // can still contain the tail of the original suggested name.
    if !multi {
        return Ok(vec![root]);
    }
    let mut paths = Vec::new();
    for part in parts {
        let part = part?;
        if Path::new(&part).file_name() != Some(part.as_ref()) {
            return Err(FAILED.into());
        }
        paths.push(root.join(part));
    }
    if paths.is_empty() {
        paths.push(root)
    }
    Ok(paths)
}

// WebView2 must be free to pump the UI while a modal dialog is open.
async fn choose(
    window: tauri::WebviewWindow,
    images: bool,
    save: Option<String>,
) -> DialogResult<Vec<PathBuf>> {
    let owner = window.hwnd().map_err(|_| FAILED)?.0 as isize;
    tauri::async_runtime::spawn_blocking(move || {
        let mut buffer = vec![0u16; 65536];
        let initial = save
            .as_ref()
            .and_then(|_| super::receive_folder(window.app_handle().clone(), true).ok())
            .map(|p| wide(&p));
        if let Some(name) = &save {
            if name.len() > 255 || name.contains(['\0', '/', '\\', ':']) {
                return Err("文件名无效".into());
            }
            for (out, c) in buffer.iter_mut().zip(name.encode_utf16()) {
                *out = c
            }
        }
        let mut params = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner as _,
            lpstrFile: buffer.as_mut_ptr(),
            nMaxFile: buffer.len() as u32,
            lpstrInitialDir: initial.as_ref().map_or(null(), |s| s.as_ptr()),
            lpstrTitle: if save.is_some() {
                windows_sys::w!("另存为（同名自动编号）")
            } else if images {
                windows_sys::w!("添加图片")
            } else {
                windows_sys::w!("添加文件")
            },
            lpstrFilter: if images {
                windows_sys::w!("图片\0*.png;*.jpg;*.jpeg;*.gif;*.webp;*.bmp\0所有文件\0*.*\0")
            } else {
                windows_sys::w!("所有文件\0*.*\0")
            },
            nFilterIndex: 1,
            Flags: OFN_EXPLORER
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | OFN_HIDEREADONLY
                | OFN_DONTADDTORECENT
                | OFN_NODEREFERENCELINKS
                | if save.is_some() {
                    OFN_NOTESTFILECREATE
                } else {
                    OFN_FILEMUSTEXIST | OFN_ALLOWMULTISELECT
                },
            ..Default::default()
        };
        // SAFETY: the owner, filters and output storage live across the blocking call.
        unsafe {
            let ok = if save.is_some() {
                GetSaveFileNameW(&mut params)
            } else {
                GetOpenFileNameW(&mut params)
            };
            if ok == 0 {
                return if CommDlgExtendedError() == 0 {
                    Ok(Vec::new())
                } else {
                    Err(FAILED.into())
                };
            }
        }
        selection(&buffer, save.is_none())
    })
    .await
    .map_err(|_| FAILED)?
}

#[tauri::command]
pub async fn choose_chat_files(
    window: tauri::WebviewWindow,
    images: bool,
) -> DialogResult<Vec<PathBuf>> {
    choose(window, images, None).await
}

#[tauri::command]
pub async fn chat_save_as(
    window: tauri::WebviewWindow,
    name: String,
) -> DialogResult<Option<(PathBuf, String)>> {
    let Some(path) = choose(window, false, Some(name)).await?.pop() else {
        return Ok(None);
    };
    Ok(Some((
        path.parent().ok_or(FAILED)?.to_owned(),
        path.file_name()
            .and_then(|s| s.to_str())
            .ok_or(FAILED)?
            .to_owned(),
    )))
}

#[tauri::command]
pub fn reveal_chat_file(app: tauri::AppHandle, path: Option<PathBuf>) -> DialogResult<()> {
    let Some(file) = path else {
        let dir = super::receive_folder(app, true)?;
        // SAFETY: only the app's own receive directory can be opened this way.
        let dir = wide(&dir);
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("open"),
                dir.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        return if result as isize > 32 {
            Ok(())
        } else {
            Err("无法打开接收目录".into())
        };
    };
    if !file.is_absolute() || !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err("文件已移动或删除".into());
    }
    let path = wide(&file);
    // SAFETY: a zero child count selects the item identified by the absolute PIDL.
    // Balance only a successful COM initialization on this thread.
    let selected = unsafe {
        let initialized = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let item = ILCreateFromPathW(path.as_ptr());
        let ok = !item.is_null() && SHOpenFolderAndSelectItems(item, 0, null(), 0) >= 0;
        if !item.is_null() {
            ILFree(item)
        }
        if initialized {
            CoUninitialize()
        }
        ok
    };
    if selected {
        Ok(())
    } else {
        Err("无法在资源管理器中定位文件".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_single_or_multiple_wide_paths() {
        let parse = |s: &str| selection(&s.encode_utf16().collect::<Vec<_>>(), true).unwrap();
        assert_eq!(
            parse("C:\\资料\\项目 1.pdf\0\0"),
            [PathBuf::from(r"C:\资料\项目 1.pdf")]
        );
        assert_eq!(
            parse("D:\\目录\0a.png\0b.jpg\0\0"),
            [
                PathBuf::from(r"D:\目录\a.png"),
                PathBuf::from(r"D:\目录\b.jpg")
            ]
        );
        let shortened = "D:\\a.png\0leftover.png\0"
            .encode_utf16()
            .collect::<Vec<_>>();
        assert_eq!(
            selection(&shortened, false).unwrap(),
            [PathBuf::from(r"D:\a.png")]
        );
        assert!(selection(&[0], true).is_err());
    }
}
