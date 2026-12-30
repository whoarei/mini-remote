//! File I/O belongs to the logged-in desktop. In service mode this state
//! lives in the interactive worker, never in the privileged broker.
use mini_core::files::{Mode, Packet, Scope, Transfer, Update, Wire};
use std::path::PathBuf;

#[cfg(windows)]
extern "C" {
    fn win_file_read(out: *mut u16, cap: usize) -> usize;
    fn win_file_write(paths: *const u16, len: usize, before: u32, target: usize) -> bool;
    fn win_file_target() -> usize;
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
}

impl Host {
    pub fn scope(&self) -> Option<Scope> {
        self.active.as_ref().map(|job| job.scope)
    }

    pub fn stop(&mut self) {
        self.paste = None;
        self.active = None;
    }

    pub fn copy(&mut self, scope: Scope, paths: Vec<PathBuf>) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.active = Transfer::send(scope, Mode::Copy, paths).ok();
        self.active.is_some()
    }

    pub fn receive(&mut self, packet: Packet, _user: u64) -> Option<Packet> {
        let scope = packet.scope;
        if let Wire::Offer { mode, .. } = packet.event {
            if mode == Mode::Copy || self.active.is_some() {
                return Some(scope.cancel(true));
            }
            self.active = Transfer::accept(packet).ok();
            if self.active.is_none() {
                return Some(scope.cancel(true));
            }
            if mode == Mode::Paste {
                #[cfg(windows)]
                {
                    self.paste = Some((crate::clipboard_sequence(), unsafe { win_file_target() }));
                }
                #[cfg(unix)]
                {
                    self.paste = Some(crate::text::FilePaste::arm(_user));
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
                    let pasted = self.paste.is_some_and(|(sequence, target)| {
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
