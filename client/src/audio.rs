use mini_core::{
    audio::{self, Config, Player, Settings},
    Display, Msg,
};

extern "C" {
    fn win_monitors(out: *mut [i32; 5], count: i32) -> i32;
    fn viewer_audio(
        generation: i32,
        selected: i32,
        current: *const u16,
        names: *const *const u16,
        count: usize,
    );
}

#[tauri::command]
pub async fn audio_settings() -> Result<(Settings, Vec<Display>), String> {
    tauri::async_runtime::spawn_blocking(|| {
        // Match the left-to-right display IDs used by the capture worker.
        let mut monitors = [[0; 5]; 16];
        let n = unsafe { win_monitors(monitors.as_mut_ptr(), 16) };
        if !(1..=16).contains(&n) {
            return Err("未能读取显示器列表".to_owned());
        }
        let list = &mut monitors[..n as usize];
        list.sort();
        let displays = list
            .iter()
            .enumerate()
            .map(|(i, &[x, y, w, h, primary])| Display {
                id: i as u32 + 1,
                x,
                y,
                w: w as u32,
                h: h as u32,
                primary: primary != 0,
            })
            .collect();
        Ok((audio::settings(), displays))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn save_audio(config: Config) -> Result<(), String> {
    audio::save(&config).map_err(|e| e.to_string())
}

pub struct ViewerAudio {
    pub player: Player,
    generation: i32,
}

impl ViewerAudio {
    pub fn new(volume: u8) -> Self {
        let mut player = Player::default();
        player.set("follow".into(), volume);
        Self {
            player,
            generation: 0,
        }
    }

    pub fn update(&mut self, msg: &Msg) {
        if matches!(msg, Msg::AudioState {devices, ..} if *devices != self.player.devices) {
            self.generation = self.generation.wrapping_add(1);
        }
        self.player.update(msg);
        self.refresh();
    }

    fn refresh(&self) {
        let player = &self.player;
        if !player.supported {
            return;
        }
        let selected = match player.mode.as_str() {
            "follow" => -2,
            "default" => -1,
            id => player
                .devices
                .iter()
                .position(|d| d.id == id)
                .map_or(-3, |i| i as i32),
        };
        fn wide(value: &str) -> Vec<u16> {
            value
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect::<String>()
                .encode_utf16()
                .chain([0])
                .collect()
        }
        let current = wide(&player.current);
        let names: Vec<_> = player.devices.iter().map(|d| wide(&d.name)).collect();
        let pointers: Vec<_> = names.iter().map(|s| s.as_ptr()).collect();
        // The native adapter copies the strings before posting to the window thread.
        unsafe {
            viewer_audio(
                self.generation,
                selected,
                current.as_ptr(),
                pointers.as_ptr(),
                pointers.len(),
            )
        };
    }

    pub fn select(&mut self, index: i32, generation: i32) {
        let mode = match index {
            -2 => "follow".into(),
            -1 => "default".into(),
            i if generation == self.generation => {
                let Some(device) = self.player.devices.get(i as usize) else {
                    return;
                };
                device.id.clone()
            }
            // Never reinterpret a click on a device removed during a menu interaction.
            _ => return,
        };
        self.player.set(mode, self.player.volume);
        self.refresh();
    }

    pub fn volume(&mut self, value: i32) {
        self.player
            .set(self.player.mode.clone(), value.clamp(0, 100) as u8);
    }
}
