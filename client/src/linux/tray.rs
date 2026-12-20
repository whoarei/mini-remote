use super::rpc;
use crate::{host_session, Activity, EXITING, SESSION, WINDOW_THEME};
use serde_json::json;
use std::sync::atomic::Ordering;
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, WindowEvent, Wry,
};

struct Controls(MenuItem<Wry>);
pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[tauri::command]
pub async fn login_setting(enabled: Option<bool>) -> Result<bool, String> {
    rpc("--autostart", json!(enabled))
        .await?
        .as_bool()
        .ok_or_else(|| "无法设置登录自启动".into())
}
#[tauri::command]
pub fn set_theme_icon(
    window: tauri::Window,
    rgb: [u8; 3],
    viewer_rgb: [u8; 3],
) -> Result<(), String> {
    let app = window.app_handle();
    let mask = app.default_window_icon().ok_or("缺少应用图标")?;
    let mut data = mask.rgba().to_vec();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel[..3].copy_from_slice(&rgb)
    }
    let image = tauri::image::Image::new_owned(data, mask.width(), mask.height());
    window.set_icon(image.clone()).map_err(|e| e.to_string())?;
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_icon(Some(image));
    }
    WINDOW_THEME.store(
        u32::from_be_bytes([0, viewer_rgb[0], viewer_rgb[1], viewer_rgb[2]]) as u64,
        Ordering::Relaxed,
    );
    Ok(())
}
pub fn activity(app: &AppHandle, active: Option<Activity>) {
    if let Some(menu) = app.try_state::<Controls>() {
        let label = match active {
            Some(Activity::Listening) => "暂停访问",
            Some(Activity::Sharing) => "停止分享",
            Some(Activity::Starting) => "取消连接",
            Some(Activity::Viewing(1)) | None => "断开连接",
            _ => "断开全部",
        };
        let _ = menu.0.set_text(label);
        let _ = menu.0.set_enabled(active.is_some());
    }
}

fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let busy = SESSION.try_lock().map(|s| !s.idle()).unwrap_or(true);
        if busy && super::rpc("--confirm-exit", json!(null)).await.ok() != Some(json!(true)) {
            return;
        }
        let idle = {
            let Ok(mut sessions) = SESSION.try_lock() else {
                return;
            };
            if !busy && !sessions.idle() {
                return;
            }
            EXITING.store(true, Ordering::SeqCst);
            let _ = sessions.stop_all(false);
            sessions.idle()
        };
        if idle {
            app.exit(0)
        }
    });
}
pub fn save_window(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main") else {
        return;
    };
    if !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(true) {
        return;
    }
    let (Ok(pos), Ok(size), Ok(scale)) = (w.outer_position(), w.inner_size(), w.scale_factor())
    else {
        return;
    };
    let size = size.to_logical::<u32>(scale);
    let mut data = mini_core::storage::value("main-window.json").unwrap_or(json!({}));
    if !data.is_object() {
        data = json!({})
    }
    data["maximized"] = json!(w.is_maximized().unwrap_or(false));
    if data["maximized"] == false {
        data["width"] = json!(size.width);
        data["height"] = json!(size.height);
        data["x"] = json!(pos.x);
        data["y"] = json!(pos.y);
    }
    if let Ok(dir) = mini_core::desktop::config_dir() {
        let path = dir.join("main-window.json");
        if let Ok(mut f) = tempfile::NamedTempFile::new_in(dir) {
            if serde_json::to_writer(&mut f, &data).is_ok() && f.persist(&path).is_ok() {
                let _ = mini_core::storage::mirror(&path);
            }
        }
    }
}

// Seed only absent WebView preferences. Existing values always win on restart.
fn migrate_preferences() {
    use mini_core::storage::{request, value};
    let main = value("main-window.json").unwrap_or_default();
    let mut seed = json!({});
    if let Some(tab) = match main["page"].as_str() {
        Some("conversations") => Some("chats"),
        Some("controller") => Some("out"),
        Some("host") => Some("in"),
        Some("settings") => Some("settings"),
        _ => None,
    } {
        seed["mainTab"] = json!(tab);
    }
    if let Some(zoom) = main["zoom"]
        .as_u64()
        .filter(|n| (80..=150).contains(n) && n % 10 == 0)
    {
        seed["mainZoom"] = json!(zoom.to_string());
    }
    if let Some(style) = value("appearance") {
        let mut parts = style.as_str().unwrap_or_default().split_whitespace();
        if let Some(theme @ ("system" | "light" | "dark")) = parts.next() {
            seed["theme"] = json!(theme);
        }
        if let Some(color) = parts.next().filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            seed["accent"] = json!(color);
        }
    }
    if let Some(values) = seed.as_object_mut() {
        values.retain(|key, _| value(key).is_none());
    }
    if seed != json!({}) {
        let _ = request(json!({"op":"web","data":seed}));
    }
}

fn restore(window: &tauri::WebviewWindow) {
    let Some(d) = mini_core::storage::value("main-window.json") else {
        return;
    };
    if let (Some(w), Some(h)) = (d["width"].as_u64(), d["height"].as_u64()) {
        let _ = window.set_size(tauri::LogicalSize::new(
            w.clamp(430, 8192) as u32,
            h.clamp(440, 8192) as u32,
        ));
    }
    if let (Some(x), Some(y)) = (d["x"].as_i64(), d["y"].as_i64()) {
        if window
            .available_monitors()
            .unwrap_or_default()
            .iter()
            .any(|m| {
                let p = m.position();
                let s = m.size();
                x >= p.x as i64
                    && y >= p.y as i64
                    && x + 100 < p.x as i64 + s.width as i64
                    && y + 60 < p.y as i64 + s.height as i64
            })
        {
            let _ = window.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
        } else {
            let _ = window.center();
        }
    }
    if d["maximized"] == true {
        let _ = window.maximize();
    }
}

pub fn setup(app: &tauri::App, silent: bool) -> Result<(), Box<dyn std::error::Error>> {
    let window = app.get_webview_window("main").ok_or("缺少主窗口")?;
    migrate_preferences();
    restore(&window);
    super::monitor(app.handle().clone())?;
    if let Ok(presence) = mini_core::signaling::Presence::start() {
        app.manage(presence);
    }
    let item = |id, text| MenuItem::with_id(app, id, text, true, None::<&str>);
    let open = item("open", "打开主窗口")?;
    let access = item("access", "远程访问设置")?;
    let help = item("help", "使用帮助")?;
    let disconnect = item("disconnect", "断开连接")?;
    disconnect.set_enabled(false)?;
    let exit = item("quit", "退出 mini-remote")?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &access,
            &help,
            &disconnect,
            &PredefinedMenuItem::separator(app)?,
            &exit,
        ],
    )?;
    let icon = TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().ok_or("缺少图标")?.clone())
        .menu(&menu)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show(app),
            "access" => {
                show(app);
                let _ = app.emit("open-access", ());
            }
            "help" => {
                let _ = crate::help::open_help(app.clone(), "top".into());
            }
            "disconnect" => {
                if let Ok(mut sessions) = SESSION.try_lock() {
                    let pause = sessions
                        .host
                        .as_ref()
                        .is_some_and(|h| h.activity == Activity::Listening);
                    let _ = sessions.stop_all(!pause);
                    if let Some(h) = sessions.host.as_mut() {
                        h.pause_on_exit = pause;
                    }
                }
            }
            "quit" => quit(app),
            _ => {}
        })
        .build(app);
    let has_tray = icon.is_ok();
    if has_tray {
        app.manage(Controls(disconnect));
    } else {
        window.set_decorations(true)?;
    }
    let main = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if !has_tray {
                quit(main.app_handle());
                return;
            }
            save_window(main.app_handle());
            let _ = host_session::close_window(host_session::generation());
            let _ = main.emit("access-hidden", ());
            let _ = main.hide();
        }
    });
    if !silent || !has_tray {
        show(app.handle());
    }
    Ok(())
}
