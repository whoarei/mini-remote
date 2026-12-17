//! Explorer resolves a grouped taskbar button from an icon file. Keep the
//! resource path stable for a color and distinct across colors (Shell cache).
use anyhow::{ensure, Context, Result};
use std::{
    io::{Cursor, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const ICON: &[u8] = include_bytes!("../icons/icon.ico");

pub fn theme(rgb: [u8; 3], viewer: [u8; 3]) -> u64 {
    let pack = |[r, g, b]: [u8; 3]| u32::from_be_bytes([0, r, g, b]) as u64;
    (pack(rgb) << 24) | pack(viewer)
}

fn tint(rgb: [u8; 3]) -> Result<Vec<u8>> {
    // Preserve the hand-sized alpha masks and the entire multi-DPI directory.
    let count = u16::from_le_bytes(ICON[4..6].try_into()?) as usize;
    let mut ico = ICON[..6 + count * 16].to_vec();
    for i in 0..count {
        let pos = 6 + i * 16 + 8;
        let read = |n: usize| u32::from_le_bytes(ICON[n..n + 4].try_into().unwrap()) as usize;
        let offset = read(pos + 4);
        let mut reader =
            png::Decoder::new(Cursor::new(&ICON[offset..offset + read(pos)])).read_info()?;
        let mut pixels = vec![
            0;
            reader
                .output_buffer_size()
                .context("invalid icon dimensions")?
        ];
        let frame = reader.next_frame(&mut pixels)?;
        ensure!(
            frame.color_type == png::ColorType::Rgba && frame.bit_depth == png::BitDepth::Eight
        );
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[..3].copy_from_slice(&rgb);
        }
        let start = ico.len();
        let mut encoder = png::Encoder::new(&mut ico, frame.width, frame.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header()?.write_image_data(&pixels)?;
        let len = (ico.len() - start) as u32;
        ico[pos..pos + 4].copy_from_slice(&len.to_le_bytes());
        ico[pos + 4..pos + 8].copy_from_slice(&(start as u32).to_le_bytes());
    }
    Ok(ico)
}

fn prepare(dir: &Path, color: u32) -> Result<PathBuf> {
    let path = dir.join(format!("mini-remote-{color:06x}.ico"));
    if !path.is_file() {
        let [_, r, g, b] = color.to_be_bytes();
        let bytes = tint([r, g, b])?;
        std::fs::create_dir_all(dir)?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        staged.write_all(&bytes)?;
        // The viewer and main window can race to cache the same resource.
        if let Err(e) = staged.persist_noclobber(&path) {
            if !path.is_file() {
                return Err(e.into());
            }
        }
    }
    Ok(path)
}

pub fn resource(theme: u64) -> Vec<u16> {
    let file = std::env::var_os("LOCALAPPDATA")
        .map(|root| PathBuf::from(root).join("mini-remote").join("taskbar-v1"))
        .and_then(|dir| prepare(&dir, ((theme >> 24) & 0xFFFFFF) as u32).ok());
    file.unwrap_or_default()
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect()
}

extern "C" {
    fn viewer_theme(rgb: u32, icon: *const u16);
}

pub fn viewer(theme: u64) {
    let icon = resource(theme);
    // The native side copies the path before returning.
    unsafe { viewer_theme(theme as u32 & 0xffffff, icon.as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_icon_size_tracks_main_color_independently_of_viewer_toolbar() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut last = None;
        for rgb in [[0, 115, 87], [184, 57, 31], [74, 205, 185]] {
            let value = theme(rgb, [74, 205, 185]);
            let path = prepare(dir.path(), (value >> 24) as u32)?;
            assert_ne!(last.as_ref(), Some(&path));
            let ico = std::fs::read(&path)?;
            last = Some(path);
            assert_eq!(&ico[..6], &ICON[..6]);
            for i in 0..u16::from_le_bytes(ico[4..6].try_into()?) as usize {
                let p = 6 + 16 * i;
                let decode = |data: &[u8]| -> Result<Vec<u8>> {
                    let at = u32::from_le_bytes(data[p + 12..p + 16].try_into()?) as usize;
                    let len = u32::from_le_bytes(data[p + 8..p + 12].try_into()?) as usize;
                    let mut r = png::Decoder::new(Cursor::new(&data[at..at + len])).read_info()?;
                    let mut buf = vec![0; r.output_buffer_size().unwrap()];
                    let meta = r.next_frame(&mut buf)?;
                    assert_eq!(meta.width as u8, data[p]);
                    Ok(buf)
                };
                let original = decode(ICON)?;
                let tinted = decode(&ico)?;
                assert_eq!(original.len(), tinted.len());
                for (a, b) in original.chunks_exact(4).zip(tinted.chunks_exact(4)) {
                    assert_eq!(a[3], b[3]);
                    assert_eq!(b[..3], rgb);
                }
            }
        }
        Ok(())
    }
}
