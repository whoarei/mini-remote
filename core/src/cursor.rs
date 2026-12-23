//! Ordered control messages, scoped to one view. A shape commits the preceding
//! compressed pixels, or references an existing slot when there are no pixels.
use crate::Msg;
use base64::prelude::*;
use miniz_oxide::{deflate::compress_to_vec_zlib, inflate::decompress_to_vec_zlib_with_limit};
use serde::{Deserialize, Serialize};

pub const SIDE: usize = 128;
const RAW: usize = SIDE * SIDE * 4 + 4;
const CHUNK: usize = 5400; // 7200 base64 characters plus JSON in an 8 KiB packet.
const SLOTS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum Shape {
    Hidden = 0,
    Arrow = 32512,
    Text = 32513,
    Wait = 32514,
    Cross = 32515,
    Up = 32516,
    Nwse = 32642,
    Nesw = 32643,
    Horizontal = 32644,
    Vertical = 32645,
    Move = 32646,
    Forbidden = 32648,
    Hand = 32649,
    Busy = 32650,
    Help = 32651,
}

impl Shape {
    pub fn from_windows(id: i32) -> Self {
        use Shape::*;
        [
            Hidden, Arrow, Text, Wait, Cross, Up, Nwse, Nesw, Horizontal, Vertical, Move,
            Forbidden, Hand, Busy, Help,
        ]
        .into_iter()
        .find(|s| *s as i32 == id)
        .unwrap_or(Arrow)
    }
}

/// Straight-alpha RGBA, top row first. Hotspot is in source pixels.
#[derive(Debug, PartialEq, Eq)]
pub struct Bitmap {
    pub w: u8,
    pub h: u8,
    pub x: u8,
    pub y: u8,
    pub rgba: Vec<u8>,
}
impl Bitmap {
    pub fn new(w: u16, h: u16, x: u16, y: u16, rgba: Vec<u8>) -> Option<Self> {
        if w as usize > SIDE
            || h as usize > SIDE
            || x >= w
            || y >= h
            || rgba.len() != w as usize * h as usize * 4
        {
            return None;
        }
        Some(Self {
            w: w as u8,
            h: h as u8,
            x: x as u8,
            y: y as u8,
            rgba,
        })
    }
    fn encode(&self) -> Vec<u8> {
        let mut raw = vec![self.w, self.h, self.x, self.y];
        raw.extend_from_slice(&self.rgba);
        compress_to_vec_zlib(&raw, 2)
    }
    fn decode(bytes: &[u8]) -> Option<Self> {
        let raw = decompress_to_vec_zlib_with_limit(bytes, RAW).ok()?;
        let &[w, h, x, y, ref rgba @ ..] = raw.as_slice() else {
            return None;
        };
        Self::new(w.into(), h.into(), x.into(), y.into(), rgba.to_vec())
    }
    pub fn base64(&self) -> String {
        BASE64_STANDARD.encode(&self.rgba)
    }
}

#[derive(Default)]
pub struct Sender {
    cache: Vec<Bitmap>,
    next: usize,
    current: Option<(Shape, Option<u8>)>,
    sent: Option<(u32, Shape, Option<u8>)>,
}
impl Sender {
    // Call even when only the monitor changed. None means the native cursor
    // is unchanged, not that it was hidden.
    pub fn update(
        &mut self,
        epoch: u32,
        id: u32,
        change: Option<(Shape, Option<Bitmap>)>,
    ) -> Vec<Msg> {
        let mut messages = Vec::new();
        if let Some((shape, bitmap)) = change {
            let slot = bitmap.map(|bitmap| {
                if let Some(i) = self.cache.iter().position(|b| *b == bitmap) {
                    return i as u8;
                }
                for (i, data) in bitmap.encode().chunks(CHUNK).enumerate() {
                    messages.push(Msg::CursorPixels {
                        epoch,
                        offset: (i * CHUNK) as u32,
                        data: BASE64_STANDARD.encode(data),
                    });
                }
                let slot = self.next;
                self.next = (slot + 1) % SLOTS;
                if slot == self.cache.len() {
                    self.cache.push(bitmap);
                } else {
                    self.cache[slot] = bitmap;
                }
                slot as u8
            });
            self.current = Some((shape, slot));
        }
        if let Some((shape, slot)) = self.current {
            let state = (id, shape, slot);
            if !messages.is_empty() || self.sent != Some(state) {
                messages.push(Msg::CursorShape {
                    epoch,
                    id,
                    shape,
                    slot,
                });
                self.sent = Some(state);
            }
        }
        messages
    }
}

#[derive(Default)]
pub struct Receiver {
    cache: [Option<Bitmap>; SLOTS],
    pending: Vec<u8>,
    invalid: bool,
}
impl Receiver {
    pub fn receive(&mut self, msg: &Msg, view: u32) -> Option<(u32, Shape, Option<&Bitmap>)> {
        match *msg {
            Msg::CursorPixels {
                epoch,
                offset,
                ref data,
            } if epoch == view => {
                if offset == 0 {
                    self.pending.clear();
                    self.invalid = false;
                }
                let part = BASE64_STANDARD
                    .decode(data)
                    .ok()
                    .filter(|v| !v.is_empty() && v.len() <= CHUNK);
                if let Some(part) = part.filter(|v| {
                    offset as usize == self.pending.len()
                        && self.pending.len() + v.len() <= RAW + 1024
                }) {
                    self.pending.extend_from_slice(&part);
                } else {
                    self.pending.clear();
                    self.invalid = true;
                }
                None
            }
            Msg::CursorShape {
                epoch,
                id,
                shape,
                slot,
            } if epoch == view => {
                let bytes = std::mem::take(&mut self.pending);
                let invalid = std::mem::take(&mut self.invalid);
                let image = slot
                    .and_then(|i| self.cache.get_mut(i as usize))
                    .and_then(|entry| {
                        if invalid {
                            *entry = None;
                        } else if !bytes.is_empty() {
                            *entry = Bitmap::decode(&bytes);
                        }
                        entry.as_ref()
                    });
                Some((id, shape, image))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(seed: u8) -> Bitmap {
        Bitmap::new(2, 1, 1, 0, vec![seed, 23, 33, 128, 0, 0, 0, 0]).unwrap()
    }

    #[test]
    fn cache_tracks_content_hotspots_and_monitor_changes() {
        let mut tx = Sender::default();
        let mut rx = Receiver::default();
        for i in 0..40 {
            let messages = tx.update(4, 1, Some((Shape::Arrow, Some(bitmap(i)))));
            assert_eq!(messages.len(), 2);
            assert!(rx.receive(&messages[0], 4).is_none());
            assert_eq!(
                rx.receive(&messages[1], 4),
                Some((1, Shape::Arrow, Some(&bitmap(i))))
            );
            assert!(tx
                .update(4, 1, Some((Shape::Arrow, Some(bitmap(i)))))
                .is_empty());
        }
        assert_eq!(tx.cache.len(), SLOTS);
        let messages = tx.update(4, 2, None);
        assert_eq!(messages.len(), 1);
        assert_eq!(
            rx.receive(&messages[0], 4),
            Some((2, Shape::Arrow, Some(&bitmap(39))))
        );
        let hidden = tx.update(4, 2, Some((Shape::Hidden, None)));
        assert_eq!(rx.receive(&hidden[0], 4), Some((2, Shape::Hidden, None)));
        let cached = tx.update(4, 2, Some((Shape::Arrow, Some(bitmap(35)))));
        assert_eq!(cached.len(), 1);
        assert_eq!(
            rx.receive(&cached[0], 4),
            Some((2, Shape::Arrow, Some(&bitmap(35))))
        );
        let mut different = bitmap(35);
        different.x = 0;
        assert_eq!(
            tx.update(4, 2, Some((Shape::Arrow, Some(different)))).len(),
            2
        );
    }

    #[test]
    fn largest_image_fits_control_packets_and_old_epochs_are_ignored() {
        let mut pixels = vec![0; SIDE * SIDE * 4];
        rand::fill(&mut pixels[..]);
        let make = || Bitmap::new(128, 128, 127, 9, pixels.clone()).unwrap();
        let mut rx = Receiver::default();
        let messages = Sender::default().update(u32::MAX, 16, Some((Shape::Arrow, Some(make()))));
        assert!(messages.len() > 10);
        for (i, m) in messages.iter().enumerate() {
            let wire = serde_json::to_vec(m).unwrap();
            assert!(wire.len() <= 8192);
            let msg = serde_json::from_slice(&wire).unwrap();
            assert!(rx.receive(&msg, 6).is_none());
            let result = rx.receive(&msg, u32::MAX);
            if i + 1 == messages.len() {
                assert_eq!(result, Some((16, Shape::Arrow, Some(&make()))));
            } else {
                assert!(result.is_none());
            }
        }
    }

    #[test]
    fn invalid_images_and_incomplete_transfers_fall_back() {
        assert!(Bitmap::new(2, 1, 2, 0, vec![0; 8]).is_none());
        assert!(Bitmap::new(129, 1, 0, 0, vec![0; 516]).is_none());
        assert!(Bitmap::new(2, 1, 0, 0, vec![0; 4]).is_none());
        assert!(Bitmap::decode(&compress_to_vec_zlib(&vec![0; RAW + 1], 1)).is_none());
        let mut rx = Receiver::default();
        let msgs = Sender::default().update(1, 1, Some((Shape::Arrow, Some(bitmap(1)))));
        for m in &msgs {
            rx.receive(m, 1);
        }
        rx.receive(
            &Msg::CursorPixels {
                epoch: 1,
                offset: 5,
                data: "AAAA".into(),
            },
            1,
        );
        assert_eq!(rx.receive(&msgs[1], 1), Some((1, Shape::Arrow, None)));
    }
}
