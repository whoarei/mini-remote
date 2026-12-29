//! The host (possibly a system service) and each viewer run independently.
//! Publish our direction before looking for its opposite, so simultaneous
//! attempts can both fail, but cannot both enter the media session.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;

#[derive(Clone, Copy)]
pub enum Direction {
    Incoming,
    Outgoing,
}

#[must_use]
pub struct Guard {
    _markers: Vec<platform::Marker>,
}

pub fn viewer(link: &crate::signaling::Signal, remote: Ipv4Addr) -> Result<Option<Guard>> {
    if link.view_only {
        return Ok(None);
    }
    let peer = link.identity();
    Direction::Outgoing
        .reserve(
            remote,
            link.is_relayed(),
            peer.as_ref().map(|p| p.0.as_str()),
        )
        .map(Some)
}

impl Direction {
    fn opposite(self) -> Self {
        match self {
            Self::Incoming => Self::Outgoing,
            Self::Outgoing => Self::Incoming,
        }
    }

    fn key(self, value: &str) -> [u8; 32] {
        Sha256::new()
            .chain_update([self as u8])
            .chain_update(value)
            .finalize()
            .into()
    }

    fn keys(self, remote: Ipv4Addr, relayed: bool, device: Option<&str>) -> Result<Keys> {
        ensure!(!relayed || device.is_some(), "中继连接缺少设备身份");
        let mut markers = Vec::new();
        let mut conflicts = Vec::new();
        if let Some(id) = device {
            ensure!(crate::identity::valid(id), "设备身份无效");
            markers.push(self.key(id));
            conflicts.push(self.opposite().key(id));
        }
        if !relayed {
            let legacy = format!("legacy/{remote}");
            let identified = format!("identified/{remote}");
            markers.push(self.key(if device.is_some() {
                &identified
            } else {
                &legacy
            }));
            conflicts.push(self.opposite().key(&legacy));
            if device.is_none() {
                conflicts.push(self.opposite().key(&identified));
            }
        }
        Ok(Keys { markers, conflicts })
    }

    /// Early refusal for known targets, before sending credentials or a request.
    /// The viewer must still reserve the actual peer after authentication.
    pub fn check(self, remote: Ipv4Addr, relayed: bool, expected: Option<&str>) -> Result<()> {
        self.keys(remote, relayed, expected)?.check()
    }

    /// Use the identity proved by signaling, never the discovery name, grant
    /// key or relay IP. Only compare addresses when a direct login is legacy.
    pub fn reserve(self, remote: Ipv4Addr, relayed: bool, device: Option<&str>) -> Result<Guard> {
        let keys = self.keys(remote, relayed, device)?;
        let guard = Guard {
            _markers: keys
                .markers
                .iter()
                .map(platform::hold)
                .collect::<Result<_>>()
                .context("无法登记远控方向")?,
        };
        keys.check()?;
        Ok(guard)
    }
}

struct Keys {
    markers: Vec<[u8; 32]>,
    conflicts: Vec<[u8; 32]>,
}

impl Keys {
    fn check(&self) -> Result<()> {
        for key in &self.conflicts {
            ensure!(
                !platform::present(key)?,
                "不能与同一台设备互相控制，请先断开原连接"
            );
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use anyhow::Result;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND},
        System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE},
    };

    pub type Marker = OwnedHandle;

    fn name(key: &[u8; 32]) -> Vec<u16> {
        format!("Global\\MiniRemote.Direction.1.{}\0", hex::encode(key))
            .encode_utf16()
            .collect()
    }

    pub fn hold(key: &[u8; 32]) -> Result<Marker> {
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 1, name(key).as_ptr()) };
        if h.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }

    pub fn present(key: &[u8; 32]) -> Result<bool> {
        let h = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name(key).as_ptr()) };
        if h.is_null() {
            let error = std::io::Error::last_os_error();
            return match error.raw_os_error().map(|e| e as u32) {
                Some(ERROR_FILE_NOT_FOUND) => Ok(false),
                // The desktop user and the unattended service have different ACLs.
                Some(ERROR_ACCESS_DENIED) => Ok(true),
                _ => Err(error.into()),
            };
        }
        drop(unsafe { OwnedHandle::from_raw_handle(h) });
        Ok(true)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use anyhow::Result;
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

    pub type Marker = std::fs::File;

    // One empty file, with a shared byte-range lock per marker. OFD locks
    // belong to the open file, so closing one controller cannot release
    // another controller's reservation, even when both share an IP.
    fn open() -> Result<Marker> {
        #[cfg(not(test))]
        let dir = crate::desktop::config_dir()?;
        #[cfg(test)]
        let dir = {
            static TEST: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
            TEST.get_or_init(|| tempfile::tempdir().unwrap())
                .path()
                .to_owned()
        };
        crate::storage::private_dir(&dir)?;
        Ok(std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(".directions.lock"))?)
    }

    fn range(file: &Marker, key: &[u8; 32], probe: bool) -> Result<bool> {
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = if probe { libc::F_WRLCK } else { libc::F_RDLCK } as _;
        lock.l_whence = libc::SEEK_SET as _;
        lock.l_start = i64::from_le_bytes(key[..8].try_into().unwrap()) & (i64::MAX >> 1);
        lock.l_len = 1;
        let op = if probe {
            libc::F_OFD_GETLK
        } else {
            libc::F_OFD_SETLK
        };
        if unsafe { libc::fcntl(file.as_raw_fd(), op, &mut lock) } < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(i32::from(lock.l_type) != libc::F_UNLCK)
    }

    pub fn hold(key: &[u8; 32]) -> Result<Marker> {
        let file = open()?;
        range(&file, key, false)?;
        Ok(file)
    }

    pub fn present(key: &[u8; 32]) -> Result<bool> {
        range(&open()?, key, true)
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, *};

    fn device() -> String {
        format!("mr1-{}", hex::encode(rand::random::<[u8; 32]>()))
    }

    #[test]
    fn chain_is_allowed_but_reverse_is_blocked_across_routes() -> Result<()> {
        let ip = "192.0.2.12".parse()?;
        let relay = "192.0.2.13".parse()?;
        let a = device();
        let c = device();
        let incoming = Incoming.reserve(ip, false, Some(&a))?;
        let _other = Outgoing.reserve(ip, false, Some(&c))?;
        assert!(Outgoing.check(ip, false, None).is_err());
        assert!(Outgoing.reserve(relay, false, Some(&a)).is_err());
        assert!(Outgoing.reserve(relay, true, Some(&a)).is_err());
        drop(incoming);
        let _out = Outgoing.reserve(relay, true, Some(&a))?;
        assert!(Incoming.reserve(ip, false, Some(&a)).is_err());
        assert!(Incoming.reserve(relay, true, Some(&a)).is_err());
        let _third = Incoming.reserve(relay, true, Some(&device()))?;
        assert!(Incoming.reserve(relay, true, None).is_err());
        Ok(())
    }

    #[test]
    fn legacy_address_is_held_until_the_last_controller_leaves() -> Result<()> {
        let ip = "192.0.2.24".parse()?;
        let a = Incoming.reserve(ip, false, Some(&device()))?;
        let b = Incoming.reserve(ip, false, Some(&device()))?;
        drop(a);
        assert!(Outgoing.reserve(ip, false, None).is_err());
        drop(b);
        let _legacy = Outgoing.reserve(ip, false, None)?;
        assert!(Incoming.reserve(ip, false, None).is_err());
        assert!(Incoming.reserve(ip, false, Some(&device())).is_err());
        let _other = Incoming.reserve("192.0.2.25".parse()?, false, None)?;
        Ok(())
    }

    #[test]
    fn simultaneous_opposite_attempts_cannot_both_succeed() {
        let id = device();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let attempt = |direction: Direction| {
                barrier.wait();
                let guard = direction.reserve(Ipv4Addr::LOCALHOST, true, Some(&id));
                barrier.wait();
                guard.is_ok()
            };
            let other = s.spawn(move || attempt(Incoming));
            let viewer = attempt(Outgoing);
            assert!(!other.join().unwrap() || !viewer);
        });
    }
}
