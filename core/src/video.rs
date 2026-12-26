//! Optional video preferences. A peer may request presets, never raw encoder parameters.
use crate::Quality;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoOptions {
    pub native: bool,
    pub fps60: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoFormat {
    /// Negotiated ceiling. Congestion control can run below this without a format change.
    pub fps: u32,
    pub mbps: u32,
}

impl VideoOptions {
    pub fn size(self, width: u32, height: u32, dual: bool) -> (u32, u32) {
        let (x, y) = if self.native && !dual {
            (3840., 2160.)
        } else {
            (1920., 1080.)
        };
        let scale = (x / width as f64).min(y / height as f64).min(1.0);
        let w = (width as f64 * scale) as u32 & !1;
        (
            if dual { 2 * w } else { w },
            (height as f64 * scale) as u32 & !1,
        )
    }

    pub fn fps(self, quality: Quality) -> u32 {
        if self.fps60 && quality != Quality::Smooth {
            60
        } else {
            quality.fps()
        }
    }

    pub fn accepts(
        self,
        id: u32,
        w: u32,
        h: u32,
        quality: Quality,
        video: Option<VideoFormat>,
    ) -> bool {
        let single = id != 0;
        let native = single && self.native && video.is_some();
        let width = if native || !single { 3840 } else { 1920 };
        let height = if native { 2160 } else { 1080 };
        (2..=width).contains(&w)
            && (2..=height).contains(&h)
            && (w | h) & 1 == 0
            && video.is_none_or(|v| {
                (v.fps == quality.fps()
                    || (v.fps == 60 && single && self.fps60 && quality != Quality::Smooth))
                    && v.mbps == quality.target_mbps(w, h)
            })
    }
}

impl Quality {
    pub fn target_mbps(self, width: u32, height: u32) -> u32 {
        if self == Self::Ultra && (width, height) == (3840, 2160) {
            60
        } else {
            self.mbps()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Msg;

    #[test]
    fn native_and_fast_are_independent_and_dual_stays_bounded() {
        let both = VideoOptions {
            native: true,
            fps60: true,
        };
        assert_eq!(both.size(3840, 2160, false), (3840, 2160));
        assert_eq!(both.size(2560, 1600, false), (2560, 1600));
        assert_eq!(both.size(7680, 4320, false), (3840, 2160));
        assert_eq!(both.size(3840, 2160, true), (3840, 1080));
        assert_eq!(both.size(1365, 767, false), (1364, 766));
        assert_eq!(both.fps(Quality::Smooth), 15);
        assert_eq!(both.fps(Quality::Standard), 60);
        let fast = VideoOptions {
            native: false,
            ..both
        };
        assert_eq!(fast.size(3840, 2160, false), (1920, 1080));
        for fps in [30, 60] {
            let f = Some(VideoFormat { fps, mbps: 60 });
            assert!(both.accepts(1, 3840, 2160, Quality::Ultra, f));
            assert!(!fast.accepts(1, 3840, 2160, Quality::Ultra, f));
            assert!(!both.accepts(0, 3840, 2160, Quality::Ultra, f));
        }
        assert_eq!(Quality::High.target_mbps(3840, 2160), 16);
        assert_eq!(Quality::Ultra.target_mbps(3840, 1080), 30);
        assert!(!both.accepts(1, 3840, 2160, Quality::Ultra, None));
        assert!(!both.accepts(
            1,
            3840,
            2176,
            Quality::Ultra,
            Some(VideoFormat { fps: 60, mbps: 60 })
        ));
        assert!(!VideoOptions::default().accepts(
            1,
            1920,
            1080,
            Quality::High,
            Some(VideoFormat { fps: 60, mbps: 16 })
        ));
        assert!(!both.accepts(
            1,
            1920,
            1080,
            Quality::High,
            Some(VideoFormat { fps: 60, mbps: 60 })
        ));
    }

    #[test]
    fn legacy_wire_shape_and_bounded_extension() {
        let m = Msg::View {
            id: 1,
            quality: Quality::High,
            video: None,
        };
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"t":"view","id":1,"quality":"high"}"#
        );
        let ok = r#"{"t":"view","id":1,"quality":"high","video":{"fps60":true}}"#;
        assert!(matches!(
            serde_json::from_str::<Msg>(ok),
            Ok(Msg::View {
                video: Some(VideoOptions {
                    fps60: true,
                    native: false
                }),
                ..
            })
        ));
        assert!(
            serde_json::from_str::<Msg>(&ok.replace(r#""fps60":true"#, r#""fps":240"#)).is_err()
        );
    }
}
