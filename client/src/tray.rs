use crate::{autostart, Activity, EXITING, SESSION};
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
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO,
};

static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);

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
        Some(Activity::Inviting) => ("停止配对", "mini-remote · 等待配对"),
        Some(Activity::Hosting) => ("断开全部", "mini-remote · 正在被控"),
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
            "disconnect" if crate::disconnect(None).is_err() => show(app),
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
