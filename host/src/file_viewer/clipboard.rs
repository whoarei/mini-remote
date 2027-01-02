//! A single clipboard offer belongs to one authenticated viewer, target and lease.
//! The UI publishes only display names. File reads go directly to the transfer
//! worker, never through GTK, the viewer's message loop or its JSON pipe.
use super::*;
use mini_core::files::Selection;
use std::sync::{
    mpsc::{self, Receiver, Sender, TryRecvError},
    Arc,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

enum Event {
    #[cfg(windows)]
    Ready(Vec<PathBuf>),
    #[cfg(target_os = "linux")]
    Mounted(linux::Mount),
    Manual,
    #[cfg(windows)]
    Lost,
}

pub(super) struct Offer {
    selection: Arc<Selection>,
    events: Receiver<Event>,
    ready: bool,
    started: Instant,
    #[cfg(target_os = "linux")]
    mount: Option<linux::Mount>,
}

impl Offer {
    pub fn new(selection: Arc<Selection>, enabled: bool, _sequence: u32) -> Self {
        let (tx, events) = mpsc::channel();
        if enabled {
            let files = selection.clone();
            let _ = std::thread::Builder::new()
                .name("clipboard-files".into())
                .spawn(move || {
                    #[cfg(target_os = "linux")]
                    linux::publish(files, tx);
                    #[cfg(windows)]
                    windows::publish(files, tx, _sequence);
                });
        } else {
            let _ = tx.send(Event::Manual);
        }
        Self {
            selection,
            events,
            ready: false,
            started: Instant::now(),
            #[cfg(target_os = "linux")]
            mount: None,
        }
    }

    pub fn pending(&self) -> bool {
        self.selection.active()
    }
    pub fn ready(&self) -> bool {
        self.ready && self.pending()
    }
    pub fn discardable(&self) -> bool {
        self.pending() || !self.selection.available()
    }

    pub fn save(&self) -> bool {
        self.ready && self.selection.save()
    }

    pub fn revoke(&self) {
        self.selection.revoke();
    }

    pub fn poll(&mut self, scope: Scope) -> Result<Option<Panel>> {
        if !self.selection.available() {
            anyhow::bail!("clipboard revoked");
        }
        if !self.pending() {
            return Ok(None);
        }
        let paths = match self.events.try_recv() {
            #[cfg(windows)]
            Ok(Event::Lost) => anyhow::bail!("clipboard changed"),
            #[cfg(windows)]
            Ok(Event::Ready(paths)) => Some(paths),
            #[cfg(target_os = "linux")]
            Ok(Event::Mounted(mount)) => {
                let paths = mount.paths.clone();
                self.mount = Some(mount);
                Some(paths)
            }
            Ok(Event::Manual) => None,
            Err(TryRecvError::Disconnected) if self.ready => return Ok(None),
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty)
                if self.ready || self.started.elapsed() < Duration::from_secs(3) =>
            {
                return Ok(None)
            }
            Err(_) => anyhow::bail!("clipboard provider timeout"),
        };
        self.ready = true;
        let mut panel = Panel::new(scope, Mode::Copy, "已复制远端文件");
        panel.detail = if paths.is_some() {
            "在本机文件夹粘贴时按需读取"
        } else {
            "请点输入菜单「取回远端文件」"
        }
        .into();
        panel.running = false;
        panel.offered = true;
        panel.virtual_paths = paths.unwrap_or_default();
        Ok(Some(panel))
    }
}

// GTK paths and Windows virtual files share a flat namespace. The original
// names are validated by mini-core, but distinct source folders may contain
// identically named files. Never expose an absolute source path.
fn names(selection: &Selection) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    selection
        .items()
        .iter()
        .map(|(name, _)| {
            let path = std::path::Path::new(name);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
            let suffix = &name[stem.len()..];
            let mut value = name.clone();
            let mut i = 1;
            while !used.insert(value.to_lowercase()) {
                value = format!("{stem} ({i}){suffix}");
                i += 1;
            }
            value
        })
        .collect()
}
