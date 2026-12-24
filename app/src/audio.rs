//! Voice calls and stream sound: microphone capture with a noise gate (silence is never
//! sent), Opus compression, and a small mixer that plays everyone in the call (and the sound
//! of streams you watch) through one output, each source at its own volume.

use crate::cues::Playing;
use crate::media::{sound_error, spawn_mic, spawn_monitor, spawn_speaker};
use crate::opus;
use crate::proto::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Frames of silence the gate keeps open after you stop talking (20 ms each = 400 ms).
const GATE_HOLD_FRAMES: u32 = 20;
/// Frames buffered per source before playback starts (smooths network jitter).
const JITTER_START_FRAMES: usize = 2;
/// Most frames kept per source; older ones are dropped to keep the delay low.
const JITTER_MAX_FRAMES: usize = 8;
/// The same for the music player: a little more delay doesn't matter there, gaps do.
const MUSIC_START_FRAMES: usize = 10;
const MUSIC_MAX_FRAMES: usize = 30;
/// A speaker counts as talking this long after their last voice packet.
const SPEAKING_HOLD: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
pub struct VoiceSettings {
    /// Noise-gate threshold in dBFS: quieter sound isn't sent.
    pub gate_db: f32,
    pub noise: crate::settings::Noise,
    /// Overall playback volume, 1.0 = 100 %.
    pub out_volume: f32,
    pub muted: bool,
    pub deafened: bool,
    /// Soundboard volume, 1.0 = 100 %.
    pub board_volume: f32,
}

/// The mixer source your own soundboard sounds play through, so you hear them too.
const BOARD_SOURCE: SourceKey = (u32::MAX, false);

/// One sound source: a person's voice (stream = false) or their screen's sound.
pub type SourceKey = (u32, bool);

struct Source {
    decoder: Option<opus::Decoder>,
    queue: VecDeque<Vec<i16>>,
    primed: bool,
    last: Instant,
    level_db: f32,
}

#[derive(Default)]
struct Mixer {
    sources: HashMap<SourceKey, Source>,
}

fn pcm_from_bytes(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

pub fn rms_db(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return -100.0;
    }
    let sum: f64 = pcm.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum / pcm.len() as f64).sqrt() / 32768.0;
    if rms <= 1e-6 {
        -100.0
    } else {
        (20.0 * rms.log10()) as f32
    }
}

pub struct AudioEngine {
    stop: Arc<AtomicBool>,
    mixer: Arc<Mutex<Mixer>>,
    pub settings: Arc<Mutex<VoiceSettings>>,
    /// Volume per source (1.0 = 100 %), set from the app.
    pub volumes: Arc<Mutex<HashMap<SourceKey, f32>>>,
    level: Arc<AtomicU32>,
    pub transmitting: Arc<AtomicBool>,
    children: Arc<Mutex<Vec<Child>>>,
    pub error: Arc<Mutex<Option<String>>>,
    pub has_mic: bool,
    /// The soundboard sound playing (48 kHz mono) and how far it is, mixed into what you send.
    board: Arc<Mutex<Option<(Arc<Vec<i16>>, usize)>>>,
    /// Hearth's own sounds, only heard here (also while deafened).
    cues: Arc<Mutex<Playing>>,
    /// Members who are music players.
    pub music: Arc<Mutex<HashSet<u32>>>,
}

impl AudioEngine {
    /// `with_mic`: capture and send your voice (only while in a call).
    pub fn start(outbox: Arc<Outbox>, settings: VoiceSettings, with_mic: bool, ctx: egui::Context) -> Self {
        let engine = AudioEngine {
            stop: Arc::new(AtomicBool::new(false)),
            mixer: Arc::new(Mutex::new(Mixer::default())),
            settings: Arc::new(Mutex::new(settings)),
            volumes: Arc::new(Mutex::new(HashMap::new())),
            level: Arc::new(AtomicU32::new((-100.0f32).to_bits())),
            transmitting: Arc::new(AtomicBool::new(false)),
            children: Arc::new(Mutex::new(Vec::new())),
            error: Arc::new(Mutex::new(None)),
            has_mic: with_mic,
            board: Arc::new(Mutex::new(None)),
            cues: Arc::default(),
            music: Arc::default(),
        };
        if with_mic {
            match spawn_mic() {
                Ok(mut child) => {
                    let mut out = child.stdout.take().unwrap();
                    engine.children.lock().unwrap().push(child);
                    let stop = engine.stop.clone();
                    let settings = engine.settings.clone();
                    let level = engine.level.clone();
                    let tx_flag = engine.transmitting.clone();
                    let ctx2 = ctx.clone();
                    let err = engine.error.clone();
                    let board = engine.board.clone();
                    let mixer = engine.mixer.clone();
                    std::thread::spawn(move || {
                        let mut encoder = opus::Encoder::new();
                        let mut bytes = vec![0u8; opus::FRAME_SAMPLES * 2];
                        let mut hold = 0u32;
                        let mut denoiser = crate::denoise::Denoiser::default();
                        let mut last_repaint = Instant::now();
                        while !stop.load(Ordering::Relaxed) && out.read_exact(&mut bytes).is_ok() {
                            let mut pcm = pcm_from_bytes(&bytes);
                            let s = *settings.lock().unwrap();
                            let speech = denoiser.clean(&mut pcm, &s.noise);
                            let db = rms_db(&pcm);
                            level.store(db.to_bits(), Ordering::Relaxed);
                            hold = if db >= s.gate_db && speech { GATE_HOLD_FRAMES } else { hold.saturating_sub(1) };
                            let voice = hold > 0 && !s.muted && !s.deafened;
                            // A soundboard sound plays over your voice (and while you're muted,
                            // but not deafened); you hear it too.
                            let sound: Option<Vec<i16>> = {
                                let mut b = board.lock().unwrap();
                                let next = b.as_mut().map(|(s, at)| {
                                    let end = (*at + pcm.len()).min(s.len());
                                    let mut f = s[*at..end].to_vec();
                                    f.resize(pcm.len(), 0);
                                    *at = end;
                                    (f, end == s.len())
                                });
                                if next.as_ref().is_some_and(|(_, last)| *last) {
                                    *b = None;
                                }
                                next.map(|(f, _)| f)
                            };
                            let sound = sound.filter(|_| !s.deafened);
                            if let Some(f) = &sound {
                                if !voice {
                                    pcm.iter_mut().for_each(|x| *x = 0);
                                }
                                let v = s.board_volume.clamp(0.0, 2.0);
                                let mut mine = Vec::with_capacity(f.len());
                                for (x, b) in pcm.iter_mut().zip(f.iter()) {
                                    let b = (*b as f32 * v) as i32;
                                    *x = (*x as i32 + b).clamp(-32768, 32767) as i16;
                                    mine.push(b.clamp(-32768, 32767) as i16);
                                }
                                let mut m = mixer.lock().unwrap();
                                let src = m.sources.entry(BOARD_SOURCE).or_insert_with(|| Source {
                                    decoder: None,
                                    queue: VecDeque::new(),
                                    primed: false,
                                    last: Instant::now(),
                                    level_db: -100.0,
                                });
                                src.last = Instant::now();
                                src.queue.push_back(mine);
                                while src.queue.len() > JITTER_MAX_FRAMES {
                                    src.queue.pop_front();
                                }
                            }
                            let open = voice || sound.is_some();
                            if tx_flag.swap(open, Ordering::Relaxed) != open || last_repaint.elapsed() > Duration::from_millis(100) {
                                last_repaint = Instant::now();
                                ctx2.request_repaint();
                            }
                            if !open {
                                continue;
                            }
                            let packet = match encoder.as_mut().and_then(|e| e.encode(&pcm)) {
                                Some(data) => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_OPUS], &data]),
                                None => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_PCM], &pcm_bytes(&pcm)]),
                            };
                            outbox.push(Lane::Control, packet);
                        }
                        tx_flag.store(false, Ordering::Relaxed);
                        if !stop.load(Ordering::Relaxed) {
                            *err.lock().unwrap() = Some(format!(
                                "The microphone stopped: {}",
                                sound_error("microphone").unwrap_or_else(|| "no sound device answered".into())
                            ));
                            ctx2.request_repaint();
                        }
                    });
                }
                Err(e) => *engine.error.lock().unwrap() = Some(format!("Microphone unavailable: {e}")),
            }
        }

        // Mixer -> speakers. The pipe is kept tiny so playback stays close to real time.
        match spawn_speaker() {
            Ok(mut child) => {
                let mut input = child.stdin.take().unwrap();
                unsafe {
                    libc::fcntl(input.as_raw_fd(), libc::F_SETPIPE_SZ, 4096);
                }
                engine.children.lock().unwrap().push(child);
                let stop = engine.stop.clone();
                let mixer = engine.mixer.clone();
                let settings = engine.settings.clone();
                let volumes = engine.volumes.clone();
                let (cues, music) = (engine.cues.clone(), engine.music.clone());
                let err = engine.error.clone();
                let ctx3 = ctx.clone();
                std::thread::spawn(move || {
                    let mut mix = vec![0f32; opus::FRAME_SAMPLES];
                    let mut out = vec![0u8; opus::FRAME_SAMPLES * 2];
                    while !stop.load(Ordering::Relaxed) {
                        mix.iter_mut().for_each(|s| *s = 0.0);
                        {
                            let vols = volumes.lock().unwrap().clone();
                            let music = music.lock().unwrap().clone();
                            let mut m = mixer.lock().unwrap();
                            for (key, src) in m.sources.iter_mut() {
                                if !src.primed {
                                    if src.queue.len() >= if music.contains(&key.0) { MUSIC_START_FRAMES } else { JITTER_START_FRAMES } {
                                        src.primed = true;
                                    } else {
                                        continue;
                                    }
                                }
                                match src.queue.pop_front() {
                                    Some(frame) => {
                                        let v = *vols.get(key).unwrap_or(&1.0);
                                        for (m, s) in mix.iter_mut().zip(frame.iter()) {
                                            *m += *s as f32 * v;
                                        }
                                    }
                                    None => src.primed = false,
                                }
                            }
                        }
                        let s = *settings.lock().unwrap();
                        let vol = if s.deafened { 0.0 } else { s.out_volume };
                        mix.iter_mut().for_each(|m| *m *= vol);
                        cues.lock().unwrap().mix_into(&mut mix, s.out_volume);
                        for (i, m) in mix.iter().enumerate() {
                            let v = m.clamp(-32768.0, 32767.0) as i16;
                            out[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
                        }
                        if input.write_all(&out).is_err() {
                            if !stop.load(Ordering::Relaxed) {
                                *err.lock().unwrap() = Some(format!(
                                    "Sound output stopped: {}",
                                    sound_error("speakers").unwrap_or_else(|| "no sound device answered".into())
                                ));
                                ctx3.request_repaint();
                            }
                            break;
                        }
                    }
                });
            }
            Err(e) => *engine.error.lock().unwrap() = Some(format!("Speakers unavailable: {e}")),
        }
        engine
    }

    /// A voice or stream-sound packet from someone else. `codec` may carry the stream flag.
    pub fn on_audio(&self, user: u32, codec: u8, data: &[u8]) {
        let stream = codec & AUDIO_FLAG_STREAM != 0;
        let codec = codec & !AUDIO_FLAG_STREAM;
        let most = if self.music.lock().unwrap().contains(&user) { MUSIC_MAX_FRAMES } else { JITTER_MAX_FRAMES };
        let mut m = self.mixer.lock().unwrap();
        let src = m.sources.entry((user, stream)).or_insert_with(|| Source {
            decoder: opus::Decoder::new(),
            queue: VecDeque::new(),
            primed: false,
            last: Instant::now(),
            level_db: -100.0,
        });
        src.last = Instant::now();
        let pcm = match codec {
            AUDIO_CODEC_OPUS => src.decoder.as_mut().and_then(|d| d.decode(data)),
            _ => Some(pcm_from_bytes(data)),
        };
        if let Some(pcm) = pcm {
            src.level_db = rms_db(&pcm);
            for chunk in pcm.chunks(opus::FRAME_SAMPLES) {
                let mut f = chunk.to_vec();
                f.resize(opus::FRAME_SAMPLES, 0);
                src.queue.push_back(f);
            }
            while src.queue.len() > most {
                src.queue.pop_front();
            }
        }
    }

    /// How loudly someone is talking right now, 0..1 (0 when silent).
    pub fn speaking_level(&self, user: u32) -> f32 {
        let m = self.mixer.lock().unwrap();
        match m.sources.get(&(user, false)) {
            Some(s) if s.last.elapsed() < SPEAKING_HOLD => ((s.level_db + 60.0) / 40.0).clamp(0.35, 1.0),
            _ => 0.0,
        }
    }

    pub fn is_speaking(&self, user: u32) -> bool {
        self.speaking_level(user) > 0.0
    }

    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Play a soundboard sound into the call (replacing one still playing). False when there's
    /// no microphone stream to carry it.
    pub fn play_sound(&self, pcm: &Arc<Vec<i16>>) -> bool {
        if !self.has_mic {
            return false;
        }
        *self.board.lock().unwrap() = Some((pcm.clone(), 0));
        true
    }

    /// Play one of Hearth's own sounds, only for you.
    pub fn cue(&self, sound: Arc<Vec<i16>>, volume: f32) {
        self.cues.lock().unwrap().add(sound, volume);
    }

    pub fn stop_sound(&self) {
        *self.board.lock().unwrap() = None;
    }

    /// Seconds of soundboard sound left to play.
    pub fn sound_left(&self) -> f32 {
        self.board.lock().unwrap().as_ref().map_or(0.0, |(s, at)| (s.len() - at) as f32 / opus::SAMPLE_RATE as f32)
    }

    pub fn update(&self, f: impl FnOnce(&mut VoiceSettings)) {
        f(&mut self.settings.lock().unwrap());
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for mut c in self.children.lock().unwrap().drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Sends the sound your computer plays (what's on the shared screen) to stream viewers.
pub struct StreamSound {
    stop: Arc<AtomicBool>,
    child: Option<Child>,
}

impl StreamSound {
    pub fn start(outbox: Arc<Outbox>) -> Option<Self> {
        let mut child = spawn_monitor().ok()?;
        let mut out = child.stdout.take()?;
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        std::thread::spawn(move || {
            let mut encoder = opus::Encoder::new();
            let mut bytes = vec![0u8; opus::FRAME_SAMPLES * 2];
            while !st.load(Ordering::Relaxed) && out.read_exact(&mut bytes).is_ok() {
                let pcm = pcm_from_bytes(&bytes);
                // Silence costs nothing to send: skip it.
                if rms_db(&pcm) < -70.0 {
                    continue;
                }
                let packet = match encoder.as_mut().and_then(|e| e.encode(&pcm)) {
                    Some(d) => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_OPUS | AUDIO_FLAG_STREAM], &d]),
                    None => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_PCM | AUDIO_FLAG_STREAM], &bytes]),
                };
                outbox.push(Lane::Control, packet);
            }
        });
        Some(Self { stop, child: Some(child) })
    }
}

impl Drop for StreamSound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The settings page's audio checks: hear your own microphone, or play a test sound.
pub struct AudioTest {
    stop: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
    children: Vec<Child>,
    level: Arc<AtomicU32>,
    pub started: Instant,
    pub kind: TestKind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum TestKind {
    Microphone,
    Speakers,
}

impl AudioTest {
    /// `noise` can change while it runs.
    pub fn microphone(noise: Arc<Mutex<crate::settings::Noise>>, ctx: egui::Context) -> Result<Self, String> {
        let mut mic = spawn_mic().map_err(|e| format!("Microphone unavailable: {e}"))?;
        let mut spk = spawn_speaker().map_err(|e| format!("Speakers unavailable: {e}"))?;
        let mut out = mic.stdout.take().unwrap();
        let mut input = spk.stdin.take().unwrap();
        unsafe {
            libc::fcntl(input.as_raw_fd(), libc::F_SETPIPE_SZ, 4096);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new((-100.0f32).to_bits()));
        let (st, lv) = (stop.clone(), level.clone());
        let error = Arc::new(Mutex::new(None));
        let er = error.clone();
        std::thread::spawn(move || {
            let mut bytes = vec![0u8; opus::FRAME_SAMPLES * 2];
            let mut last = Instant::now();
            let mut why = None;
            let mut denoiser = crate::denoise::Denoiser::default();
            while !st.load(Ordering::Relaxed) {
                if out.read_exact(&mut bytes).is_err() {
                    why = Some(format!("The microphone stopped: {}", sound_error("microphone").unwrap_or_else(|| "no sound device answered".into())));
                    break;
                }
                let mut pcm = pcm_from_bytes(&bytes);
                let n = *noise.lock().unwrap();
                if !denoiser.clean(&mut pcm, &n) {
                    pcm.iter_mut().for_each(|s| *s = 0);
                }
                lv.store(rms_db(&pcm).to_bits(), Ordering::Relaxed);
                if input.write_all(&pcm_bytes(&pcm)).is_err() {
                    why = Some(format!("Sound output stopped: {}", sound_error("speakers").unwrap_or_else(|| "no sound device answered".into())));
                    break;
                }
                if last.elapsed() > Duration::from_millis(60) {
                    last = Instant::now();
                    ctx.request_repaint();
                }
            }
            if !st.load(Ordering::Relaxed) {
                *er.lock().unwrap() = why;
                ctx.request_repaint();
            }
        });
        Ok(Self { stop, error, children: vec![mic, spk], level, started: Instant::now(), kind: TestKind::Microphone })
    }

    /// A short rising three-note chime, so you can hear your speakers or headphones work.
    pub fn speakers(volume: f32) -> Result<Self, String> {
        let mut spk = spawn_speaker().map_err(|e| format!("Speakers unavailable: {e}"))?;
        let mut input = spk.stdin.take().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let error = Arc::new(Mutex::new(None));
        let er = error.clone();
        std::thread::spawn(move || {
            let rate = opus::SAMPLE_RATE as f32;
            let mut pcm: Vec<u8> = Vec::new();
            for (i, freq) in [523.25f32, 659.25, 783.99].iter().enumerate() {
                let n = (rate * 0.35) as usize;
                for k in 0..n {
                    let t = k as f32 / rate;
                    let env = (k as f32 / 400.0).min(1.0) * (1.0 - k as f32 / n as f32);
                    let v = (2.0 * std::f32::consts::PI * freq * t).sin() * env * 0.25 * volume;
                    pcm.extend_from_slice(&((v * 32767.0) as i16).to_le_bytes());
                }
                let _ = i;
            }
            pcm.extend(std::iter::repeat_n(0u8, opus::FRAME_SAMPLES * 2 * 10));
            for chunk in pcm.chunks(opus::FRAME_SAMPLES * 2) {
                if st.load(Ordering::Relaxed) {
                    break;
                }
                if input.write_all(chunk).is_err() {
                    *er.lock().unwrap() = Some(format!(
                        "Sound output stopped: {}",
                        sound_error("speakers").unwrap_or_else(|| "no sound device answered".into())
                    ));
                    break;
                }
            }
        });
        Ok(Self { stop, error, children: vec![spk], level: Arc::new(AtomicU32::new(0)), started: Instant::now(), kind: TestKind::Speakers })
    }

    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

impl Drop for AudioTest {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for c in self.children.iter_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
