//! Local placement of the launcher. Never persist tray or minimized coordinates.
use mini_core::desktop::config_dir;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    sync::{mpsc, Mutex},
    thread,
    time::Duration,
};
use tauri::{AppHandle, Manager, Monitor, WebviewWindow, WindowEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsZoomed, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
};

// Desktop coordinates are physical. Keep the scale so that a change in DPI
// preserves the logical size without rounding on each launch.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Placement {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
    maximized: bool,
}

impl Placement {
    fn normal(window: &WebviewWindow) -> tauri::Result<Self> {
        let pos = window.outer_position()?;
        let size = window.outer_size()?;
        Ok(Self {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            scale: window.scale_factor()?,
            maximized: false,
        })
    }

    fn read(path: &Path) -> Option<Self> {
        let p: Self = mini_core::storage::read_file(path)
            .and_then(|v| serde_json::from_value(v).ok())
            .or_else(|| serde_json::from_slice(&fs::read(path).ok()?).ok())?;
        ((0.5..=8.0).contains(&p.scale)
            && (1..=65536).contains(&p.width)
            && (1..=65536).contains(&p.height))
        .then_some(p)
    }

    fn save(self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&temp, &self)?;
        temp.persist(path)?;
        let _ = mini_core::storage::mirror(path);
        Ok(())
    }

    fn fit(self, (left, top, w, h): (i32, i32, u32, u32), scale: f64, center: bool) -> Self {
        let pixels = |size: u32, min: f64, limit: u32| {
            (((size as f64 / self.scale).max(min) * scale).round() as u32).min(limit)
        };
        let width = pixels(self.width, 430., w);
        let height = pixels(self.height, 440., h);
        let place = |saved: i32, start: i32, room: u32| {
            if center {
                start + (room / 2) as i32
            } else {
                saved.clamp(start, start + room as i32)
            }
        };
        Self {
            x: place(self.x, left, w - width),
            y: place(self.y, top, h - height),
            width,
            height,
            scale,
            maximized: self.maximized,
        }
    }

    fn on_screen(self, window: &WebviewWindow) -> tauri::Result<Self> {
        let overlap = |m: &Monitor| {
            let area = m.work_area();
            let dx = (self.x as i64 + self.width as i64)
                .min(area.position.x as i64 + area.size.width as i64)
                - self.x.max(area.position.x) as i64;
            let dy = (self.y as i64 + self.height as i64)
                .min(area.position.y as i64 + area.size.height as i64)
                - self.y.max(area.position.y) as i64;
            dx.max(0) * dy.max(0)
        };
        let target = window
            .available_monitors()?
            .into_iter()
            .max_by_key(overlap)
            .filter(|m| overlap(m) > 0);
        let center = target.is_none();
        let Some(monitor) = target.or_else(|| window.primary_monitor().ok().flatten()) else {
            return Self::normal(window);
        };
        let area = monitor.work_area();
        let pos = area.position;
        let size = area.size;
        Ok(self.fit(
            (pos.x, pos.y, size.width, size.height),
            monitor.scale_factor(),
            center,
        ))
    }

    fn apply(self, window: &WebviewWindow) -> tauri::Result<()> {
        // Set the outer rectangle in one operation, including the native frame
        // when the tray is unavailable. This must leave --tray launches hidden.
        unsafe {
            SetWindowPos(
                window.hwnd()?.0,
                std::ptr::null_mut(),
                self.x,
                self.y,
                self.width as i32,
                self.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if self.maximized {
            window.maximize()?;
        }
        Ok(())
    }
}

// A display may have been unplugged after the window was hidden.
pub fn before_show(window: &WebviewWindow) -> tauri::Result<()> {
    if !window.is_visible()? && !window.is_minimized()? && !window.is_maximized()? {
        let current = Placement::normal(window)?;
        let visible = current.on_screen(window)?;
        if visible != current {
            visible.apply(window)?;
        }
    }
    Ok(())
}

struct Writer {
    tx: mpsc::Sender<Option<Placement>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

fn write_changes(path: &Path, rx: mpsc::Receiver<Option<Placement>>) {
    let mut pending: Option<Placement> = None;
    loop {
        let next = if pending.is_some() {
            rx.recv_timeout(Duration::from_millis(350))
        } else {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        if let Ok(Some(p)) = next {
            pending = Some(p);
            continue;
        }
        if let Some(p) = pending.take() {
            if p.save(path).is_err() {
                mini_core::telemetry::log("window_settings_error", serde_json::json!({}));
            }
        }
        if !matches!(next, Err(mpsc::RecvTimeoutError::Timeout)) {
            break;
        }
    }
}

pub fn track(window: &WebviewWindow) {
    let Ok(dir) = config_dir() else { return };
    track_at(window, dir.join("main-window.json"));
}

fn track_at(window: &WebviewWindow, path: std::path::PathBuf) {
    let Ok(default) = Placement::normal(window) else {
        return;
    };
    let initial = Placement::read(&path)
        .unwrap_or(default)
        .on_screen(window)
        .unwrap_or(default);
    if initial != default {
        let _ = initial.apply(window);
    }
    let (tx, rx) = mpsc::channel();
    let Ok(worker) = thread::Builder::new().spawn(move || write_changes(&path, rx)) else {
        return;
    };
    window.manage(Writer {
        tx: tx.clone(),
        worker: Mutex::new(Some(worker)),
    });
    let main = window.clone();
    let last = Mutex::new(initial);
    window.on_window_event(move |event| {
        if !matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::Focused(true)
        ) || !main.is_visible().unwrap_or(false)
            || main.is_minimized().unwrap_or(true)
        {
            return;
        }
        let Ok(hwnd) = main.hwnd() else { return };
        let Ok(mut next) = Placement::normal(&main) else {
            return;
        };
        let mut last = last.lock().unwrap();
        if unsafe { IsZoomed(hwnd.0) } != 0 {
            next = *last;
            next.maximized = true;
        }
        if next != *last && next.width != 0 && next.height != 0 {
            *last = next;
            let _ = tx.send(Some(next));
        }
    });
}

pub fn flush(app: &AppHandle) {
    if let Some(writer) = app.try_state::<Writer>() {
        let _ = writer.tx.send(None);
        if let Some(worker) = writer.worker.lock().unwrap().take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Placement = Placement {
        x: -1200,
        y: 100,
        width: 950,
        height: 600,
        scale: 1.,
        maximized: true,
    };

    #[test]
    fn fit_work_area_and_preserve_logical_size() {
        assert_eq!(WINDOW.fit((-1920, 32, 1920, 1048), 1., false), WINDOW);
        let scaled = WINDOW.fit((-1920, 32, 1920, 1048), 1.5, false);
        assert_eq!(
            (scaled.width, scaled.height, scaled.x, scaled.y),
            (1425, 900, -1425, 100)
        );
        let primary = WINDOW.fit((0, 40, 1280, 720), 1., true);
        assert_eq!((primary.x, primary.y), (165, 100));
        let small = WINDOW.fit((0, 0, 800, 480), 1., true);
        assert_eq!(
            (small.width, small.height, small.x, small.y),
            (800, 480, 0, 0)
        );
    }

    #[test]
    fn invalid_state_and_immediate_exit_after_drag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main-window.json");
        assert_eq!(Placement::read(&path), None);
        fs::write(&path, b"{").unwrap();
        assert_eq!(Placement::read(&path), None);
        Placement {
            scale: 0.,
            ..WINDOW
        }
        .save(&path)
        .unwrap();
        assert_eq!(Placement::read(&path), None);
        let (tx, rx) = mpsc::channel();
        tx.send(Some(Placement { x: 5, ..WINDOW })).unwrap();
        tx.send(Some(WINDOW)).unwrap();
        tx.send(None).unwrap();
        write_changes(&path, rx);
        assert_eq!(Placement::read(&path), Some(WINDOW));
    }

    #[test]
    #[ignore = "requires a Windows desktop and WebView2"]
    fn restore_maximize_and_minimize_to_tray() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("main-window.json");
        let mut context = tauri::generate_context!();
        context.config_mut().app.windows.clear();
        let mut app = tauri::Builder::default()
            .any_thread()
            .build(context)
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(
            &app,
            "main",
            tauri::WebviewUrl::External("about:blank".parse().unwrap()),
        )
        .visible(false)
        .decorations(false)
        .data_directory(profile.path().to_owned())
        .build()
        .unwrap();
        let monitor = window.primary_monitor().unwrap().unwrap();
        let area = monitor.work_area();
        let start = Placement {
            x: area.position.x + 30,
            y: area.position.y + 40,
            width: 630,
            height: 500,
            scale: 1.,
            maximized: true,
        }
        .fit(
            (
                area.position.x,
                area.position.y,
                area.size.width,
                area.size.height,
            ),
            monitor.scale_factor(),
            false,
        );
        start.save(&path).unwrap();
        track_at(&window, path.clone());
        let handle = app.handle().clone();
        let mut pump = || {
            let until = std::time::Instant::now() + Duration::from_millis(180);
            while std::time::Instant::now() < until {
                #[allow(deprecated)]
                app.run_iteration(|_, _| {});
                thread::sleep(Duration::from_millis(5));
            }
        };
        pump();
        assert!(!window.is_visible().unwrap());
        before_show(&window).unwrap();
        window.show().unwrap();
        pump();
        assert_ne!(unsafe { IsZoomed(window.hwnd().unwrap().0) }, 0);
        window.unmaximize().unwrap();
        pump();
        assert_eq!(
            Placement::normal(&window).unwrap(),
            Placement {
                maximized: false,
                ..start
            }
        );
        window.hide().unwrap();
        window
            .set_position(tauri::PhysicalPosition::new(-90000, -90000))
            .unwrap();
        pump();
        before_show(&window).unwrap();
        window.show().unwrap();
        pump();
        let visible = Placement::normal(&window).unwrap();
        assert_eq!(visible.on_screen(&window).unwrap(), visible);
        window
            .set_position(tauri::PhysicalPosition::new(start.x + 8, start.y + 9))
            .unwrap();
        window
            .set_size(tauri::LogicalSize::new(650., 510.))
            .unwrap();
        pump();
        let normal = Placement::normal(&window).unwrap();
        window.maximize().unwrap();
        pump();
        window.minimize().unwrap();
        pump();
        window.hide().unwrap();
        flush(&handle);
        window.destroy().unwrap();
        assert_eq!(
            Placement::read(&path),
            Some(Placement {
                maximized: true,
                ..normal
            })
        );
    }
}
