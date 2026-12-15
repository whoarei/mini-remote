pub mod pairing;
pub mod rtc;
pub mod telemetry;
use serde::{Deserialize, Serialize};

pub const CONTROL: i32 = 0;
pub const POINTER: i32 = 1;
pub const VIDEO: i32 = 2;
pub const MAX_VIDEO: usize = 4 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Display {
    pub id: u32,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Display {
    pub fn map(&self, x: u16, y: u16) -> (i32, i32) {
        (
            self.x + ((x as u64 * self.w.saturating_sub(1) as u64 + 32767) / 65535) as i32,
            self.y + ((y as u64 * self.h.saturating_sub(1) as u64 + 32767) / 65535) as i32,
        )
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum Msg {
    Displays {
        list: Vec<Display>,
        dual: bool,
    },
    View {
        id: u32,
    }, // zero is a side-by-side composite
    Ready {
        epoch: u32,
        id: u32,
        first: u32,
        w: u32,
        h: u32,
    },
    Ack {
        epoch: u32,
    },
    Select {
        epoch: u32,
        id: u32,
    },
    Selected {
        epoch: u32,
        id: u32,
    },
    Mouse {
        epoch: u32,
        id: u32,
        x: u16,
        y: u16,
        seq: u64,
        button: u8,
        down: bool,
    },
    Key {
        epoch: u32,
        id: u32,
        scan: u16,
        down: bool,
    },
    Release,
    Ping {
        ms: u64,
    },
    Pong {
        ms: u64,
    },
    Stop,
    Cursor {
        epoch: u32,
        id: u32,
        x: u16,
        y: u16,
    },
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maps_edges() {
        let d = Display {
            id: 1,
            x: -1920,
            y: 10,
            w: 1920,
            h: 1080,
            primary: false,
        };
        assert_eq!(d.map(0, 0), (-1920, 10));
        assert_eq!(d.map(65535, 65535), (-1, 1089));
    }
    #[test]
    fn rejects_bad_input() {
        assert!(serde_json::from_str::<Msg>(
            r#"{"t":"key","epoch":1,"id":1,"down":true,"scan":999999}"#
        )
        .is_err());
    }
}
