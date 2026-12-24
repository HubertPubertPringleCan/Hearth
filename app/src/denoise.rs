//! Noise suppression for the microphone: a small neural network (RNNoise) that was trained to tell
//! speech from everything else, like fans, keyboards and traffic. It runs on this computer, before
//! the sound is compressed and sent.

use crate::settings::Noise;
use nnnoiseless::DenoiseState;

const FRAME: usize = DenoiseState::FRAME_SIZE;
/// How long sound still counts as speech after it last did (frames of 10 ms).
const HOLD: u32 = 30;

pub struct Denoiser {
    state: Box<DenoiseState<'static>>,
    /// What came out of it is one frame late: the sound as it was, kept to mix with it.
    dry: [f32; FRAME],
    hold: u32,
    /// How sure it is that this is speech, 0 to 1.
    pub speech: f32,
}

impl Default for Denoiser {
    fn default() -> Self {
        Denoiser { state: DenoiseState::new(), dry: [0.0; FRAME], hold: 0, speech: 0.0 }
    }
}

impl Denoiser {
    /// Clean `pcm` (48 kHz mono, whole frames of 10 ms) in place. False when it isn't speech and
    /// the settings say to only send speech.
    pub fn clean(&mut self, pcm: &mut [i16], n: &Noise) -> bool {
        if !n.on {
            return true;
        }
        let amount = n.amount.clamp(0.0, 1.0);
        let (mut input, mut output) = ([0f32; FRAME], [0f32; FRAME]);
        self.speech = 0.0;
        for frame in pcm.chunks_exact_mut(FRAME) {
            for (i, s) in input.iter_mut().zip(frame.iter()) {
                *i = *s as f32;
            }
            let p = self.state.process_frame(&mut output, &input);
            self.speech = self.speech.max(p);
            for ((s, wet), dry) in frame.iter_mut().zip(output).zip(self.dry) {
                *s = (dry + (wet - dry) * amount).clamp(-32768.0, 32767.0) as i16;
            }
            self.dry = input;
            self.hold = if p >= n.voice { HOLD } else { self.hold.saturating_sub(1) };
        }
        n.voice <= 0.0 || self.hold > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::rms_db;

    /// Something like a fan: mostly low.
    fn noise(n: usize) -> Vec<i16> {
        let (mut x, mut low) = (12345u32, 0f32);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                low = low * 0.98 + (x as f32 / u32::MAX as f32 - 0.5) * 0.4;
                (low * 2000.0) as i16
            })
            .collect()
    }

    fn cleaned(pcm: &[i16], set: Noise) -> (Vec<i16>, bool) {
        let (mut d, mut out, mut ok) = (Denoiser::default(), pcm.to_vec(), true);
        for f in out.chunks_exact_mut(960) {
            ok = d.clean(f, &set);
        }
        (out, ok)
    }

    #[test]
    fn noise_goes_as_far_as_asked() {
        let raw = noise(48000 * 3);
        let last = |v: &[i16]| rms_db(&v[96000..]);
        let on = |amount| Noise { on: true, amount, voice: 0.0 };
        let before = last(&raw);
        let all = last(&cleaned(&raw, on(1.0)).0);
        assert!(all < before - 25.0, "{before} {all}");
        let half = last(&cleaned(&raw, on(0.5)).0);
        assert!((before - half - 6.0).abs() < 1.5, "{before} {half}");
        assert_eq!(cleaned(&raw, Noise { on: false, ..on(1.0) }).0, raw);
        // None of it: the same sound, 10 ms later.
        let (none, ok) = cleaned(&raw, on(0.0));
        assert_eq!(none[FRAME..], raw[..raw.len() - FRAME]);
        assert!(ok);
        // Noise isn't speech.
        assert!(!cleaned(&raw, Noise { voice: 0.5, ..on(1.0) }).1);
    }

    #[test]
    fn what_comes_out_lines_up_with_what_went_in() {
        // (At the very start it hasn't decided what's noise yet, so there's sound to compare.)
        let raw = noise(9600);
        let wet = cleaned(&raw, Noise { on: true, amount: 1.0, voice: 0.0 }).0;
        let like = |lag: usize| -> f64 { (1500..6000).map(|i| wet[i] as f64 * raw[i - lag] as f64).sum() };
        let best = (300..700).max_by(|a, b| like(*a).total_cmp(&like(*b))).unwrap();
        assert!(best.abs_diff(FRAME) <= 1, "{best}");
    }
}
