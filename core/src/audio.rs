//! Authorised render endpoints only. Neither side enumerates microphones.
mod codec;
mod player;
mod sender;
pub use player::Player;
pub use sender::Sender;

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::{c_char, c_void, CString},
    fs,
    path::PathBuf,
    ptr,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub allowed: Vec<String>,
    pub mapping: BTreeMap<u32, String>,
}
#[derive(Default, Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Settings {
    pub devices: Vec<Device>,
    pub config: Config,
}

extern "C" {
    fn mr_audio_devices(dst: *mut c_char, n: i32) -> i32;
    fn mr_audio_open(id: *const c_char) -> *mut c_void;
    fn mr_audio_read(ctx: *mut c_void, pcm: *mut i16) -> i32;
    fn mr_audio_write(ctx: *mut c_void, pcm: *const i16) -> i32;
    fn mr_audio_close(ctx: *mut c_void);
}
// Device handles (and their COM/PulseAudio state) stay on their owning worker thread.
struct Stream(*mut c_void);
impl Stream {
    fn open(source: Option<&str>) -> Option<Self> {
        let id = source.map(CString::new).transpose().ok()?;
        let p = unsafe { mr_audio_open(id.as_ref().map_or(ptr::null(), |v| v.as_ptr())) };
        if p.is_null() {
            None
        } else {
            Some(Self(p))
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { mr_audio_close(self.0) }
    }
}
fn devices() -> Vec<Device> {
    let mut bytes = vec![0u8; 65536];
    let n = unsafe { mr_audio_devices(bytes.as_mut_ptr().cast(), 65536) };
    if !(1..=65536).contains(&n) {
        return vec![];
    }
    let Ok(text) = std::str::from_utf8(&bytes[..n as usize]) else {
        return vec![];
    };
    let mut items = text.split_terminator('\0');
    let mut result = Vec::new();
    while let (Some(id), Some(name)) = (items.next(), items.next()) {
        if id.is_empty() || id.len() > 1024 {
            return vec![];
        }
        let name = name.chars().filter(|c| !c.is_control()).take(56).collect();
        result.push(Device {
            id: id.to_owned(),
            name,
        });
    }
    // Identical HDMI monitors can report the same product name. The suffix
    // stays attached to the endpoint even when the default device changes.
    let mut counts = BTreeMap::new();
    for d in &result {
        *counts.entry(d.name.clone()).or_insert(0) += 1;
    }
    for d in &mut result {
        if counts[&d.name] > 1 || d.name.is_empty() {
            use sha2::{Digest, Sha256};
            let suffix = hex::encode(&Sha256::digest(d.id.as_bytes())[..2]);
            d.name = format!("{} · {suffix}", d.name);
        }
    }
    result
}
fn path() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(unix)]
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    Ok(dir
        .context("找不到用户配置目录")?
        .join("mini-remote/audio.json"))
}
fn config() -> Config {
    path()
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
pub fn settings() -> Settings {
    Settings {
        config: config(),
        devices: devices(),
    }
}
pub fn save(config: &Config) -> Result<()> {
    ensure!(
        config.allowed.len() <= 128
            && config.mapping.len() <= 16
            && config.mapping.keys().all(|id| (1..=16).contains(id))
            && config
                .allowed
                .iter()
                .chain(config.mapping.values())
                .all(|id| id.len() <= 1024 && !id.contains('\0')),
        "声音设置无效"
    );
    let path = path()?;
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    let result = (|| -> Result<()> {
        serde_json::to_writer(&mut file, config)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
