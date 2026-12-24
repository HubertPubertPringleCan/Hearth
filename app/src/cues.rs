//! Hearth's own little sounds: joining and leaving calls and streams, muting, new messages. They're
//! made here from a few soft bell and tap notes, so there are no sound files to ship. Things that
//! begin go up, things that end go down, and what others do is quieter than what you do.

use crate::opus::SAMPLE_RATE;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cue {
    /// You.
    CallJoin,
    CallLeave,
    /// Someone else in your call.
    OtherJoin,
    OtherLeave,
    /// Someone starts or stops watching a stream (yours, one you watch, or you yourself).
    StreamJoin,
    StreamLeave,
    Message,
    Ring,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

impl Cue {
    /// All of them, with what to call them in the settings.
    pub const ALL: [(Cue, &'static str); 12] = [
        (Cue::CallJoin, "You join"),
        (Cue::CallLeave, "You leave"),
        (Cue::OtherJoin, "Someone joins"),
        (Cue::OtherLeave, "Someone leaves"),
        (Cue::StreamJoin, "Stream: joins"),
        (Cue::StreamLeave, "Stream: leaves"),
        (Cue::Mute, "Mute"),
        (Cue::Unmute, "Unmute"),
        (Cue::Deafen, "Deafen"),
        (Cue::Undeafen, "Undeafen"),
        (Cue::Message, "Message"),
        (Cue::Ring, "Ringing"),
    ];

    /// The sound itself, 48 kHz mono.
    pub fn pcm(self) -> Arc<Vec<i16>> {
        static MADE: OnceLock<Mutex<HashMap<Cue, Arc<Vec<i16>>>>> = OnceLock::new();
        let made = MADE.get_or_init(Default::default);
        made.lock().unwrap().entry(self).or_insert_with(|| Arc::new(render(self))).clone()
    }
}

const D4: f32 = 293.66;
const A4: f32 = 440.0;
const D5: f32 = 587.33;
const E5: f32 = 659.26;
const FS5: f32 = 739.99;
const A5: f32 = 880.0;
const B5: f32 = 987.77;
const D6: f32 = 1174.66;
const FS6: f32 = 1479.98;

/// One struck note: pitch, when it starts and how long it rings (seconds), how loud.
struct Note(f32, f32, f32, f32);

/// The notes of a sound, how loud its loudest moment is (1.0 = full scale), and whether it has a
/// little room around it.
fn score(cue: Cue) -> (Vec<Note>, f32, bool) {
    match cue {
        Cue::CallJoin => (vec![Note(D5, 0.0, 0.13, 0.8), Note(A5, 0.10, 0.20, 1.0)], 0.30, true),
        Cue::CallLeave => (vec![Note(A5, 0.0, 0.12, 0.9), Note(D5, 0.10, 0.20, 1.0)], 0.28, true),
        Cue::OtherJoin => (vec![Note(E5, 0.0, 0.07, 0.7), Note(B5, 0.07, 0.13, 1.0)], 0.17, true),
        Cue::OtherLeave => (vec![Note(B5, 0.0, 0.07, 0.7), Note(E5, 0.07, 0.13, 1.0)], 0.16, true),
        Cue::StreamJoin => (vec![Note(D6, 0.0, 0.06, 0.7), Note(FS6, 0.055, 0.06, 0.8), Note(D6 * 1.5, 0.11, 0.14, 1.0)], 0.13, true),
        Cue::StreamLeave => (vec![Note(D6 * 1.5, 0.0, 0.05, 0.8), Note(FS6, 0.055, 0.06, 0.8), Note(D6, 0.11, 0.14, 1.0)], 0.13, true),
        Cue::Message => (vec![Note(FS5, 0.0, 0.05, 0.6), Note(D6, 0.05, 0.16, 1.0)], 0.22, true),
        Cue::Ring => (vec![Note(D5, 0.0, 0.16, 0.9), Note(FS5, 0.15, 0.16, 0.9), Note(A5, 0.30, 0.30, 1.0), Note(FS5, 0.60, 0.30, 0.8)], 0.30, true),
        // Under your finger: short, low and dry.
        Cue::Mute => (vec![Note(A4, 0.0, 0.035, 0.9), Note(D4, 0.055, 0.05, 1.0)], 0.24, false),
        Cue::Unmute => (vec![Note(D4, 0.0, 0.035, 0.9), Note(A4, 0.055, 0.05, 1.0)], 0.24, false),
        Cue::Deafen => (vec![Note(D5, 0.0, 0.035, 0.9), Note(A4, 0.06, 0.035, 0.9), Note(D4, 0.12, 0.08, 1.0)], 0.24, false),
        Cue::Undeafen => (vec![Note(D4, 0.0, 0.035, 0.9), Note(A4, 0.06, 0.035, 0.9), Note(D5, 0.12, 0.08, 1.0)], 0.24, false),
    }
}

fn render(cue: Cue) -> Vec<i16> {
    let rate = SAMPLE_RATE as f32;
    let (notes, peak, room) = score(cue);
    // A note has died down to nothing after this many times its ringing time.
    const RINGS: f32 = 6.0;
    let echoes: &[(f32, f32)] = if room { &[(0.043, 0.20), (0.089, 0.12), (0.141, 0.06)] } else { &[] };
    let length = notes.iter().map(|n| n.1 + n.2 * RINGS).fold(0.0, f32::max) + echoes.last().map_or(0.0, |e| e.0);
    let mut dry = vec![0f32; (length * rate) as usize + 1];
    for Note(pitch, start, ring, loud) in notes {
        let from = (start * rate) as usize;
        for k in 0..(ring * RINGS * rate) as usize {
            let t = k as f32 / rate;
            let turn = std::f32::consts::TAU * pitch * t;
            // A soft bell: the overtones die away sooner than the note.
            let tone = turn.sin() + 0.30 * (2.0 * turn).sin() * (-t / (ring * 0.45)).exp() + 0.10 * (3.0 * turn).sin() * (-t / (ring * 0.2)).exp();
            let a = (t / 0.005).min(1.0);
            let attack = a * a * (3.0 - 2.0 * a);
            if let Some(x) = dry.get_mut(from + k) {
                *x += loud * tone * attack * (-t / ring).exp();
            }
        }
    }
    let mut out = dry.clone();
    for (after, how) in echoes {
        let shift = (after * rate) as usize;
        for i in shift..out.len() {
            out[i] += dry[i - shift] * how;
        }
    }
    let top = out.iter().fold(1e-6f32, |m, x| m.max(x.abs()));
    let fade = (0.01 * rate) as usize;
    let n = out.len();
    out.iter().enumerate().map(|(i, x)| (x / top * peak * ((n - 1 - i) as f32 / fade as f32).min(1.0) * 32767.0) as i16).collect()
}

/// Sounds under way in a call's playback.
#[derive(Default)]
pub struct Playing(Vec<(Arc<Vec<i16>>, usize, f32)>);

impl Playing {
    pub fn add(&mut self, sound: Arc<Vec<i16>>, volume: f32) {
        // Many people arriving at once shouldn't pile up into a roar.
        if self.0.len() < 4 {
            self.0.push((sound, 0, volume));
        }
    }

    /// Add the next bit to what's about to be played.
    pub fn mix_into(&mut self, out: &mut [f32], volume: f32) {
        for (pcm, at, v) in &mut self.0 {
            for (o, s) in out.iter_mut().zip(&pcm[*at..]) {
                *o += *s as f32 * *v * volume;
            }
            *at = (*at + out.len()).min(pcm.len());
        }
        self.0.retain(|(pcm, at, _)| *at < pcm.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upward crossings of zero: about how high a stretch of sound is.
    fn pitch(s: &[i16]) -> usize {
        s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count() * SAMPLE_RATE as usize / s.len()
    }

    #[test]
    fn sounds_are_short_clean_and_all_different() {
        let all: Vec<(Cue, Arc<Vec<i16>>)> = Cue::ALL.iter().map(|(c, _)| (*c, c.pcm())).collect();
        for (i, (c, s)) in all.iter().enumerate() {
            let secs = s.len() as f32 / SAMPLE_RATE as f32;
            assert!((0.15..2.6).contains(&secs), "{c:?} takes {secs} s");
            let top = s.iter().map(|x| x.unsigned_abs()).max().unwrap() as f32 / 32767.0;
            assert!((0.1..0.35).contains(&top), "{c:?} peaks at {top}");
            // No click at either end, and no jumps inside.
            assert!(s[0].abs() < 50 && s.last().unwrap().abs() < 50, "{c:?}");
            assert!(s.windows(2).all(|w| (w[1] as i32 - w[0] as i32).abs() < 6000), "{c:?}");
            for (o, t) in &all[i + 1..] {
                assert!(s[..4000] != t[..4000], "{c:?} sounds like {o:?}");
            }
        }
        // Up when something begins, down when it ends.
        for (up, down) in [(Cue::CallJoin, Cue::CallLeave), (Cue::OtherJoin, Cue::OtherLeave), (Cue::StreamJoin, Cue::StreamLeave), (Cue::Unmute, Cue::Mute), (Cue::Undeafen, Cue::Deafen)] {
            let way = |c: Cue| {
                let s = c.pcm();
                let (a, z) = (pitch(&s[..2000]) as i64, pitch(&s[8000..10000]) as i64);
                z - a
            };
            assert!(way(up) > 0 && way(down) < 0, "{up:?} {} {down:?} {}", way(up), way(down));
        }
    }

    #[test]
    fn mixing_plays_each_once_and_ends() {
        let mut p = Playing::default();
        for _ in 0..9 {
            p.add(Cue::Mute.pcm(), 0.5);
        }
        assert_eq!(p.0.len(), 4);
        let (mut total, mut rounds) = (Vec::new(), 0);
        while !p.0.is_empty() {
            let mut f = vec![0f32; 960];
            p.mix_into(&mut f, 1.0);
            total.extend(f);
            rounds += 1;
            assert!(rounds < 200);
        }
        let s = Cue::Mute.pcm();
        assert!(s.iter().zip(&total).all(|(a, b)| (*a as f32 * 2.0 - b).abs() < 1.0));
    }
}
