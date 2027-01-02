pub mod access;
pub mod audio;
pub mod chat;
#[cfg(any(windows, target_os = "linux"))]
pub use chat::desktop as files;
pub mod control;
pub mod cursor;
pub mod desktop;
pub mod device_name;
pub mod diagnostics;
pub mod host_policy;
pub mod identity;
pub mod local_edit;
pub mod network;
pub mod relay;
pub mod rtc;
pub mod signaling;
pub mod storage;
pub mod telemetry;
pub mod video;
pub mod watch;
use serde::{Deserialize, Serialize};
pub use video::{VideoFormat, VideoOptions};

pub const CONTROL: i32 = 0;
pub const POINTER: i32 = 1;
pub const VIDEO: i32 = 2;
pub const MAX_VIDEO: usize = 8 * 1024 * 1024;
pub const CURSOR_ECHO_WINDOW: std::time::Duration = std::time::Duration::from_millis(300);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Quality {
    Smooth,
    Standard,
    #[default]
    High,
    Ultra,
}
impl Quality {
    pub const ALL: [Self; 4] = [Self::Smooth, Self::Standard, Self::High, Self::Ultra];
    pub fn fps(self) -> u32 {
        if self == Self::Smooth {
            15
        } else {
            30
        }
    }
    pub fn mbps(self) -> u32 {
        match self {
            Self::Smooth => 4,
            Self::Standard => 8,
            Self::High => 16,
            Self::Ultra => 30,
        }
    }
}

/// The legacy profile always fits each monitor inside 1080p.
pub fn output_size(width: u32, height: u32, dual: bool) -> (u32, u32) {
    VideoOptions::default().size(width, height, dual)
}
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
// Leave space for JSON escaping and envelope fields in an 8 KiB control packet.
pub fn valid_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1536
        && value
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextOp {
    Input,
    Push,
    Pull,
    // Only after negotiating clipboard keys. Copy requires a fresh selection,
    // whereas Pull reads whatever is already on the clipboard.
    Copy,
    Paste,
}
impl TextOp {
    pub fn returns_text(self) -> bool {
        matches!(self, Self::Pull | Self::Copy)
    }
    pub fn shortcut(self) -> bool {
        matches!(self, Self::Copy | Self::Paste)
    }
    pub fn valid_request(self, value: &str) -> bool {
        if self.returns_text() {
            value.is_empty()
        } else {
            valid_text(value)
        }
    }
}

/// Physical pixels and scanout frequency. Independent of VideoOptions (encoding).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayMode {
    pub w: u16,
    pub h: u16,
    pub hz: u16,
}
impl DisplayMode {
    pub fn valid(self) -> bool {
        (800..=3840).contains(&self.w)
            && (600..=2160).contains(&self.h)
            && (self.w | self.h) & 1 == 0
            && matches!(self.hz, 30 | 60)
            && (self.w, self.h, self.hz) != (3840, 2160, 60)
    }
}

/// The host chooses the connector and geometry. A logical extension shares
/// the physical scanout's timing and has no independent mode to edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualKind {
    Available,
    Headless,
    Extension,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VirtualLifecycle {
    pub kind: VirtualKind,
    pub keep: bool,
    /// Stable host slot 1..=3; zero when presenting the initial Create action.
    pub slot: u8,
    pub present: u8,
    pub can_create: bool,
    /// Current desktop display number. This may change after a layout barrier.
    pub display: u8,
    /// No hardware vblank on an output-less X11 monitor.
    pub paced: bool,
}

pub const MAX_VIRTUAL: u8 = 3;
/// A network peer cannot supply a URL.
pub const VIRTUAL_DRIVER_PAGE: &str =
    "https://github.com/MolotovCherry/virtual-display-rs/releases/latest";

impl VirtualLifecycle {
    pub fn valid(self) -> bool {
        let limit = (1 << MAX_VIRTUAL) - 1;
        if self.kind == VirtualKind::Available {
            return self.present == 0 && self.slot == 0 && self.display == 0 && !self.keep;
        }
        (1..=MAX_VIRTUAL).contains(&self.slot)
            && (1..=16).contains(&self.display)
            && self.present <= limit
            && self.present & (1 << (self.slot - 1)) != 0
            && (!self.can_create || self.present != limit)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualAction {
    Create,
    Select,
    Keep,
    AutoDestroy,
    Destroy,
    DestroyAndDisconnect,
    OpenDriver,
    RecheckDriver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverResult {
    Requested,
    Unavailable,
    Missing,
    Ready,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum Msg {
    VirtualState {
        epoch: u32,
        mode: Option<DisplayMode>,
        trial: bool,
        failed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifecycle: Option<VirtualLifecycle>,
    },
    VirtualManage {
        epoch: u32,
        version: u32,
        slot: u8,
        action: VirtualAction,
    },
    // One-shot preference for the new layout, not a change of OS primary.
    VirtualFocus {
        epoch: u32,
        display: u8,
    },
    VirtualDriverResult {
        epoch: u32,
        result: DriverResult,
    },
    VirtualSet {
        epoch: u32,
        version: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<u8>,
        mode: DisplayMode,
    },
    VirtualDecide {
        epoch: u32,
        version: u32,
        keep: bool,
    },
    InputState {
        status: control::Status,
    },
    ClipboardState {
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<bool>,
    },
    #[cfg(any(windows, target_os = "linux"))]
    Files {
        packet: files::Packet,
    },
    InputRequest {
        epoch: u32,
        version: u32,
        action: control::Action,
    },
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<u32>,
        epoch: u32,
        id: u32,
        request: u64,
        op: TextOp,
        // A Copy can narrow the permission, never grant the host access.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<bool>,
        value: String,
    },
    TextResult {
        request: u64,
        status: String,
        value: String,
    },
    AudioSelect {
        mode: String,
        volume: u8,
    },
    AudioState {
        devices: Vec<audio::Device>,
        current: String,
        epoch: u32,
    },
    Displays {
        list: Vec<Display>,
        dual: bool,
    },
    // Negotiated by both peers in SDP. The barrier drops in-flight commands
    // from the previous desktop before accepting a new view selection.
    DesktopPending {
        epoch: u32,
    },
    DesktopAck {
        epoch: u32,
    },
    View {
        id: u32,
        #[serde(default)]
        quality: Quality,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<VideoOptions>,
    }, // zero is a side-by-side composite
    Capabilities {
        hevc: bool,
    },
    Feedback {
        rtt_ms: u32,
        drops: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<rtc::Network>,
    },
    // Local representation of RTCP PLI, also used on the desktop handoff pipe.
    Refresh {
        hevc: bool,
    },
    Fallback {
        epoch: u32,
    },
    Ready {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hevc: bool,
        epoch: u32,
        id: u32,
        first: u32,
        w: u32,
        h: u32,
        quality: Quality,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<VideoFormat>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<u32>,
        epoch: u32,
        id: u32,
        x: u16,
        y: u16,
        seq: u64,
        button: u8,
        down: bool,
    },
    Key {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<u32>,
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
    Restarting,
    Stop,
    CursorPixels {
        epoch: u32,
        offset: u32,
        data: String,
    },
    CursorShape {
        epoch: u32,
        id: u32,
        shape: cursor::Shape,
        slot: Option<u8>,
    },
    Cursor {
        epoch: u32,
        id: u32,
        x: u16,
        y: u16,
    },
}
/// Annex B random-access pictures. Neither parameter sets nor P slices can restart decoding.
pub fn keyframe(bytes: &[u8], hevc: bool) -> bool {
    bytes.windows(4).any(|b| {
        b[..3] == [0, 0, 1]
            && if hevc {
                matches!((b[3] >> 1) & 63, 16..=21)
            } else {
                b[3] & 31 == 5
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn virtual_display_requests_are_bounded_and_never_carry_driver_parameters() {
        for (w, h, hz, valid) in [
            (800, 600, 30, true),
            (3840, 2160, 30, true),
            (2560, 1440, 60, true),
            (3840, 2160, 60, false),
            (1921, 1080, 60, false),
            (1280, 721, 60, false),
            (798, 600, 60, false),
            (800, 598, 60, false),
            (3842, 2160, 30, false),
            (3840, 2162, 30, false),
            (1280, 720, 120, false),
        ] {
            let mode = DisplayMode { w, h, hz };
            assert_eq!(mode.valid(), valid);
        }
        assert!(!watch::allowed(&Msg::VirtualSet {
            epoch: 2,
            version: 3,
            slot: None,
            mode: DisplayMode {
                w: 1280,
                h: 720,
                hz: 60
            }
        }));
        assert!(!watch::allowed(&Msg::VirtualDecide {
            epoch: 2,
            version: 3,
            keep: true
        }));
        let mut manage = serde_json::json!({
            "t": "virtual_manage", "version": 3, "epoch": 2, "slot": 1, "action": "destroy_and_disconnect"
        });
        let msg = serde_json::from_value::<Msg>(manage.clone()).unwrap();
        assert!(!watch::allowed(&msg));
        assert_eq!(serde_json::to_value(msg).unwrap(), manage);
        manage["connector"] = "HDMI-1".into();
        assert!(serde_json::from_value::<Msg>(manage).is_err());
        let mut open = serde_json::json!({"t":"virtual_manage","epoch":2,"version":3,"slot":0,"action":"open_driver"});
        assert!(!watch::allowed(
            &serde_json::from_value(open.clone()).unwrap()
        ));
        open["url"] = "https://example.com/".into();
        assert!(serde_json::from_value::<Msg>(open).is_err());
        assert_eq!(
            VIRTUAL_DRIVER_PAGE,
            "https://github.com/MolotovCherry/virtual-display-rs/releases/latest"
        );
        let legacy = serde_json::json!({
            "t":"virtual_state","epoch":2,"mode":null,"trial":false,"failed":false
        });
        let state = serde_json::from_value::<Msg>(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(state).unwrap(), legacy);
        let mut request = serde_json::json!({
            "t": "virtual_set", "version": 3, "epoch": 2,
            "mode": { "w": 1920, "h": 1080, "hz": 60 }
        });
        assert!(matches!(serde_json::from_value::<Msg>(request.clone()),
            Ok(Msg::VirtualSet { epoch: 2, version: 3, slot: None, mode }) if mode.valid()));
        request["mode"]["dot_clock"] = 123.into();
        assert!(serde_json::from_value::<Msg>(request).is_err());
        assert!(
            serde_json::from_str::<Msg>(r#"{"t":"virtual_decide","epoch":2,"keep":true}"#).is_err()
        );
    }

    #[test]
    fn virtual_inventory_has_three_distinct_management_slots() {
        let status = VirtualLifecycle {
            kind: VirtualKind::Extension,
            keep: true,
            slot: 3,
            present: 5,
            display: 4,
            can_create: true,
            paced: true,
        };
        assert!(status.valid());
        for slot in [0, 2, 4, 255] {
            assert!(!VirtualLifecycle { slot, ..status }.valid());
        }
        for present in [0, 7, 8, 255] {
            assert!(!VirtualLifecycle { present, ..status }.valid());
        }
        assert!(VirtualLifecycle {
            present: 7,
            can_create: false,
            ..status
        }
        .valid());
        assert!(!watch::allowed(&Msg::VirtualManage {
            epoch: 1,
            version: 2,
            slot: 3,
            action: VirtualAction::Select
        }));
    }

    #[test]
    fn bounded_text_fits_the_existing_control_channel() {
        assert!(valid_text("汉字 🌍\ntext"));
        assert!(!valid_text("a\0b"));
        assert!(!valid_text(&"汉".repeat(513)));
        let value = "\\".repeat(1536);
        assert!(valid_text(&value));
        let bytes = serde_json::to_vec(&Msg::Text {
            lease: Some(u32::MAX),
            epoch: u32::MAX,
            id: 16,
            request: u64::MAX,
            op: TextOp::Input,
            files: None,
            value,
        })
        .unwrap();
        assert!(bytes.len() < 8192);
        assert!(serde_json::from_slice::<Msg>(&bytes).is_ok());
    }
    #[test]
    fn random_access_is_codec_specific() {
        assert!(keyframe(&[0, 0, 0, 1, 0x65], false));
        assert!(!keyframe(&[0, 0, 1, 0x41], false));
        assert!(keyframe(&[0, 0, 1, 0x26, 1], true));
        assert!(!keyframe(&[0, 0, 1, 0x40, 1], true));
    }
    #[test]
    fn preserves_both_desktops_and_never_upscales() {
        assert_eq!(output_size(1920, 1080, true), (3840, 1080));
        assert_eq!(output_size(1920, 1080, false), (1920, 1080));
        assert_eq!(output_size(1280, 720, true), (2560, 720));
        assert_eq!(output_size(3840, 2160, false), (1920, 1080));
        assert_eq!(output_size(1080, 1920, false), (606, 1080));
    }
    #[test]
    fn only_negotiates_known_profiles() {
        assert_eq!(Quality::default(), Quality::High);
        assert_eq!(
            Quality::ALL.map(|q| (q.fps(), q.mbps())),
            [(15, 4), (30, 8), (30, 16), (30, 30)]
        );
        assert!(serde_json::from_str::<Msg>(r#"{"t":"view","id":1,"quality":"unknown"}"#).is_err());
        for quality in Quality::ALL {
            let request = serde_json::to_vec(&Msg::View {
                id: 0,
                quality,
                video: None,
            })
            .unwrap();
            assert!(
                matches!(serde_json::from_slice::<Msg>(&request),Ok(Msg::View{id:0,quality:q,video:None}) if q==quality)
            );
        }
    }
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
