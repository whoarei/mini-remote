//! Outbound bindings retain their platform-specific on-disk format. Only a
//! confirmed result for the current key may change an existing record.
use super::{atomic, bindings_dir, index_binding, private_dir};
use crate::{
    access::{valid_key, Keys, TrustDenied},
    signaling::Signal,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{Ipv4Addr, TcpStream},
    path::Path,
};

#[derive(Serialize, Deserialize)]
pub struct Binding {
    #[cfg_attr(unix, serde(skip))]
    pub id: String,
    #[cfg(windows)]
    pub name: String,
    #[cfg(windows)]
    pub ip: Ipv4Addr,
    #[cfg_attr(unix, serde(flatten))]
    pub keys: Keys,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

// Serialize only the local file update, never a network operation. The
// viewer, settings UI and subsequent enrollments run in different processes.
fn modify<T>(dir: &Path, action: impl FnOnce() -> Result<T>) -> Result<T> {
    private_dir(dir)?;
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let guard = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.with_extension("lock"))?;
    super::lock_exclusive(&guard)?;
    action()
}

pub fn forget(id: &str) -> Result<()> {
    ensure!(valid_key(id));
    let dir = bindings_dir()?;
    modify(&dir, || Ok(fs::remove_file(dir.join(id))?))
}

impl Binding {
    pub fn load(id: &str) -> Result<Self> {
        Self::read(&bindings_dir()?, id)
    }

    fn read(dir: &Path, id: &str) -> Result<Self> {
        ensure!(valid_key(id));
        let bytes = fs::read(dir.join(id))?;
        #[cfg(windows)]
        let bytes = super::crypto::dpapi(&bytes, false)?;
        #[cfg(target_os = "android")]
        let bytes = super::android::protect(id.as_bytes(), &bytes, false)?;
        let record: Self = serde_json::from_slice(&bytes)?;
        #[cfg(unix)]
        let record = Self {
            id: id.into(),
            ..record
        };
        ensure!(record.id == id && valid_key(&record.keys.public));
        Ok(record)
    }

    fn write(&self, dir: &Path) -> Result<()> {
        ensure!(valid_key(&self.id) && valid_key(&self.keys.public));
        let bytes = serde_json::to_vec(self)?;
        #[cfg(windows)]
        let bytes = super::crypto::dpapi(&bytes, true)?;
        #[cfg(target_os = "android")]
        let bytes = super::android::protect(self.id.as_bytes(), &bytes, true)?;
        atomic(&dir.join(&self.id), &bytes, true)
    }

    pub fn save(&self) -> Result<()> {
        let dir = bindings_dir()?;
        modify(&dir, || self.write(&dir))?;
        let _ = index_binding(&self.id);
        Ok(())
    }

    fn sync(
        &self,
        dir: &Path,
        _remote: Option<Ipv4Addr>,
        denial: Option<TrustDenied>,
    ) -> Result<()> {
        modify(dir, || {
            let mut current = Self::read(dir, &self.id)?;
            if current.keys.public != self.keys.public {
                // A different binding replaced this one while login was pending.
                return Ok(());
            }
            if denial == Some(TrustDenied::Removed) {
                fs::remove_file(dir.join(&self.id))?;
                return Ok(());
            }
            let paused = denial == Some(TrustDenied::Paused);
            let changed = current.paused != paused;
            #[cfg(windows)]
            let changed = changed || _remote.is_some_and(|ip| current.ip != ip);
            if changed {
                current.paused = paused;
                #[cfg(windows)]
                if let Some(ip) = _remote {
                    current.ip = ip;
                }
                current.write(dir)?;
            }
            Ok(())
        })
    }

    pub fn login(&self, socket: TcpStream, retry: bool, target: Option<&str>) -> Result<Signal> {
        let std::net::IpAddr::V4(remote) = socket.peer_addr()?.ip() else {
            anyhow::bail!("IPv4 required");
        };
        self.login_at(socket, retry, target, Some(remote))
    }

    /// A relay endpoint must never replace the last known direct address.
    pub(crate) fn login_at(
        &self,
        socket: TcpStream,
        retry: bool,
        target: Option<&str>,
        direct: Option<Ipv4Addr>,
    ) -> Result<Signal> {
        let result = self.keys.login_device(socket, &self.id, retry, target);
        let denial = match &result {
            Ok(_) => None,
            Err(error) => match error.downcast_ref::<TrustDenied>() {
                Some(reason) => Some(*reason),
                None => return result,
            },
        };
        self.sync(&bindings_dir()?, direct, denial)
            .context("无法更新本机绑定，请刷新设备列表")?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str) -> Result<Binding> {
        Ok(Binding {
            id: id.into(),
            keys: Keys::new()?,
            paused: false,
            #[cfg(windows)]
            name: "test".into(),
            #[cfg(windows)]
            ip: Ipv4Addr::LOCALHOST,
        })
    }

    #[test]
    fn sync_is_scoped_to_both_keys_and_does_not_resurrect_forgotten_records() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("trusted");
        private_dir(&dir)?;
        let host = "ab".repeat(32);
        let first = record(&host)?;
        let other = record(&"cd".repeat(32))?;
        let ip = Some(Ipv4Addr::new(192, 0, 2, 90));
        first.write(&dir)?;
        other.write(&dir)?;
        first.sync(&dir, ip, Some(TrustDenied::Paused))?;
        assert!(Binding::read(&dir, &host)?.paused);
        first.sync(&dir, None, None)?;
        assert!(!Binding::read(&dir, &host)?.paused);
        #[cfg(windows)]
        assert_eq!(Some(Binding::read(&dir, &host)?.ip), ip);
        let replacement = record(&host)?;
        replacement.write(&dir)?;
        first.sync(&dir, ip, Some(TrustDenied::Removed))?;
        assert_eq!(
            Binding::read(&dir, &host)?.keys.public,
            replacement.keys.public
        );
        replacement.sync(&dir, ip, Some(TrustDenied::Removed))?;
        let _ = first.sync(&dir, ip, None);
        assert!(!dir.join(&host).exists());
        assert_eq!(
            Binding::read(&dir, &other.id)?.keys.public,
            other.keys.public
        );
        Ok(())
    }
}
