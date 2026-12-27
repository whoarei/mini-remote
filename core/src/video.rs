//! Optional video preferences. A peer may request presets, never raw encoder parameters.
use crate::Quality;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoOptions {
    pub native: bool,
    pub fps60: bool,
    // Omitted for 0.33 peers, whose strict parser only knows native/fps60.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    #[serde(deserialize_with = "read_fps")]
    pub fps: u32,
    pub auto: bool,
}

fn read_fps<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let fps = u32::deserialize(d)?;
    match fps {
        15 | 30 | 60 => Ok(fps),
        _ => Err(serde::de::Error::custom("unsupported frame rate")),
    }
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

    pub fn picture(native: bool, fps: u32, auto: bool) -> Self {
        debug_assert!(matches!(fps, 15 | 30 | 60));
        Self {
            native,
            fps60: fps == 60,
            picture: Some(Picture { fps, auto }),
        }
    }

    /// Also select an ordinary profile for a peer without automatic selection.
    /// A new host will refine this from its actual (possibly shared) dimensions.
    pub fn selected(
        self,
        manual: Quality,
        list: &[crate::Display],
        id: u32,
        modes: bool,
    ) -> Quality {
        if !self.automatic() {
            return manual;
        }
        let Some(d) = list.get(id.saturating_sub(1) as usize) else {
            return Quality::High;
        };
        let (w, h) = Self {
            native: modes && self.native,
            ..self
        }
        .size(d.w, d.h, id == 0);
        Quality::recommended(w, h)
    }

    pub fn automatic(self) -> bool {
        self.picture.is_some_and(|p| p.auto)
    }

    /// Project local preferences onto the negotiated protocol without changing stored choices.
    pub fn for_peer(mut self, modes: bool, picture: bool) -> Option<Self> {
        if !picture {
            self.picture = None;
        }
        modes.then_some(self)
    }

    pub fn fps(self, quality: Quality) -> u32 {
        if let Some(p) = self.picture {
            p.fps
        } else if self.fps60 && quality != Quality::Smooth {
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
                let fps_ok = if let Some(p) = self.picture {
                    matches!(v.fps, 15 | 30 | 60) && v.fps <= p.fps && (single || v.fps <= 30)
                } else {
                    v.fps == quality.fps()
                        || (v.fps == 60 && single && self.fps60 && quality != Quality::Smooth)
                };
                fps_ok && v.mbps == quality.target_mbps(w, h)
            })
    }
}

impl Quality {
    /// Choose the profile from encoded pixels, independent of window zoom or monitor DPI.
    pub fn recommended(width: u32, height: u32) -> Self {
        if u64::from(width) * u64::from(height) > 1920 * 1080 {
            Self::Ultra
        } else {
            Self::High
        }
    }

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
            picture: None,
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
    fn automatic_is_based_on_output_and_fps_is_independent() {
        for (w, h, mbps) in [
            (1280, 720, 16),
            (1728, 1080, 16),
            (1920, 1080, 16),
            (2560, 1440, 30),
            (2880, 1800, 30),
            (3840, 1080, 30),
            (3840, 2160, 60),
        ] {
            assert_eq!(Quality::recommended(w, h).target_mbps(w, h), mbps);
        }
        for q in Quality::ALL {
            for fps in [15, 30, 60] {
                let o = VideoOptions::picture(true, fps, false);
                assert_eq!(o.fps(q), fps);
                for actual in [0, 15, 20, 30, 60, 120] {
                    let f = Some(VideoFormat {
                        fps: actual,
                        mbps: q.target_mbps(3840, 2160),
                    });
                    assert_eq!(
                        o.accepts(1, 3840, 2160, q, f),
                        matches!(actual, 15 | 30 | 60) && actual <= fps
                    );
                }
            }
        }
        let o = VideoOptions::picture(true, 60, true);
        assert!(o.for_peer(false, false).is_none());
        let legacy = o.for_peer(true, false).unwrap();
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            r#"{"native":true,"fps60":true}"#
        );
        assert_eq!(legacy.fps(Quality::Smooth), 15);
        assert_eq!(o.for_peer(true, true), Some(o));
        let json = serde_json::to_string(&o).unwrap();
        assert_eq!(serde_json::from_str::<VideoOptions>(&json).unwrap(), o);
        assert!(serde_json::from_str::<VideoOptions>(&json.replace("60,", "25,")).is_err());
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
                    native: false,
                    picture: None
                }),
                ..
            })
        ));
        assert!(
            serde_json::from_str::<Msg>(&ok.replace(r#""fps60":true"#, r#""fps":240"#)).is_err()
        );
    }
}
