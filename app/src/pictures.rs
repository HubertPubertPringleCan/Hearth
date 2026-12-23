//! Pictures that belong to looks, emojis and stickers. Each is known by the fingerprint of its
//! contents, so it's sent once, kept, and can't be swapped for something else on the way.
//! Your own are kept with the settings; other people's in the cache (cleared when unused).

use std::path::PathBuf;
use std::time::Duration;

/// Largest picture passed around.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Pictures travel in slices this big, so they never hold up voice or video.
pub const PART: usize = 48 * 1024;

pub fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn id_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether these bytes start like a picture Hearth shows.
pub fn is_picture(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG") || b.starts_with(b"GIF8") || b.starts_with(&[0xff, 0xd8, 0xff]) || (b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"))
}

pub fn content_type(b: &[u8]) -> &'static str {
    match b.first() {
        Some(0x89) => "image/png",
        Some(b'G') => "image/gif",
        Some(0xff) => "image/jpeg",
        _ => "image/webp",
    }
}

pub fn mine_dir() -> PathBuf {
    crate::settings::config_dir().join("pictures")
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("hearth").join("pictures")
}

pub fn path(id: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    [mine_dir().join(id), cache_dir().join(id)].into_iter().find(|p| p.is_file())
}

pub fn read(id: &str) -> Option<Vec<u8>> {
    std::fs::read(path(id)?).ok()
}

fn write(dir: PathBuf, id: &str, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(&dir)?;
    // Written under another name first: a half-written picture is never picked up.
    let part = dir.join(format!("{id}.{:?}.part", std::thread::current().id()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, dir.join(id))
}

/// Keep one of your own pictures. Returns its id.
pub fn keep(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_BYTES {
        return Err("That picture is too big.".into());
    }
    let id = id_of(bytes);
    write(mine_dir(), &id, bytes).map_err(|e| format!("Couldn't save the picture: {e}"))?;
    Ok(id)
}

/// Keep a picture someone else sent, if it really is the one with this id.
pub fn receive(id: &str, bytes: &[u8]) -> bool {
    is_picture(bytes) && id_of(bytes) == id && write(cache_dir(), id, bytes).is_ok()
}

/// Throw away other people's pictures that haven't been looked at in two months.
pub fn clear_old() {
    let Ok(dir) = std::fs::read_dir(cache_dir()) else { return };
    for e in dir.flatten() {
        let used = e.metadata().and_then(|m| m.accessed().or(m.modified())).ok().and_then(|t| t.elapsed().ok());
        if used.is_some_and(|a| a > Duration::from_secs(60 * 86_400)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Puts a picture back together from its slices, which must come in order.
pub struct Incoming {
    pub size: usize,
    pub data: Vec<u8>,
}

impl Incoming {
    /// Add a slice; false when it doesn't fit.
    pub fn add(&mut self, at: u32, size: u32, data: &str) -> bool {
        use base64::Engine;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { return false };
        if at == 0 {
            self.data.clear();
            self.size = size as usize;
        }
        if self.size == 0 || self.size > MAX_BYTES || self.size != size as usize || at as usize != self.data.len() || self.data.len() + bytes.len() > self.size {
            return false;
        }
        self.data.extend_from_slice(&bytes);
        true
    }

    pub fn complete(&self) -> bool {
        self.size > 0 && self.data.len() == self.size
    }
}

/// Cut a picture into slices: (at, size, base64).
pub fn parts(bytes: &[u8]) -> impl Iterator<Item = (u32, u32, String)> + '_ {
    use base64::Engine;
    let size = bytes.len() as u32;
    bytes.chunks(PART).enumerate().map(move |(i, c)| ((i * PART) as u32, size, base64::engine::general_purpose::STANDARD.encode(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_survive_being_sliced() {
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut inc = Incoming { size: 0, data: Vec::new() };
        for (at, size, d) in parts(&bytes) {
            assert!(!inc.complete());
            assert!(inc.add(at, size, &d));
        }
        assert!(inc.complete() && inc.data == bytes);
        // Out of order, or growing past what was announced: refused.
        assert!(!inc.add(5, bytes.len() as u32, "AAAA"));
        let mut huge = Incoming { size: 0, data: Vec::new() };
        assert!(!huge.add(0, u32::MAX, "AAAA"));
        assert!(!valid_id("../x") && valid_id(&id_of(b"x")));
    }
}
