use anyhow::Result;
use mini_core::{desktop::config_dir, telemetry::log, Quality};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{fs, io::ErrorKind};

// The native UI thread receives a copy before it starts and returns it after
// joining. Width and height are in DIPs, and zero zoom means fit to viewport.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
#[repr(C)]
pub struct Preferences {
    pub width: i32,
    pub height: i32,
    pub maximized: i32,
    pub zoom_permille: i32,
    pub sharpness: i32,
    pub pinned: i32,
    pub quality: i32,
    pub volume: i32,
    pub x: i32,
    pub y: i32,
    pub native_video: i32,
    pub fps60: i32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            width: 1120,
            height: 680,
            maximized: 0,
            zoom_permille: 0,
            sharpness: 2,
            pinned: 0,
            quality: Quality::default() as i32,
            volume: 70,
            x: i32::MIN,
            y: i32::MIN,
            native_video: 0,
            fps60: 0,
        }
    }
}

impl Preferences {
    pub fn profile(self) -> Quality {
        Quality::ALL
            .get(self.quality as usize)
            .copied()
            .unwrap_or_default()
    }

    fn validated(mut self) -> Self {
        let initial = Self::default();
        if !(552..=16384).contains(&self.width) {
            self.width = initial.width;
        }
        if !(310..=16384).contains(&self.height) {
            self.height = initial.height;
        }
        if !(100..=4000).contains(&self.zoom_permille) {
            self.zoom_permille = 0;
        }
        if !(0..=3).contains(&self.sharpness) {
            self.sharpness = initial.sharpness;
        }
        self.maximized = i32::from(self.maximized == 1);
        self.pinned = i32::from(self.pinned == 1);
        self.quality = self.profile() as i32;
        self.native_video = i32::from(self.native_video == 1);
        self.fps60 = i32::from(self.fps60 == 1);
        self.volume = self.volume.clamp(0, 100);
        self
    }
    fn read_from(dir: &std::path::Path) -> Result<Self> {
        if let Some(v) = mini_core::storage::read_file(&dir.join("viewer.json")) {
            if let Ok(p) = serde_json::from_value::<Self>(v) {
                return Ok(p.validated());
            }
        }
        match fs::read(dir.join("viewer.json")) {
            Ok(bytes) => Ok(serde_json::from_slice::<Self>(&bytes)?.validated()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn load() -> Self {
        config_dir()
            .and_then(|dir| Self::read_from(&dir))
            .unwrap_or_else(|_| {
                log("viewer_settings_error", json!({"action":"load"}));
                Self::default()
            })
    }
    pub fn save(self) -> Result<()> {
        self.save_to(&config_dir()?)
    }
    fn save_to(self, dir: &std::path::Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let temp = dir.join(format!("viewer.{}.tmp", std::process::id()));
        fs::write(&temp, serde_json::to_vec_pretty(&self.validated())?)?;
        fs::rename(temp, dir.join("viewer.json"))?;
        let _ = mini_core::storage::mirror(&dir.join("viewer.json"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_partial_or_invalid_settings() {
        assert_eq!(Preferences::default().zoom_permille, 0);
        assert_eq!(Preferences::default().profile(), Quality::High);
        let input = br#"{"zoom_permille":-1,"width":0,"quality":99,"sharpness":4,"pinned":1}"#;
        assert_eq!(
            serde_json::from_slice::<Preferences>(input)
                .unwrap()
                .validated(),
            Preferences {
                pinned: 1,
                ..Preferences::default()
            }
        );
    }
    #[test]
    fn preserves_user_choices() {
        let p = Preferences {
            width: 920,
            height: 550,
            maximized: 1,
            zoom_permille: 1520,
            sharpness: 0,
            pinned: 1,
            quality: 3,
            volume: 64,
            x: -1024,
            y: 45,
            native_video: 1,
            fps60: 1,
        };
        let folder =
            std::env::temp_dir().join(format!("mini-remote-display-test-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        assert_eq!(
            Preferences::read_from(&folder).unwrap(),
            Preferences::default()
        );
        Preferences::default().save_to(&folder).unwrap();
        p.save_to(&folder).unwrap();
        assert_eq!(Preferences::read_from(&folder).unwrap(), p);
        fs::remove_file(folder.join("viewer.json")).unwrap();
        fs::remove_dir(folder).unwrap();
    }
}
