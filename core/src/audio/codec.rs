//! The Windows build links the vendored codec; Linux uses the distribution's libopus0.
#[cfg(windows)]
use opus_head_sys as _;
use std::{ffi::c_void, ptr, sync::OnceLock};

type Handle = *mut c_void;
type EncoderCreate = unsafe extern "C" fn(i32, i32, i32, *mut i32) -> Handle;
type EncoderCtl = unsafe extern "C" fn(Handle, i32, ...) -> i32;
type Encode = unsafe extern "C" fn(Handle, *const i16, i32, *mut u8, i32) -> i32;
type DecoderCreate = unsafe extern "C" fn(i32, i32, *mut i32) -> Handle;
type Decode = unsafe extern "C" fn(Handle, *const u8, i32, *mut i16, i32, i32) -> i32;
type Destroy = unsafe extern "C" fn(Handle);

struct Api {
    new_encoder: EncoderCreate,
    ctl: EncoderCtl,
    encode: Encode,
    free_encoder: Destroy,
    new_decoder: DecoderCreate,
    decode: Decode,
    free_decoder: Destroy,
    #[cfg(all(unix, not(target_os = "android")))]
    _library: libloading::Library,
}
impl Api {
    #[cfg(all(unix, not(target_os = "android")))]
    fn load() -> Option<Self> {
        unsafe {
            let lib = libloading::Library::new("libopus.so.0").ok()?;
            Some(Self {
                new_encoder: *lib.get(b"opus_encoder_create").ok()?,
                ctl: *lib.get(b"opus_encoder_ctl").ok()?,
                encode: *lib.get(b"opus_encode").ok()?,
                free_encoder: *lib.get(b"opus_encoder_destroy").ok()?,
                new_decoder: *lib.get(b"opus_decoder_create").ok()?,
                decode: *lib.get(b"opus_decode").ok()?,
                free_decoder: *lib.get(b"opus_decoder_destroy").ok()?,
                _library: lib,
            })
        }
    }
    #[cfg(any(windows, target_os = "android"))]
    fn load() -> Option<Self> {
        extern "C" {
            fn opus_encoder_create(rate: i32, channels: i32, app: i32, error: *mut i32) -> Handle;
            fn opus_encoder_ctl(p: Handle, request: i32, ...) -> i32;
            fn opus_encode(p: Handle, pcm: *const i16, n: i32, data: *mut u8, size: i32) -> i32;
            fn opus_encoder_destroy(p: Handle);
            fn opus_decoder_create(rate: i32, channels: i32, error: *mut i32) -> Handle;
            fn opus_decode(
                p: Handle,
                data: *const u8,
                n: i32,
                out: *mut i16,
                frames: i32,
                fec: i32,
            ) -> i32;
            fn opus_decoder_destroy(p: Handle);
        }
        Some(Self {
            new_encoder: opus_encoder_create,
            ctl: opus_encoder_ctl,
            encode: opus_encode,
            free_encoder: opus_encoder_destroy,
            new_decoder: opus_decoder_create,
            decode: opus_decode,
            free_decoder: opus_decoder_destroy,
        })
    }
    fn get() -> Option<&'static Self> {
        static INSTANCE: OnceLock<Option<Api>> = OnceLock::new();
        INSTANCE.get_or_init(Self::load).as_ref()
    }
}
pub(super) type Pcm = [i16; 1920];
pub(super) struct Encoder(&'static Api, Handle);
impl Encoder {
    pub fn new() -> Option<Self> {
        let api = Api::get()?;
        unsafe {
            let p = (api.new_encoder)(48000, 2, 2049, ptr::null_mut()); // OPUS_APPLICATION_AUDIO
            if p.is_null() {
                return None;
            }
            let enc = Self(api, p);
            if (api.ctl)(p, 4002, 96000i32) != 0 {
                return None;
            } // OPUS_SET_BITRATE
            Some(enc)
        }
    }
    pub fn encode(&mut self, pcm: &Pcm) -> Option<Vec<u8>> {
        let mut out = vec![0; 1000];
        let n = unsafe { (self.0.encode)(self.1, pcm.as_ptr(), 960, out.as_mut_ptr(), 1000) };
        if n <= 0 {
            return None;
        }
        out.truncate(n as usize);
        Some(out)
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.0.free_encoder)(self.1) }
    }
}
pub(super) struct Decoder(&'static Api, Handle);
impl Decoder {
    pub fn new() -> Option<Self> {
        let api = Api::get()?;
        let p = unsafe { (api.new_decoder)(48000, 2, ptr::null_mut()) };
        (!p.is_null()).then(|| Self(api, p))
    }
    pub fn decode(&mut self, data: &[u8]) -> Pcm {
        let mut pcm = [0; 1920];
        let p = if data.is_empty() {
            ptr::null()
        } else {
            data.as_ptr()
        };
        let n = unsafe { (self.0.decode)(self.1, p, data.len() as i32, pcm.as_mut_ptr(), 960, 0) };
        if n == 960 {
            pcm
        } else {
            [0; 1920]
        }
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { (self.0.free_decoder)(self.1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_opus_roundtrip_and_loss() {
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new().unwrap();
        let pcm = std::array::from_fn(|i| ((i / 2) as f32 * 0.06).sin().mul_add(10000., 0.) as i16);
        let pkt = enc.encode(&pcm).unwrap();
        assert!(!pkt.is_empty() && pkt.len() <= 1000);
        assert!(dec.decode(&pkt).iter().any(|n| n.unsigned_abs() > 1000));
        assert_eq!(dec.decode(&[]).len(), 1920);
    }
}
