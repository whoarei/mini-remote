//! File I/O belongs to the logged-in desktop. In service mode this state
//! lives in the interactive worker, never in the privileged broker.
use mini_core::files::{Mode, Packet, Scope, Transfer, Update, Wire};
use std::path::PathBuf;

#[cfg(windows)]
extern "C" {
    fn win_file_read(out: *mut u16, cap: usize) -> usize;
    fn win_file_write(paths: *const u16, len: usize, before: u32, target: usize) -> bool;
    fn win_file_target() -> usize;
    fn win_shell_files(x: i32, y: i32, source: bool, names: *mut u16, cap: usize) -> usize;
}

#[cfg(windows)]
fn shell_paths((x, y): (i32, i32), source: bool) -> anyhow::Result<Vec<PathBuf>> {
    let mut buffer = vec![0u16; 65536];
    let n = unsafe { win_shell_files(x, y, source, buffer.as_mut_ptr(), buffer.len()) };
    anyhow::ensure!(n > 0 && n <= buffer.len());
    let mut paths = Vec::new();
    for name in buffer[..n].split(|&c| c == 0).take_while(|s| !s.is_empty()) {
        let path = PathBuf::from(String::from_utf16(name)?);
        anyhow::ensure!(path.is_absolute());
        paths.push(path);
    }
    Ok(paths)
}

#[cfg(windows)]
pub(crate) fn drop_folder(point: (i32, i32)) -> anyhow::Result<PathBuf> {
    use anyhow::Context;
    let path = shell_paths(point, false)?
        .pop()
        .context("missing drop target")?;
    anyhow::ensure!(path.is_dir());
    path.canonicalize().context("invalid drop target")
}

#[cfg(windows)]
pub fn clipboard_files() -> Option<Vec<PathBuf>> {
    let mut buffer = vec![0u16; 65536];
    let n = unsafe { win_file_read(buffer.as_mut_ptr(), buffer.len()) };
    if n == 0 {
        return None;
    }
    Some(
        buffer
            .get(..n)
            .unwrap_or_default()
            .split(|&c| c == 0)
            .take_while(|name| !name.is_empty())
            .map(|name| String::from_utf16(name).map(PathBuf::from))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_default(),
    )
}

#[cfg(windows)]
pub fn write_files(paths: &[PathBuf], sequence: u32, target: usize) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let mut names = Vec::new();
    for path in paths {
        names.extend(path.as_os_str().encode_wide().chain([0]));
    }
    unsafe { win_file_write(names.as_ptr(), names.len(), sequence, target) }
}

#[derive(Default)]
pub(crate) struct Host {
    active: Option<Transfer>,
    #[cfg(windows)]
    paste: Option<(u32, usize)>,
    #[cfg(unix)]
    paste: Option<crate::text::FilePaste>,
    #[cfg(unix)]
    grab: Option<(Scope, crate::text::FileGrab)>,
}

impl Host {
    pub fn sending(&self) -> bool {
        self.active.as_ref().is_some_and(|job| job.mode.download())
    }
    pub fn timed_out(&self) -> bool {
        self.active.as_ref().is_some_and(Transfer::timed_out)
    }
    pub fn grabbing(&self) -> bool {
        #[cfg(unix)]
        return self.grab.is_some();
        #[cfg(windows)]
        false
    }
    pub fn scope(&self) -> Option<Scope> {
        #[cfg(unix)]
        if let Some((scope, _)) = &self.grab {
            return Some(*scope);
        }
        self.active.as_ref().map(|job| job.scope)
    }

    pub fn stop(&mut self) {
        #[cfg(unix)]
        {
            self.grab = None;
        }
        self.paste = None;
        self.active = None;
    }

    pub fn copy(&mut self, scope: Scope, paths: Vec<PathBuf>) -> bool {
        if self.scope().is_some() {
            return false;
        }
        self.active = Transfer::send(scope, Mode::Copy, paths).ok();
        self.active.is_some()
    }

    pub fn receive(
        &mut self,
        packet: Packet,
        _user: u64,
        point: Option<(i32, i32)>,
    ) -> Option<Packet> {
        let scope = packet.scope;
        if matches!(packet.event, Wire::RequestDrag {}) {
            let Some(origin) = point.filter(|_| self.scope().is_none()) else {
                return Some(scope.cancel(true));
            };
            #[cfg(windows)]
            {
                self.active = Transfer::drag_source(scope, move || {
                    // Let the shell finish cancelling its native drag image.
                    std::thread::sleep(std::time::Duration::from_millis(45));
                    shell_paths(origin, true)
                })
                .ok();
                if self.active.is_none() {
                    return Some(scope.cancel(true));
                }
            }
            #[cfg(unix)]
            {
                self.grab = Some((scope, crate::text::FileGrab::new(_user, origin)));
            }
        } else if let Wire::Offer { mode, .. } = packet.event {
            if mode.download() || self.scope().is_some() {
                return Some(scope.cancel(true));
            }
            #[cfg(windows)]
            let job = if matches!(mode, Mode::DropAt { .. }) {
                let Some(point) = point else {
                    return Some(scope.cancel(true));
                };
                Transfer::accept_in(packet, move || drop_folder(point))
            } else {
                Transfer::accept(packet)
            };
            #[cfg(windows)]
            {
                self.active = job.ok();
            }
            #[cfg(unix)]
            {
                self.active = Transfer::accept(packet).ok();
            }
            if self.active.is_none() {
                return Some(scope.cancel(true));
            }
            if mode == Mode::Paste || matches!(mode, Mode::DropAt { .. }) {
                #[cfg(windows)]
                if mode == Mode::Paste {
                    self.paste = Some((crate::clipboard_sequence(), unsafe { win_file_target() }));
                }
                #[cfg(unix)]
                {
                    self.paste = Some(crate::text::FilePaste::arm(_user, point));
                }
            }
        } else if let Some(job) = self.active.as_ref().filter(|j| j.scope == scope) {
            if matches!(packet.event, Wire::Cancel { .. }) {
                self.stop();
            } else if !job.push(packet) {
                self.stop();
                return Some(scope.cancel(true));
            }
        }
        None
    }

    pub fn next(&mut self, #[cfg(unix)] d: &mut crate::Desktop) -> Option<Packet> {
        #[cfg(unix)]
        if let Some((scope, grab)) = &mut self.grab {
            let scope = *scope;
            let paths = grab.poll()?;
            self.grab = None;
            if !d.left_held() {
                return Some(scope.cancel(true));
            }
            d.cancel_drag();
            self.active = Transfer::send(scope, Mode::DragOut, paths).ok();
            if self.active.is_none() {
                return Some(scope.cancel(true));
            }
        }
        let job = self.active.as_mut()?;
        let scope = job.scope;
        #[cfg(unix)]
        if let Some(paste) = &mut self.paste {
            if paste.pending() {
                let pasted = paste.poll(d)?;
                self.stop();
                return Some(scope.packet(Wire::Done { pasted }));
            }
        }
        loop {
            let packet = match job.poll()? {
                Update::Progress(_) => continue,
                Update::Send(packet) => return Some(packet),
                Update::Stopped { .. } => scope.cancel(true),
                Update::Finished { .. } => {
                    self.stop();
                    return None;
                }
                Update::Saved(paths) => {
                    #[cfg(windows)]
                    let pasted = matches!(job.mode, Mode::DropAt { .. })
                        || self.paste.is_some_and(|(sequence, target)| {
                            target != 0 && write_files(&paths, sequence, target)
                        });
                    #[cfg(unix)]
                    let pasted = {
                        if let Some(paste) = &mut self.paste {
                            paste.start(paths);
                            return None;
                        }
                        false
                    };
                    scope.packet(Wire::Done { pasted })
                }
            };
            self.stop();
            return Some(packet);
        }
    }
}
