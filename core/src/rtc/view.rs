use crate::{keyframe, Display, Msg, Quality};
use anyhow::{ensure, Result};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Layout,
    Format,
    Keyframe,
    Rendering,
    Confirming,
    Active,
    Switching,
}

/// A single-screen selection. Never retarget an event from an old surface.
#[derive(Default)]
pub struct View {
    pub epoch: u32,
    pub id: u32,
    pub quality: Quality,
    pub hevc: bool,
    pub allow_hevc: bool,
    pub options: Option<crate::VideoOptions>,
    extended: bool,
    count: usize,
    first: u32,
    phase: Phase,
}

impl View {
    pub fn layout(&mut self, list: &[Display]) -> Result<Option<Msg>> {
        ensure!(matches!(self.phase, Phase::Layout | Phase::Switching));
        ensure!(
            (1..=16).contains(&list.len())
                && list
                    .iter()
                    .enumerate()
                    .all(|(i, d)| d.id == i as u32 + 1 && d.w > 0 && d.h > 0),
            "显示器列表无效"
        );
        let ack = self
            .switching()
            .then_some(Msg::DesktopAck { epoch: self.epoch });
        self.id = list.iter().find(|d| d.primary).unwrap_or(&list[0]).id;
        self.count = list.len();
        self.phase = Phase::Format;
        Ok(ack)
    }
    pub fn request(&mut self, id: u32, quality: Quality) -> Result<Msg> {
        ensure!(
            !self.switching() && (1..=self.count).contains(&(id as usize)),
            "屏幕不可用"
        );
        self.id = id;
        self.quality = quality;
        self.phase = Phase::Format;
        Ok(Msg::View {
            id,
            quality,
            video: self.options,
        })
    }
    pub fn ready(&mut self, m: &Msg) -> Result<bool> {
        let Msg::Ready {
            epoch,
            id,
            first,
            w,
            h,
            quality,
            hevc,
            video,
        } = *m
        else {
            return Ok(false);
        };
        if self.switching() || id != self.id || id == 0 || epoch <= self.epoch {
            return Ok(false);
        }
        ensure!(
            (!hevc || self.allow_hevc)
                && self
                    .options
                    .unwrap_or_default()
                    .accepts(id, w, h, quality, video),
            "不支持的视频格式"
        );
        self.epoch = epoch;
        self.hevc = hevc;
        self.extended = w > 1920 || h > 1080 || video.is_some_and(|v| v.fps == 60);
        self.first = first;
        self.quality = quality;
        self.phase = Phase::Keyframe;
        Ok(true)
    }
    /// Revoke input immediately. Until the next Ready, no old frame or callback can authorize it.
    pub fn fallback(&mut self, epoch: u32) -> Option<Msg> {
        if self.epoch != epoch || !(self.hevc || self.extended) || self.switching() {
            return None;
        }
        if self.hevc {
            self.allow_hevc = false;
        }
        self.extended = false;
        self.hevc = false;
        self.phase = Phase::Format;
        Some(Msg::Fallback { epoch })
    }

    pub fn frame(&mut self, ts: u32, bytes: &[u8]) -> bool {
        if ts.wrapping_sub(self.first) > i32::MAX as u32 {
            return false;
        }
        match self.phase {
            Phase::Keyframe if keyframe(bytes, self.hevc) => {
                self.phase = Phase::Rendering;
                true
            }
            Phase::Rendering | Phase::Confirming | Phase::Active => true,
            _ => false,
        }
    }
    pub fn rendered(&mut self, epoch: u32) -> Option<Msg> {
        if self.epoch != epoch || self.phase != Phase::Rendering {
            return None;
        }
        self.phase = Phase::Confirming;
        Some(Msg::Ack { epoch })
    }
    pub fn select(&mut self, epoch: u32, id: u32) -> bool {
        if self.phase != Phase::Confirming || self.epoch != epoch || self.id != id {
            return false;
        }
        self.phase = Phase::Active;
        true
    }
    pub fn active(&self, epoch: u32) -> bool {
        self.phase == Phase::Active && self.epoch == epoch
    }
    pub fn switching(&self) -> bool {
        self.phase == Phase::Switching
    }
    pub fn handoff(&mut self, epoch: u32) -> Result<()> {
        ensure!(epoch > self.epoch);
        self.phase = Phase::Switching;
        self.id = 0;
        self.epoch = epoch;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn display(id: u32) -> Display {
        Display {
            id,
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
            primary: id == 2,
        }
    }
    fn setup() -> View {
        let mut view = View::default();
        view.layout(&[display(1), display(2)]).unwrap();
        assert_eq!(view.id, 2);
        view.request(2, Quality::Standard).unwrap();
        view
    }
    fn ready(epoch: u32, id: u32) -> Msg {
        Msg::Ready {
            epoch,
            id,
            first: u32::MAX - 10,
            w: 1920,
            h: 1080,
            quality: Quality::Standard,
            video: None,
            hevc: false,
        }
    }
    #[test]
    fn first_visible_keyframe_before_input() {
        let mut v = setup();
        assert!(v.ready(&ready(1, 2)).unwrap());
        assert!(!v.frame(u32::MAX - 22, &[0, 0, 1, 5]));
        assert!(!v.frame(0, &[0, 0, 1, 1]));
        assert!(v.rendered(1).is_none());
        assert!(v.frame(1, &[0, 0, 1, 5]));
        assert!(!v.select(1, 2));
        assert!(v.rendered(2).is_none());
        assert!(matches!(v.rendered(1), Some(Msg::Ack { epoch: 1 })));
        assert!(v.rendered(1).is_none());
        assert!(!v.select(1, 1));
        assert!(v.select(1, 2) && v.active(1));
        v.request(1, Quality::Smooth).unwrap();
        assert!(!v.active(1) && !v.select(1, 2));
        assert!(!v.ready(&ready(2, 2)).unwrap());
        assert!(v.ready(&ready(2, 1)).unwrap());
        assert!(!v.active(1));
    }
    #[test]
    fn hevc_is_negotiated_and_fallback_is_a_one_way_barrier() {
        let mut v = setup();
        let mut hevc = ready(1, 2);
        if let Msg::Ready { hevc: flag, .. } = &mut hevc {
            *flag = true;
        }
        assert!(v.ready(&hevc).is_err());
        v.allow_hevc = true;
        assert!(v.ready(&hevc).unwrap());
        assert!(!v.frame(5, &[0, 0, 1, 5]));
        assert!(v.frame(6, &[0, 0, 1, 38, 1]));
        assert!(v.fallback(0).is_none());
        assert!(matches!(v.fallback(1), Some(Msg::Fallback { epoch: 1 })));
        assert!(v.rendered(1).is_none());
        assert!(!v.select(1, 2));
        assert!(v.fallback(1).is_none());
        assert!(!v.frame(7, &[0, 0, 1, 5]));
        assert!(v.ready(&ready(2, 2)).unwrap());
        assert!(v.frame(8, &[0, 0, 1, 5]));
        assert!(v.rendered(2).is_some());
        assert!(v.select(2, 2));
        assert!(!v.allow_hevc);
    }

    #[test]
    fn extended_avc_failure_revokes_input_until_new_ready() {
        let mut v = setup();
        let mut m = ready(1, 2);
        if let Msg::Ready {
            w,
            h,
            quality,
            video,
            ..
        } = &mut m
        {
            *w = 3840;
            *h = 2160;
            *quality = Quality::Ultra;
            *video = Some(crate::VideoFormat { fps: 60, mbps: 60 });
        }
        assert!(v.ready(&m).is_err());
        v.options = Some(crate::VideoOptions {
            native: true,
            fps60: true,
            picture: None,
        });
        assert!(v.ready(&m).unwrap());
        assert!(v.frame(1, &[0, 0, 1, 5]));
        assert!(matches!(v.fallback(1), Some(Msg::Fallback { epoch: 1 })));
        assert!(v.rendered(1).is_none());
        assert!(v.fallback(1).is_none());
        assert!(v.ready(&ready(2, 2)).unwrap());
        assert!(v.fallback(2).is_none());
    }
    #[test]
    fn handoff_revokes_frames_and_checks_layout() {
        let mut v = setup();
        assert!(v.request(0, Quality::High).is_err());
        v.handoff(3).unwrap();
        assert!(!v.ready(&ready(4, 2)).unwrap());
        assert!(!v.frame(1, &[0, 0, 1, 5]));
        assert!(v.layout(&[display(2)]).is_err());
        assert!(matches!(
            v.layout(&[display(1)]).unwrap(),
            Some(Msg::DesktopAck { epoch: 3 })
        ));
        assert!(!v.ready(&ready(3, 1)).unwrap());
        let mut invalid = ready(4, 1);
        if let Msg::Ready { w, .. } = &mut invalid {
            *w = 4096
        }
        assert!(v.ready(&invalid).is_err());
    }
}
