//! Process-lifetime indicators shared by the desktop and input workers.
//! On Windows a service may have controllers even without an attached tray.
use std::io;

#[derive(Clone, Copy)]
pub enum Signal {
    Controller,
    Editing,
}

#[cfg(windows)]
pub type Guard = std::os::windows::io::OwnedHandle;
#[cfg(windows)]
impl Signal {
    fn name(self) -> *const u16 {
        match self {
            Self::Controller => windows_sys::w!(r"Global\MiniRemote.Controller.1"),
            Self::Editing => windows_sys::w!(r"Global\MiniRemote.LocalEdit.1"),
        }
    }
    pub fn hold(self) -> io::Result<Guard> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::CreateEventW;
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 1, self.name()) };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { Guard::from_raw_handle(h) })
    }
    pub fn present(self) -> bool {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND},
            System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE},
        };
        let h = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, self.name()) };
        if h.is_null() {
            // The service and user have different default ACLs.
            return io::Error::last_os_error().raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32);
        }
        unsafe {
            CloseHandle(h);
        }
        true
    }
}

#[cfg(unix)]
pub type Guard = std::fs::File;
#[cfg(unix)]
impl Signal {
    fn open(self, create: bool) -> io::Result<Guard> {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = crate::desktop::config_dir().map_err(io::Error::other)?;
        if create {
            std::fs::create_dir_all(&dir)?;
        }
        let name = match self {
            Self::Controller => ".controller.lock",
            Self::Editing => ".local-edit.lock",
        };
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(name))
    }
    pub fn hold(self) -> io::Result<Guard> {
        let file = self.open(true)?;
        // Many controllers may be active. Conversely, the editor is unique
        // and concurrent input workers must not block each other's probes.
        let acquire = || match self {
            Self::Controller => file.try_lock_shared(),
            Self::Editing => file.try_lock(),
        };
        for _ in 0..4 {
            match acquire() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(1))
                }
                Err(e) => return Err(e.into()),
            }
        }
        acquire()?;
        Ok(file)
    }
    pub fn present(self) -> bool {
        match self.open(false) {
            Ok(file) => match self {
                Self::Controller => file.try_lock().is_err(),
                Self::Editing => file.try_lock_shared().is_err(),
            },
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        }
    }
}
