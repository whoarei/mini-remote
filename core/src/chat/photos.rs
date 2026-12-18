//! Inline pictures enter the encrypted archive only after decoding. A normal file requires Save.
//! Send the UI only a bounded, re-encoded bitmap, not an untrusted file/URL.
use super::{storage, Job};
use anyhow::{ensure, Context, Result};
use base64::prelude::*;
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{Cursor, Write},
    sync::Mutex,
};

pub(super) const MAX_IMAGE: u64 = 16 * 1024 * 1024;
const BUDGET: usize = 32 * 1024 * 1024;
static DECODING: Mutex<()> = Mutex::new(());
pub(super) fn image_name(name: &str) -> bool {
    use ImageFormat::*;
    matches!(
        ImageFormat::from_path(name),
        Ok(Png | Jpeg | WebP | Gif | Bmp)
    )
}
pub(super) fn supported(name: &str, header: &[u8]) -> bool {
    use ImageFormat::*;
    let Ok(format) = image::guess_format(header) else {
        return false;
    };
    matches!(format, Png | Jpeg | WebP | Gif | Bmp)
        && ImageFormat::from_path(name).ok() == Some(format)
}

pub(crate) fn render(bytes: &[u8], bound: u32) -> Result<String> {
    // Limit peak decode memory across simultaneous LAN peers.
    let _guard = DECODING
        .lock()
        .map_err(|_| anyhow::anyhow!("image decoder unavailable"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    ensure!(w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 24_000_000);
    let img = image::DynamicImage::from_decoder(decoder)?;
    let img = if w > bound || h > bound {
        img.thumbnail(bound, bound)
    } else {
        img
    };
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img.into_rgba8()).write_to(&mut out, ImageFormat::Png)?;
    Ok(BASE64_STANDARD.encode(out.into_inner()))
}

struct Picture {
    id: String,
    name: String,
    bytes: Vec<u8>,
}
#[derive(Default)]
pub(super) struct Photos(VecDeque<Picture>);
impl Photos {
    pub(super) fn original(&self, id: &str) -> Option<&[u8]> {
        self.0
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.bytes.as_slice())
    }
    pub(super) fn finish(
        &mut self,
        id: &str,
        j: &mut Job,
        emit: &dyn Fn(serde_json::Value),
    ) -> Result<()> {
        let bytes = j.picture.take().context("not an image")?;
        ensure!(supported(&j.name, &bytes));
        let data = render(&bytes, 300)?;
        let mut total = bytes.len() + self.0.iter().map(|p| p.bytes.len()).sum::<usize>();
        while self.0.len() >= 64 || total > BUDGET {
            let old = self.0.pop_front().context("image budget")?;
            total -= old.bytes.len();
            emit(json!({"t":"expired","id":old.id}));
        }
        self.0.push_back(Picture {
            id: id.to_owned(),
            name: j.name.clone(),
            bytes,
        });
        emit(json!({"t":"done","id":id,"blob":j.blob,"picture":data}));
        Ok(())
    }
    pub(super) fn open(
        &self,
        id: &str,
        op: &str,
        request: &Value,
        emit: &dyn Fn(Value),
    ) -> Result<()> {
        let p = self
            .0
            .iter()
            .find(|p| p.id == id)
            .context("image expired")?;
        match op {
            "save_image" => {
                let mut dest = storage::Destination::new(request, &p.name)?;
                dest.file.write_all(&p.bytes)?;
                emit(storage::saved("saved", id, &dest.finish()?));
            }
            "copy_image" => emit(json!({"t":"copy_image","id":id,"data":render(&p.bytes,8192)?})),
            _ => emit(json!({"t":"preview","id":id,"data":render(&p.bytes,1280)?})),
        }
        Ok(())
    }
}
