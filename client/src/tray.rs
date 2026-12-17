use crate::{autostart, taskbar, Activity, EXITING, SESSION, WINDOW_THEME};
use std::{
    io::Write,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};
use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, WindowEvent, Wry,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, SendMessageW, ICON_BIG, ICON_SMALL, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION,
    MB_ICONWARNING, MB_OK, MB_YESNO, WM_GETICON, WM_SETICON,
};

static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static APPLIED_THEME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
extern "C" {
    fn apply_taskbar_icon(hwnd: windows_sys::Win32::Foundation::HWND, file: *const u16) -> bool;
}

#[tauri::command]
pub fn set_theme_icon(
    window: tauri::Window,
    rgb: [u8; 3],
    viewer_rgb: [u8; 3],
) -> Result<(), String> {
    let color = taskbar::theme(rgb, viewer_rgb);
    if WINDOW_THEME.swap(color, Ordering::Relaxed) != color {
        // Pipe I/O must not block the UI. Read the latest selection after
        // taking the lock, since several changes can arrive in quick succession.
        tauri::async_runtime::spawn_blocking(|| {
            let mut sessions = SESSION.lock().unwrap();
            let color = WINDOW_THEME.load(Ordering::Relaxed);
            for viewer in sessions.viewers.values_mut() {
                if let Some(pipe) = &mut viewer.pipe {
                    let _ = writeln!(pipe, "THEME {color}");
                }
            }
        });
    }
    let app = window.app_handle();
    let mask = app.default_window_icon().ok_or("缺少应用图标")?;
    let mut pixels = mask.rgba().to_vec();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel[..3].copy_from_slice(&rgb);
    }
    let icon = tauri::image::Image::new_owned(pixels, mask.width(), mask.height());
    window.set_icon(icon.clone()).map_err(|e| e.to_string())?;
    let path = taskbar::resource(color);
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if WINDOW_THEME.load(Ordering::Relaxed) != color {
                return;
            }
            let Ok(hwnd) = target.hwnd() else { return };
            unsafe {
                if apply_taskbar_icon(hwnd.0, path.as_ptr()) {
                    #[cfg(test)]
                    APPLIED_THEME.store(color, Ordering::Relaxed);
                } else {
                    crate::log("taskbar_icon_unavailable", serde_json::json!({}));
                }
                // Tao owns ICON_SMALL. Set ICON_BIG after Tao's UI-thread update.
                let handle = SendMessageW(hwnd.0, WM_GETICON, ICON_SMALL as usize, 0);
                if handle != 0 {
                    SendMessageW(hwnd.0, WM_SETICON, ICON_BIG as usize, handle);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    if let Some(tray) = app.tray_by_id("main") {
        tray.set_icon(Some(icon)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn message(text: &str, confirm: bool) -> bool {
    let body: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let style = if confirm {
        MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2
    } else {
        MB_OK | MB_ICONWARNING
    };
    unsafe {
        MessageBoxW(
            null_mut(),
            body.as_ptr(),
            windows_sys::w!("mini-remote"),
            style,
        ) == IDYES
    }
}

pub fn show(app: &AppHandle) {
    // A second launch can arrive before the first WebView finishes starting.
    SHOW_REQUESTED.store(true, Ordering::Release);
    if let Some(window) = app.get_webview_window("main") {
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
}

struct Controls {
    disconnect: MenuItem<Wry>,
}

pub fn activity(app: &AppHandle, active: Option<Activity>) {
    let Some(menu) = app.try_state::<Controls>() else {
        return;
    };
    let (label, tooltip) = match active {
        None => ("断开连接", "mini-remote · 空闲"),
        Some(Activity::Listening) => ("暂停访问", "mini-remote · 等待连接"),
        Some(Activity::Inviting) => ("停止配对", "mini-remote · 等待配对"),
        Some(Activity::Hosting) => ("断开全部", "mini-remote · 正在被控"),
        Some(Activity::Sharing) => ("停止分享", "mini-remote · 仅分享画面"),
        Some(Activity::Viewing(1)) => ("断开连接", "mini-remote · 远控"),
        Some(Activity::Viewing(_)) => ("断开全部", "mini-remote · 多个远控会话"),
    };
    let _ = menu.disconnect.set_text(label);
    let _ = menu.disconnect.set_enabled(active.is_some());
    if let Some(icon) = app.tray_by_id("main") {
        let _ = icon.set_tooltip(Some(tooltip));
    }
}

fn exit(app: &AppHandle) {
    // Never hold the session lock across a dialog or a Tauri call. The update
    // helper also holds this lock until it is ready to restart the application.
    let busy = match SESSION.try_lock() {
        Ok(session) => !session.idle(),
        Err(_) => {
            show(app);
            return;
        }
    };
    if busy
        && !message(
            "退出将停止配对并断开当前连接。确定退出 mini-remote 吗？",
            true,
        )
    {
        return;
    }
    let Ok(mut guard) = SESSION.try_lock() else {
        return;
    };
    if !busy && !guard.idle() {
        return;
    }
    EXITING.store(true, Ordering::SeqCst);
    if !guard.idle() {
        let _ = guard.stop_all();
        // ClearSession exits after the worker has released the desktop.
    } else {
        drop(guard);
        app.exit(0);
    }
}

pub fn setup(app: &tauri::App, silent: bool) -> Result<(), Box<dyn std::error::Error>> {
    let window = app.get_webview_window("main").ok_or("缺少主窗口")?;
    if let Ok(presence) = mini_core::pairing::Presence::start() {
        app.manage(presence);
    }
    if let Err(e) = autostart::initialize() {
        if !silent {
            message(&e, false);
        }
    }
    let open = MenuItem::with_id(app, "open", "打开主窗口", true, None::<&str>)?;
    let help = MenuItem::with_id(app, "help", "使用帮助", true, None::<&str>)?;
    let disconnect = MenuItem::with_id(app, "disconnect", "断开连接", false, None::<&str>)?;
    let login = CheckMenuItem::with_id(
        app,
        "login",
        "开机自启动",
        true,
        autostart::enabled(),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "退出 mini-remote", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &help,
            &disconnect,
            &PredefinedMenuItem::separator(app)?,
            &login,
            &quit,
        ],
    )?;
    let tray = TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().ok_or("缺少托盘图标")?.clone())
        .tooltip("mini-remote · 空闲")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|icon, event| {
            if matches!(
                event,
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                show(icon.app_handle());
            }
        })
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "open" => show(app),
            "help" => {
                if let Err(e) = crate::help::open_help(app.clone(), "top".into()) {
                    message(&e, false);
                }
            }
            "login" => {
                if let Ok(checked) = login.is_checked() {
                    if let Err(e) = autostart::set_enabled(checked) {
                        let _ = login.set_checked(autostart::enabled());
                        message(&e, false);
                    }
                }
            }
            "disconnect" => {
                if let Ok(mut state) = SESSION.try_lock() {
                    if let Some(h) = &mut state.host {
                        h.pause_on_exit = h.activity == Activity::Listening;
                    }
                }
                if crate::disconnect(None).is_err() {
                    show(app)
                }
            }
            "quit" => exit(app),
            _ => {}
        })
        .build(app);
    if tray.is_err() {
        // Without a tray, keep the standard window controls usable.
        window.show()?;
        return Ok(());
    }
    app.manage(Controls { disconnect });
    let main = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            // As on Deepin, closing cancels a pending first invitation only.
            if let Ok(mut guard) = SESSION.try_lock() {
                if let Some(active) = guard
                    .host
                    .as_mut()
                    .filter(|s| s.activity == Activity::Inviting)
                {
                    let _ = writeln!(active.pipe, "STOP");
                }
            }
            let _ = main.hide();
        }
        WindowEvent::Resized(_) if main.is_minimized().unwrap_or(false) => {
            let _ = main.hide();
        }
        _ => {}
    });
    if !silent || SHOW_REQUESTED.load(Ordering::Acquire) {
        show(app.handle());
    }
    Ok(())
}

#[test]
#[ignore = "requires an interactive Windows desktop and WebView2"]
fn theme_icon_in_webview() {
    use std::time::{Duration, Instant};
    let profile = tempfile::tempdir().unwrap();
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows.clear();
    let mut app = tauri::Builder::default()
        .any_thread()
        .invoke_handler(tauri::generate_handler![set_theme_icon])
        .build(context)
        .unwrap();
    let mask = app.default_window_icon().unwrap();
    assert_eq!(mask.rgba()[3], 0);
    assert!(mask.rgba().chunks_exact(4).any(|pixel| pixel[3] == 255));
    let _tray = TrayIconBuilder::with_id("main")
        .icon(mask.clone())
        .build(&app)
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", tauri::WebviewUrl::default())
        .visible(false)
        .data_directory(profile.path().to_owned())
        .build()
        .unwrap();
    let hwnd = window.hwnd().unwrap().0;
    let mut previous = 0;
    for action in [
        "",
        "document.querySelector('#swatches input[value=\"#ff8066\"]').click()",
        "document.querySelector('#modes input[value=dark]').click()",
        "document.querySelector('#modes input[value=light]').click()",
        "document.querySelector('#swatches input[value=\"#00b89c\"]').click()",
    ] {
        APPLIED_THEME.store(0, Ordering::Relaxed);
        window.eval(action).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            #[allow(deprecated)] // Bounded message pump with a sleep between polls.
            app.run_iteration(|_, _| {});
            let small = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_SMALL as usize, 0) };
            let big = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_BIG as usize, 0) };
            let applied = APPLIED_THEME.load(Ordering::Relaxed);
            if small != 0
                && small != previous
                && big == small
                && applied != 0
                && applied == WINDOW_THEME.load(Ordering::Relaxed)
            {
                previous = small;
                break;
            }
            assert!(
                Instant::now() < deadline,
                "small={small} big={big} previous={previous}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    window.destroy().unwrap();
}
