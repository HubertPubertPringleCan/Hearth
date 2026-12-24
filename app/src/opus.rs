//! Voice compression with the system's Opus library, loaded at run time.
//! When it isn't installed, voice falls back to plain (uncompressed) audio.

use std::ffi::{c_int, c_void};
use std::sync::OnceLock;

pub const SAMPLE_RATE: i32 = 48_000;
/// 20 ms of mono audio at 48 kHz.
pub const FRAME_SAMPLES: usize = 960;
/// Voice bitrate in bits per second.
pub const VOICE_BITRATE: i32 = 64_000;

/// Music (mono) at this rate is hard to tell from the original.
pub const MUSIC_BITRATE: i32 = 96_000;

const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;

type EncCreate = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
type Encode = unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32;
type EncCtl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);
type DecCreate = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
type Decode = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int;

struct Lib {
    _lib: libloading::Library,
    enc_create: EncCreate,
    encode: Encode,
    enc_ctl: EncCtl,
    enc_destroy: Destroy,
    dec_create: DecCreate,
    decode: Decode,
    dec_destroy: Destroy,
}

fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let names = ["libopus.so.0", "libopus.so", "libopus.dylib", "opus.dll"];
        let l = names.iter().find_map(|n| libloading::Library::new(*n).ok())?;
        let enc_create = *l.get::<EncCreate>(b"opus_encoder_create\0").ok()?;
        let encode = *l.get::<Encode>(b"opus_encode\0").ok()?;
        let enc_ctl = *l.get::<EncCtl>(b"opus_encoder_ctl\0").ok()?;
        let enc_destroy = *l.get::<Destroy>(b"opus_encoder_destroy\0").ok()?;
        let dec_create = *l.get::<DecCreate>(b"opus_decoder_create\0").ok()?;
        let decode = *l.get::<Decode>(b"opus_decode\0").ok()?;
        let dec_destroy = *l.get::<Destroy>(b"opus_decoder_destroy\0").ok()?;
        Some(Lib { _lib: l, enc_create, encode, enc_ctl, enc_destroy, dec_create, decode, dec_destroy })
    })
    .as_ref()
}

pub fn available() -> bool {
    lib().is_some()
}

pub struct Encoder(*mut c_void);
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new() -> Option<Self> {
        Self::made_for(OPUS_APPLICATION_VOIP, VOICE_BITRATE)
    }

    pub fn music() -> Option<Self> {
        Self::made_for(OPUS_APPLICATION_AUDIO, MUSIC_BITRATE)
    }

    fn made_for(what: c_int, bitrate: i32) -> Option<Self> {
        let l = lib()?;
        let mut err = 0;
        let e = unsafe { (l.enc_create)(SAMPLE_RATE, 1, what, &mut err) };
        if e.is_null() || err != 0 {
            return None;
        }
        unsafe { (l.enc_ctl)(e, OPUS_SET_BITRATE_REQUEST, bitrate as c_int) };
        Some(Self(e))
    }

    /// Compress one 20 ms frame.
    pub fn encode(&mut self, pcm: &[i16]) -> Option<Vec<u8>> {
        let l = lib()?;
        let mut out = vec![0u8; 4000];
        let n = unsafe { (l.encode)(self.0, pcm.as_ptr(), pcm.len() as c_int, out.as_mut_ptr(), out.len() as i32) };
        if n <= 0 {
            return None;
        }
        out.truncate(n as usize);
        Some(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Some(l) = lib() {
            unsafe { (l.enc_destroy)(self.0) };
        }
    }
}

pub struct Decoder(*mut c_void);
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Option<Self> {
        let l = lib()?;
        let mut err = 0;
        let d = unsafe { (l.dec_create)(SAMPLE_RATE, 1, &mut err) };
        if d.is_null() || err != 0 {
            return None;
        }
        Some(Self(d))
    }

    pub fn decode(&mut self, data: &[u8]) -> Option<Vec<i16>> {
        let l = lib()?;
        let mut pcm = vec![0i16; 5760];
        let n = unsafe { (l.decode)(self.0, data.as_ptr(), data.len() as i32, pcm.as_mut_ptr(), pcm.len() as c_int, 0) };
        if n <= 0 {
            return None;
        }
        pcm.truncate(n as usize);
        Some(pcm)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if let Some(l) = lib() {
            unsafe { (l.dec_destroy)(self.0) };
        }
    }
}
