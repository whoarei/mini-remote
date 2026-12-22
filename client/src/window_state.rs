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
use windows_sys::Win32::{
    Foundation::RECT,
    UI::WindowsAndMessaging::{
        GetWindowPlacement, IsZoomed, SetWindowPlacement, SetWindowPos, SWP_NOACTIVATE,
        SWP_NOZORDER, WINDOWPLACEMENT,
    },
};

// A minimized stub can briefly be reported as an ordinary window.
const MIN_VISIBLE: f64 = 64.;
const MIN_WIDTH: f64 = 430.;
const MIN_HEIGHT: f64 = 440.;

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
            && p.width <= 65536
            && p.height <= 65536
            && p.width.min(p.height) as f64 >= MIN_VISIBLE * p.scale)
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
        let width = pixels(self.width, MIN_WIDTH, w);
        let height = pixels(self.height, MIN_HEIGHT, h);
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

    fn overlap(self, (x, y, w, h): (i32, i32, u32, u32)) -> (i64, i64) {
        let dx =
            (self.x as i64 + self.width as i64).min(x as i64 + w as i64) - self.x.max(x) as i64;
        let dy =
            (self.y as i64 + self.height as i64).min(y as i64 + h as i64) - self.y.max(y) as i64;
        (dx.max(0), dy.max(0))
    }

    fn usable(self, m: &Monitor) -> bool {
        let area = work_area(m);
        let (dx, dy) = self.overlap(area);
        let minimum = MIN_VISIBLE * m.scale_factor();
        dx as f64 >= minimum.min(area.2 as f64)
            && dy as f64 >= minimum.min(area.3 as f64)
            && self.width >= ((MIN_WIDTH * self.scale).floor() as u32).min(area.2)
            && self.height >= ((MIN_HEIGHT * self.scale).floor() as u32).min(area.3)
            && self.width.max(self.height) <= 65536
    }

    fn default_on(window: &WebviewWindow, monitor: &Monitor) -> Self {
        let config = window.app_handle().config();
        let (width, height) = config
            .app
            .windows
            .iter()
            .find(|w| w.label == window.label())
            .map_or((950., 600.), |w| (w.width, w.height));
        Self {
            x: 0,
            y: 0,
            width: width.round() as u32,
            height: height.round() as u32,
            scale: 1.,
            maximized: false,
        }
        .fit(work_area(monitor), monitor.scale_factor(), true)
    }

    fn on_screen(self, window: &WebviewWindow) -> tauri::Result<Self> {
        let overlap = |m: &Monitor| {
            let (dx, dy) = self.overlap(work_area(m));
            dx * dy
        };
        let target = window
            .available_monitors()?
            .into_iter()
            .filter(|m| self.usable(m))
            .max_by_key(overlap);
        if let Some(monitor) = target {
            Ok(self.fit(work_area(&monitor), monitor.scale_factor(), false))
        } else if let Some(primary) = window.primary_monitor()? {
            Ok(Self::default_on(window, &primary))
        } else {
            Self::normal(window)
        }
    }

    fn apply(self, window: &WebviewWindow) -> tauri::Result<()> {
        // Set the outer rectangle in one operation, including the native frame
        // when the tray is unavailable. This must leave --tray launches hidden.
        if unsafe {
            SetWindowPos(
                window.hwnd()?.0,
                std::ptr::null_mut(),
                self.x,
                self.y,
                self.width as i32,
                self.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        if self.maximized {
            window.maximize()?;
        }
        Ok(())
    }
}

fn work_area(m: &Monitor) -> (i32, i32, u32, u32) {
    let area = m.work_area();
    (
        area.position.x,
        area.position.y,
        area.size.width,
        area.size.height,
    )
}

// The main window is a regular top-level window. Its Win32 restore rectangle
// uses workspace coordinates, unlike the screen coordinates stored on disk.
fn workspace_offset(m: &Monitor) -> (i32, i32) {
    let work = m.work_area().position;
    (work.x - m.position().x, work.y - m.position().y)
}

fn restore_usable(r: RECT, m: &Monitor) -> bool {
    let (dx, dy) = workspace_offset(m);
    Placement {
        x: r.left.saturating_add(dx),
        y: r.top.saturating_add(dy),
        width: r.right.saturating_sub(r.left).max(0) as u32,
        height: r.bottom.saturating_sub(r.top).max(0) as u32,
        scale: m.scale_factor(),
        maximized: false,
    }
    .usable(m)
}

fn repair(window: &WebviewWindow) -> tauri::Result<()> {
    if window.is_minimized()? || !window.is_visible()? {
        return Ok(());
    }
    let hwnd = window.hwnd()?.0;
    let current = Placement::normal(window)?;
    let monitors = window.available_monitors()?;
    if monitors.is_empty() {
        return Ok(());
    }
    let maximized = unsafe { IsZoomed(hwnd) } != 0;
    let mut native = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if maximized && unsafe { GetWindowPlacement(hwnd, &mut native) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let restore_ok = !maximized
        || monitors
            .iter()
            .any(|m| restore_usable(native.rcNormalPosition, m));
    if restore_ok && monitors.iter().any(|m| current.usable(m)) {
        return Ok(());
    }
    let primary = window
        .primary_monitor()?
        .unwrap_or_else(|| monitors[0].clone());
    let target = Placement::default_on(window, &primary);
    if maximized {
        // Keep the maximized state but fix where Restore will put the window.
        let (dx, dy) = workspace_offset(&primary);
        let left = target.x - dx;
        let top = target.y - dy;
        native.rcNormalPosition = RECT {
            left,
            top,
            right: left + target.width as i32,
            bottom: top + target.height as i32,
        };
        if unsafe { SetWindowPlacement(hwnd, &native) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    } else {
        target.apply(window)?;
    }
    if let Some(writer) = window.try_state::<Writer>() {
        writer.record(Placement {
            maximized,
            ..target
        });
    }
    mini_core::telemetry::log(
        "window_recovered",
        serde_json::json!({"maximized":maximized}),
    );
    Ok(())
}

pub fn recover(window: &WebviewWindow) {
    if repair(window).is_err() {
        mini_core::telemetry::log("window_recovery_error", serde_json::json!({}));
    }
}

struct Writer {
    last: Mutex<Placement>,
    tx: mpsc::Sender<Option<Placement>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Writer {
    fn record(&self, next: Placement) {
        let mut last = self.last.lock().unwrap();
        if next != *last {
            *last = next;
            let _ = self.tx.send(Some(next));
        }
    }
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
        last: Mutex::new(initial),
        tx,
        worker: Mutex::new(Some(worker)),
    });
    let main = window.clone();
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
        if matches!(event, WindowEvent::Focused(true)) {
            recover(&main);
        }
        let Ok(hwnd) = main.hwnd() else { return };
        let Ok(mut next) = Placement::normal(&main) else {
            return;
        };
        let maximized = unsafe { IsZoomed(hwnd.0) } != 0;
        // During a drag, check only the monitor with the largest intersection.
        if !maximized
            && !main
                .current_monitor()
                .is_ok_and(|m| m.is_some_and(|m| next.usable(&m)))
        {
            return;
        }
        let writer = main.state::<Writer>();
        if maximized {
            next = *writer.last.lock().unwrap();
            next.maximized = true;
        }
        writer.record(next);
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
        assert_eq!(WINDOW.overlap((-1920, 32, 1920, 1048)), (950, 600));
        assert_eq!(WINDOW.overlap((0, 0, 1920, 1080)), (0, 600));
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
            x: -32000,
            y: -32000,
            width: 237,
            height: 39,
            ..WINDOW
        }
        .save(&path)
        .unwrap();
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
        context.config_mut().app.windows[0].create = false;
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
        let default = Placement {
            maximized: false,
            ..WINDOW
        }
        .fit(work_area(&monitor), monitor.scale_factor(), true);
        let parked = Placement {
            x: -32000,
            y: -32000,
            ..WINDOW
        };
        assert_eq!(parked.on_screen(&window).unwrap(), default);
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
        crate::tray::show(&handle);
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
        // Windows can leave a "visible", non-iconic window parked off screen.
        // Reopening from the tray or a second launch must recover this instance.
        let normal = Placement::normal(&window).unwrap();
        window
            .set_position(tauri::PhysicalPosition::new(-32000, -32000))
            .unwrap();
        pump();
        assert!(window.is_visible().unwrap() && !window.is_minimized().unwrap());
        assert!(Placement::normal(&window).unwrap().x < -30000);
        thread::sleep(Duration::from_millis(400));
        assert_eq!(Placement::read(&path), Some(normal));
        crate::tray::show(&handle);
        pump();
        assert_eq!(Placement::normal(&window).unwrap(), default);

        window.set_size(tauri::PhysicalSize::new(237, 39)).unwrap();
        pump();
        assert!(!Placement::normal(&window).unwrap().usable(&monitor));
        crate::tray::show(&handle);
        pump();
        assert_eq!(Placement::normal(&window).unwrap(), default);

        // Maximizing makes the frame visible while the restore rectangle
        // can still contain the parked coordinates.
        window
            .set_position(tauri::PhysicalPosition::new(-32000, -32000))
            .unwrap();
        pump();
        window.maximize().unwrap();
        pump();
        crate::tray::show(&handle);
        pump();
        assert_ne!(unsafe { IsZoomed(window.hwnd().unwrap().0) }, 0);
        window.unmaximize().unwrap();
        pump();
        assert_eq!(Placement::normal(&window).unwrap(), default);

        window.minimize().unwrap();
        pump();
        window.hide().unwrap();
        pump();
        crate::tray::show(&handle);
        pump();
        assert!(window.is_visible().unwrap() && !window.is_minimized().unwrap());
        assert_eq!(Placement::normal(&window).unwrap(), default);
        window.hide().unwrap();
        window
            .set_position(tauri::PhysicalPosition::new(-90000, -90000))
            .unwrap();
        pump();
        crate::tray::show(&handle);
        pump();
        assert_eq!(Placement::normal(&window).unwrap(), default);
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
