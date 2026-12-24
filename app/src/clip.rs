//! The gameplay clip the test person streams: one minute of an online video, fetched only when
//! asked for and kept on this computer (Hearth itself doesn't contain it). It's stored the way
//! video sites send it, in small pieces (fragmented MP4), and played round and round without a
//! gap by handing the pieces to the decoder again with later times.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Need for Speed: Carbon with the Redux mod, in 4K at 60 pictures a second.
const LINK: &str = "https://www.youtube.com/watch?v=SlEW03VI1VA";
/// The part taken: racing from start to end. Seconds.
const START: f64 = 460.0;
pub const SECONDS: f64 = 60.0;
/// The clip's own size and rate.
pub const HEIGHT: u32 = 2160;
pub const FPS: u32 = 60;

/// Where the clip comes from (automated checks use another video: HEARTH_TEST_CLIP="LINK SECOND").
pub fn source() -> (String, f64) {
    let own = std::env::var("HEARTH_TEST_CLIP").ok().and_then(|v| v.split_once(' ').and_then(|(l, s)| Some((l.to_string(), s.parse().ok()?))));
    own.unwrap_or_else(|| (LINK.to_string(), START))
}

pub fn path() -> PathBuf {
    let dir = std::env::var_os("HEARTH_CLIP_DIR").map(PathBuf::from);
    dir.unwrap_or_else(|| dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("hearth").join("test-stream")).join("nfs-carbon-redux.mp4")
}

/// Its sound, cut to fit the pictures.
pub fn sound_path() -> PathBuf {
    path().with_file_name("nfs-carbon-redux-sound.wav")
}

/// The pieces of an HLS playlist that cover `start..start + seconds`: the header's address, then
/// each piece's.
pub fn pick_pieces(playlist: &str, start: f64, seconds: f64) -> Option<Vec<String>> {
    let safe = |u: &str| u.starts_with("https://") && !u.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\\');
    let (mut header, mut t, mut length, mut out) = (None, 0.0, 0.0, Vec::new());
    for l in playlist.lines().map(str::trim) {
        if let Some(m) = l.strip_prefix("#EXT-X-MAP:") {
            header = m.split_once("URI=\"").and_then(|(_, r)| r.split('"').next()).map(str::to_string);
        } else if let Some(d) = l.strip_prefix("#EXTINF:") {
            length = d.split(',').next()?.trim().parse().ok()?;
        } else if !l.is_empty() && !l.starts_with('#') {
            if t + 0.01 >= start && t + 0.01 < start + seconds {
                out.push(l.to_string());
            }
            t += length;
        }
    }
    if out.len() < 2 {
        return None;
    }
    out.insert(0, header?);
    out.iter().all(|u| safe(u)).then_some(out)
}

/// One piece: where it is in the file, when it starts, and where that time is written.
#[derive(Clone, Debug, PartialEq)]
struct Piece {
    at: u64,
    len: u64,
    time: u64,
    /// Offset of the time inside the piece, and whether it takes 8 bytes (else 4).
    time_at: usize,
    wide: bool,
}

/// An opened clip, ready to be played.
#[derive(Debug)]
pub struct Clip {
    file: File,
    header: Vec<u8>,
    pieces: Vec<Piece>,
    /// Length of one round, in the clip's own time units.
    round: u64,
}

/// The box starting at `b[at..]`: its kind and content range.
fn inner_box(b: &[u8], at: usize, end: usize) -> Option<([u8; 4], usize, usize)> {
    let h = b.get(at..at + 8)?;
    let size = u32::from_be_bytes(h[..4].try_into().ok()?) as usize;
    (size >= 8 && at + size <= end).then(|| (h[4..8].try_into().unwrap(), at + 8, at + size))
}

fn find_box(b: &[u8], (mut at, end): (usize, usize), kind: &[u8; 4]) -> Option<(usize, usize)> {
    while let Some((k, from, to)) = inner_box(b, at, end) {
        if &k == kind {
            return Some((from, to));
        }
        at = to;
    }
    None
}

impl Clip {
    pub fn open(path: &Path) -> Result<Clip, String> {
        const BAD: &str = "The gameplay video is damaged. Remove it and get it again.";
        let mut file = File::open(path).map_err(|e| format!("Couldn't open the gameplay video: {e}"))?;
        let end = file.metadata().map_err(|e| e.to_string())?.len();
        let (mut header, mut pieces, mut at) = (Vec::new(), Vec::<Piece>::new(), 0u64);
        while at < end {
            let mut h = [0u8; 16];
            file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
            file.read_exact(&mut h[..8]).map_err(|_| BAD)?;
            let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
            if size == 1 {
                file.read_exact(&mut h[8..]).map_err(|_| BAD)?;
                size = u64::from_be_bytes(h[8..].try_into().unwrap());
            }
            if size < 8 || at + size > end {
                return Err(BAD.into());
            }
            let kind: [u8; 4] = h[4..8].try_into().unwrap();
            if matches!(&kind, b"ftyp" | b"moov" | b"moof") {
                if size > 16 << 20 {
                    return Err(BAD.into());
                }
                let mut b = vec![0u8; size as usize];
                file.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
                file.read_exact(&mut b).map_err(|_| BAD)?;
                if &kind == b"moof" {
                    let traf = find_box(&b, (8, b.len()), b"traf").ok_or(BAD)?;
                    let (from, to) = find_box(&b, traf, b"tfdt").ok_or(BAD)?;
                    let wide = b.get(from) == Some(&1);
                    let time_at = from + 4;
                    let t = b.get(time_at..time_at + if wide { 8 } else { 4 }).filter(|t| time_at + t.len() <= to).ok_or(BAD)?;
                    let time = t.iter().fold(0u64, |n, x| n << 8 | *x as u64);
                    pieces.push(Piece { at, len: size, time, time_at, wide });
                } else if pieces.is_empty() {
                    header.extend(b);
                }
            } else if &kind == b"mdat" {
                // A piece's pictures follow its description.
                let p = pieces.last_mut().ok_or(BAD)?;
                if p.at + p.len != at {
                    return Err(BAD.into());
                }
                p.len += size;
            }
            at += size;
        }
        let [first, .., before, last] = &pieces[..] else { return Err(BAD.into()) };
        if header.is_empty() || last.time <= before.time || before.time < first.time {
            return Err(BAD.into());
        }
        let round = last.time - first.time + (last.time - before.time);
        Ok(Clip { file, header, pieces, round })
    }

    /// Where in its video the clip starts and how long one round of it is, in seconds.
    pub fn span(&self) -> Option<(f64, f64)> {
        let mut at = (0, self.header.len());
        for kind in [b"moov", b"trak", b"mdia", b"mdhd"] {
            at = find_box(&self.header, at, kind)?;
        }
        let units = at.0 + if self.header.get(at.0) == Some(&1) { 20 } else { 12 };
        let per_second = u32::from_be_bytes(self.header.get(units..units + 4)?.try_into().ok()?) as f64;
        (per_second > 0.0).then(|| (self.pieces[0].time as f64 / per_second, self.round as f64 / per_second))
    }

    /// Write the clip to `out` over and over, each round's times following the last one's, until
    /// `out` closes (or `rounds` are done).
    pub fn play(&mut self, mut out: impl Write, rounds: u64) -> std::io::Result<()> {
        out.write_all(&self.header)?;
        let first = self.pieces[0].time;
        let mut buf = Vec::new();
        for n in 0..rounds {
            for p in &self.pieces {
                buf.resize(p.len as usize, 0);
                self.file.seek(SeekFrom::Start(p.at))?;
                self.file.read_exact(&mut buf)?;
                let time = (p.time - first) + n * self.round;
                if p.wide {
                    buf[p.time_at..p.time_at + 8].copy_from_slice(&time.to_be_bytes());
                } else {
                    buf[p.time_at..p.time_at + 4].copy_from_slice(&(time as u32).to_be_bytes());
                }
                out.write_all(&buf)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_come_from_the_right_minute() {
        let mut list = "#EXTM3U\n#EXT-X-MAP:URI=\"https://a.example/head\"\n".to_string();
        for i in 0..30 {
            list += &format!("#EXTINF:5.0,\nhttps://a.example/{i}\n");
        }
        let p = pick_pieces(&list, 50.0, 15.0).unwrap();
        assert_eq!(p, ["https://a.example/head", "https://a.example/10", "https://a.example/11", "https://a.example/12"]);
        assert_eq!(pick_pieces(&list, 500.0, 15.0), None);
        // Nothing that could break out of curl's list of addresses.
        assert_eq!(pick_pieces(&list.replace("/11", "/11\" -o x"), 50.0, 15.0), None);
        assert_eq!(pick_pieces(&list.replace("https://a.example/12", "file:///etc/passwd"), 50.0, 15.0), None);
    }

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
    }

    fn piece(time: u64, wide: bool, data: &[u8]) -> Vec<u8> {
        let t = if wide { [&[1, 0, 0, 0][..], &time.to_be_bytes()].concat() } else { [&[0, 0, 0, 0][..], &(time as u32).to_be_bytes()].concat() };
        [bx(b"styp", b"x"), bx(b"moof", &[bx(b"mfhd", &[0; 8]), bx(b"traf", &[bx(b"tfhd", &[0; 8]), bx(b"tfdt", &t)].concat())].concat()), bx(b"mdat", data)].concat()
    }

    #[test]
    fn rounds_follow_each_other() {
        for wide in [true, false] {
            let f = std::env::temp_dir().join(format!("hearth-clip-test-{}-{wide}", std::process::id()));
            let head = [bx(b"ftyp", b"iso6"), bx(b"moov", b"")].concat();
            let all = [head.clone(), piece(1000, wide, b"one"), piece(1300, wide, b"two"), piece(1600, wide, b"three")].concat();
            std::fs::write(&f, &all).unwrap();
            let mut out = Vec::new();
            Clip::open(&f).unwrap().play(&mut out, 2).unwrap();
            // Playing gives a clip again: its times run on from 0 through both rounds.
            std::fs::write(&f, &out).unwrap();
            let c = Clip::open(&f).unwrap();
            assert_eq!(c.header, head);
            assert_eq!(c.pieces.iter().map(|p| p.time).collect::<Vec<_>>(), [0, 300, 600, 900, 1200, 1500]);
            // Cut short, it's refused.
            std::fs::write(&f, &all[..all.len() - 2]).unwrap();
            assert!(Clip::open(&f).unwrap_err().contains("damaged"));
            std::fs::remove_file(&f).unwrap();
        }
    }
}
