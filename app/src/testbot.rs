//! A test person: a pretend member who joins a server so you can try things without anyone
//! else. It joins a call and repeats what you say one second later (so you
//! hear your own voice come back through the server), and it can share its screen: a minute of
//! real gameplay or a moving test picture, at any quality. That starts from the test stream window
//! or when someone types "stream" in a chat ("stop" ends it).

use crate::media::{self, Capabilities, EncoderKind, NalChunker, Quality};
use crate::proto::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufReader, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the test person waits before repeating what it heard.
pub const ECHO_DELAY: Duration = Duration::from_millis(1000);
pub const BOT_NAME: &str = "Test Buddy";

pub struct TestPerson {
    stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    pub status: Arc<Mutex<String>>,
    pub addr: String,
    pub screen: Arc<Mutex<Screen>>,
}

impl TestPerson {
    /// `channel`: the call it joins and stays in (None: it follows people around).
    pub fn start(addr: &str, password: &str, channel: Option<u32>, video: TestVideo, ctx: egui::Context) -> Self {
        let tp = TestPerson {
            stop: Arc::new(AtomicBool::new(false)),
            socket: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new("Joining…".into())),
            addr: addr.to_string(),
            screen: Arc::new(Mutex::new(Screen { video, stream: None, camera: None, outbox: None, me: 0 })),
        };
        let (stop, socket, status, screen) = (tp.stop.clone(), tp.socket.clone(), tp.status.clone(), tp.screen.clone());
        let (addr, password) = (addr.to_string(), password.to_string());
        std::thread::spawn(move || {
            let result = run(&addr, &password, channel, stop.clone(), socket, status.clone(), screen.clone(), ctx.clone());
            {
                let mut s = screen.lock().unwrap();
                (s.stream, s.camera) = (None, None);
                s.outbox = None;
            }
            if let Err(e) = result {
                *status.lock().unwrap() = format!("Couldn't join: {e}");
            } else if !stop.load(Ordering::Relaxed) {
                *status.lock().unwrap() = "Lost the connection".into();
            }
            ctx.request_repaint();
        });
        tp
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && self.socket.lock().unwrap().is_some()
    }
}

impl Drop for TestPerson {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(s) = self.socket.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn resolve(addr: &str) -> Result<std::net::SocketAddr, String> {
    let a = if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_PORT}") };
    a.to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or_else(|| "unknown address".into())
}

struct TestStream {
    child: Child,
    stop: Arc<AtomicBool>,
}

impl Drop for TestStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the test person shares: the gameplay clip or the test picture, and how good it looks.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct TestVideo {
    pub gameplay: bool,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub sound: bool,
}

impl Default for TestVideo {
    fn default() -> Self {
        TestVideo { gameplay: true, height: 1080, fps: 60, kbps: suggested_kbps(1080, 60), sound: true }
    }
}

/// A bitrate that suits a size and picture rate (the same as the presets for real sharing).
pub fn suggested_kbps(height: u32, fps: u32) -> u32 {
    let at_60 = match height {
        0..=480 => 2500.0,
        481..=720 => 4500.0,
        721..=1080 => 8000.0,
        1081..=1440 => 14000.0,
        _ => 45000.0,
    };
    // Twice the pictures don't need twice the data: each differs less from the last.
    let k = at_60 * (fps.max(1) as f32 / 60.0).powf(0.85);
    ((k / 500.0).round() as u32 * 500).clamp(media::BITRATE_MIN, media::BITRATE_MAX)
}

impl TestVideo {
    /// From HEARTH_TEST_STREAM="WIDTHxHEIGHT@FPS:KBPS", for trying high-rate streams like
    /// 1920x1080@240:35000 ("game:" in front: the gameplay clip). Anything else: 1280x720@30:3000.
    pub fn from_env() -> Self {
        let spec = std::env::var("HEARTH_TEST_STREAM").unwrap_or_default();
        let (gameplay, size) = spec.strip_prefix("game:").map_or((false, spec.as_str()), |s| (true, s));
        let parse = || -> Option<TestVideo> {
            let (size, rest) = size.split_once('@')?;
            let (fps, kbps) = rest.split_once(':')?;
            Some(TestVideo { gameplay, height: size.split_once('x')?.1.parse().ok()?, fps: fps.parse().ok()?, kbps: kbps.parse().ok()?, sound: true })
        };
        parse().unwrap_or(TestVideo { gameplay, height: 720, fps: 30, kbps: 3000, sound: true })
    }

    pub fn size(&self) -> (u32, u32) {
        ((self.height * 16 / 9).next_multiple_of(2), self.height)
    }
}

/// The test person's shared screen. The window and the chat both start, change and stop it.
pub struct Screen {
    pub video: TestVideo,
    stream: Option<TestStream>,
    camera: Option<TestStream>,
    /// The connection, once it has joined.
    outbox: Option<Arc<Outbox>>,
    /// Its number on the server, for watching it.
    pub me: u32,
}

impl Screen {
    pub fn is_live(&self) -> bool {
        self.stream.is_some()
    }

    pub fn joined(&self) -> bool {
        self.outbox.is_some()
    }

    /// Go live with the current choices. Already live: change over without viewers dropping out.
    pub fn start(&mut self) -> Result<(), String> {
        let outbox = self.outbox.clone().ok_or("The test person hasn't joined yet.")?;
        let caps = media::capabilities().ok_or("Still checking this computer's video hardware. Try again in a moment.")?;
        self.stream = None;
        match start_stream(outbox, &caps, &self.video) {
            Ok(s) => self.stream = Some(s),
            Err(e) => {
                self.stop();
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn has_camera(&self) -> bool {
        self.camera.is_some()
    }

    pub fn set_camera(&mut self, on: bool) -> Result<(), String> {
        self.camera = None;
        let outbox = self.outbox.clone().ok_or("The test person hasn't joined yet.")?;
        if on {
            let caps = media::capabilities().ok_or("Still checking this computer's video hardware. Try again in a moment.")?;
            self.camera = Some(start_camera(outbox, &caps)?);
        } else {
            outbox.send(&C2S::StopCamera);
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        self.stream = None;
        if let Some(o) = &self.outbox {
            o.send(&C2S::StopStream);
        }
    }
}

/// A calm tune for the test picture: eight seconds that fit onto each other.
fn tune() -> Vec<i16> {
    let rate = crate::opus::SAMPLE_RATE as f32;
    let mut out = vec![0f32; (rate * 8.0) as usize];
    let chords = [[220.0, 261.63, 329.63, 440.0], [174.61, 220.0, 261.63, 349.23], [261.63, 329.63, 392.0, 523.25], [196.0, 246.94, 293.66, 392.0]];
    for (i, note) in chords.iter().flat_map(|c| [c[0], c[1], c[2], c[3]]).enumerate() {
        let from = (i as f32 * 0.5 * rate) as usize;
        for k in 0..(rate * 1.6) as usize {
            let t = k as f32 / rate;
            let loud = (t / 0.01).min(1.0) * (-t * 2.6).exp() * ((1.6 - t) / 0.1).min(1.0);
            let w = std::f32::consts::TAU * note * t;
            let at = (from + k) % out.len();
            out[at] += (w.sin() + 0.3 * (2.0 * w).sin()) * loud;
        }
    }
    out.iter().map(|v| (v * 5000.0) as i16).collect()
}

/// Send sound with the pictures, from the first picture on, over and over.
fn send_sound(outbox: Arc<Outbox>, pcm: Vec<i16>, stop: Arc<AtomicBool>, first: std::sync::mpsc::Receiver<()>) {
    std::thread::spawn(move || {
        const N: usize = crate::opus::FRAME_SAMPLES;
        if pcm.len() < N || first.recv().is_err() {
            return;
        }
        let mut encoder = crate::opus::Encoder::music();
        let start = Instant::now();
        for n in 0u64.. {
            let due = start + Duration::from_millis(20) * n as u32;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            if stop.load(Ordering::Relaxed) || outbox.is_closed() {
                return;
            }
            let from = (n as usize).wrapping_mul(N) % pcm.len();
            let frame: Vec<i16> = pcm[from..].iter().chain(&pcm).take(N).copied().collect();
            let packet = match encoder.as_mut().and_then(|e| e.encode(&frame)) {
                Some(d) => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_OPUS | AUDIO_FLAG_STREAM], &d]),
                None => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_PCM | AUDIO_FLAG_STREAM], &frame.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>()]),
            };
            outbox.push(Lane::Control, packet);
        }
    });
}

fn start_stream(outbox: Arc<Outbox>, caps: &Capabilities, video: &TestVideo) -> Result<TestStream, String> {
    let (w, h) = video.size();
    let (fps, kbps) = (video.fps, video.kbps);
    let q = Quality { height: h, fps, kbps, encoder: std::env::var("HEARTH_TEST_ENCODER").unwrap_or_else(|_| "auto".into()) };
    let shrinking = video.gameplay && h < crate::clip::HEIGHT;
    let kind = media::pick_encoder(&q, caps, shrinking).ok_or("no video encoder")?;
    let mut child = if video.gameplay {
        let mut clip = crate::clip::Clip::open(&crate::clip::path())?;
        let mut child = media::spawn_test_clip(&kind, &q, (w, h)).map_err(|e| e.to_string())?;
        let input = child.stdin.take().ok_or("no input")?;
        // Ends when the program does.
        std::thread::spawn(move || clip.play(input, u64::MAX));
        child
    } else {
        media::spawn_test_pattern(&kind, &q, (w, h), "smpte").map_err(|e| e.to_string())?
    };
    let out = child.stdout.take().ok_or("no output")?;
    let sound = match (video.sound, video.gameplay) {
        (false, _) => None,
        (true, false) => Some(tune()),
        (true, true) => media::decode_sound(&crate::clip::sound_path(), None).ok(),
    };
    outbox.send(&C2S::StartStream {
        info: StreamInfo { width: w, height: h, fps, kbps, encoder: kind_id(&kind).into(), audio: sound.is_some() },
    });
    let stop = Arc::new(AtomicBool::new(false));
    let (first, wait) = std::sync::mpsc::channel();
    if let Some(pcm) = sound {
        send_sound(outbox.clone(), pcm, stop.clone(), wait);
    }
    send_pictures(out, outbox, KIND_VIDEO, move || _ = first.send(()));
    Ok(TestStream { child, stop })
}

fn send_pictures(mut out: std::process::ChildStdout, outbox: Arc<Outbox>, kind: u8, each: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let mut chunker = NalChunker::default();
        let mut buf = vec![0u8; 128 * 1024];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            chunker.feed(&buf[..n], &mut |key, data| {
                each();
                let flags = if key { VIDEO_FLAG_KEY } else { 0 };
                outbox.push(Lane::Video, encode_packet(kind, &[&[flags], &data]));
            });
        }
    });
}

/// A made-up camera: a moving ball.
fn start_camera(outbox: Arc<Outbox>, caps: &Capabilities) -> Result<TestStream, String> {
    let q = Quality { height: 360, fps: 30, kbps: 800, encoder: "auto".into() };
    let kind = media::pick_encoder(&q, caps, false).ok_or("no video encoder")?;
    let mut child = media::spawn_test_pattern(&kind, &q, (640, 360), "ball").map_err(|e| e.to_string())?;
    let out = child.stdout.take().ok_or("no output")?;
    outbox.send(&C2S::StartCamera { info: StreamInfo { width: 640, height: 360, fps: 30, kbps: 800, encoder: kind_id(&kind).into(), audio: false } });
    send_pictures(out, outbox, KIND_CAMERA, || {});
    Ok(TestStream { child, stop: Arc::default() })
}

fn kind_id(k: &EncoderKind) -> &'static str {
    k.id()
}

fn run(
    addr: &str,
    password: &str,
    channel: Option<u32>,
    stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    status: Arc<Mutex<String>>,
    screen: Arc<Mutex<Screen>>,
    ctx: egui::Context,
) -> Result<(), String> {
    let stream = crate::mesh::dial(addr, Duration::from_secs(6))?;
    stream.set_nodelay(true).ok();
    *socket.lock().unwrap() = stream.try_clone().ok();
    let outbox = Arc::new(Outbox::default());
    {
        let ob = outbox.clone();
        let w = stream.try_clone().map_err(|e| e.to_string())?;
        std::thread::spawn(move || ob.run_writer(&w));
    }
    outbox.send(&C2S::Hello {
        profile: Profile { name: BOT_NAME.into(), avatar: None, status: "Repeats what you say".into(), color: Some([0x4d, 0xb6, 0xb0]), ..Default::default() },
        password: password.to_string(),
        version: PROTOCOL_VERSION,
        account: String::new(),
        device: "test person".into(),
        contact: None,
        local_key: String::new(),
        helper: false,
    });

    // Repeat voice one second later.
    let echo: Arc<Mutex<VecDeque<(Instant, Vec<u8>)>>> = Arc::new(Mutex::new(VecDeque::new()));
    {
        let (echo, ob, stop) = (echo.clone(), outbox.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) && !ob.is_closed() {
                let due = {
                    let mut q = echo.lock().unwrap();
                    let mut out = Vec::new();
                    while q.front().map_or(false, |(t, _)| *t <= Instant::now()) {
                        out.push(q.pop_front().unwrap().1);
                    }
                    out
                };
                for body in due {
                    ob.push(Lane::Control, encode_packet(KIND_AUDIO, &[&body]));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
    }

    while media::capabilities().is_none() {
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut reader = BufReader::new(stream);
    let mut me = 0u32;
    let mut my_call: Option<u32> = None;
    let mut hear_decoder: Option<Option<crate::opus::Decoder>> = None;
    if std::env::var_os("HEARTH_TEST_HEAR").is_some() {
        println!("test person listening");
    }
    let (mut heard_frames, mut heard_peak) = (0u64, -100.0f32);
    let mut voice: Vec<u32> = Vec::new();
    // Music players aren't repeated, that would be a round nobody asked for.
    let mut players: Vec<u32> = Vec::new();
    let (mut last_heard, mut longest) = (Instant::now(), Duration::ZERO);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let (kind, body) = match read_packet(&mut reader) {
            Ok(p) => p,
            Err(_) => break,
        };
        match kind {
            KIND_AUDIO if body.len() > 5 => {
                let codec = body[4];
                if codec & AUDIO_FLAG_STREAM == 0 {
                    let from = u32::from_be_bytes(body[..4].try_into().unwrap());
                    if !players.contains(&from) {
                        echo.lock().unwrap().push_back((Instant::now() + ECHO_DELAY, body[4..].to_vec()));
                    }
                    // Report what's heard (for checking voice and the soundboard end to end).
                    if std::env::var_os("HEARTH_TEST_HEAR").is_some() {
                        let data = &body[5..];
                        let pcm = match codec & !AUDIO_FLAG_STREAM {
                            AUDIO_CODEC_OPUS => hear_decoder.get_or_insert_with(|| crate::opus::Decoder::new()).as_mut().and_then(|d| d.decode(data)),
                            _ => Some(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()),
                        };
                        if heard_frames == 0 {
                            println!("first voice packet: codec {codec}, {} bytes", data.len());
                        }
                        if let Some(pcm) = pcm {
                            heard_frames += 1;
                            longest = longest.max(last_heard.elapsed());
                            last_heard = Instant::now();
                            heard_peak = heard_peak.max(crate::audio::rms_db(&pcm));
                            if heard_frames % 50 == 0 {
                                println!("heard {heard_frames} voice frames, loudest {heard_peak:.1} dBFS, longest wait {} ms", longest.as_millis());
                                longest = Duration::ZERO;
                                heard_peak = -100.0;
                            }
                        }
                    }
                }
            }
            KIND_JSON => {
                let Ok(msg) = serde_json::from_slice::<S2C>(&body) else { continue };
                match msg {
                    S2C::Rejected { reason } => return Err(reason),
                    S2C::Welcome { you, channels, members, .. } => {
                        me = you;
                        players = members.iter().filter(|m| m.device == crate::music::DEVICE).map(|m| m.id).collect();
                        {
                            let mut s = screen.lock().unwrap();
                            s.outbox = Some(outbox.clone());
                            s.me = you;
                        }
                        voice = channels.iter().filter(|c| c.kind == ChannelKind::Voice).map(|c| c.id).collect();
                        // Join whichever call someone is in, else the first voice channel.
                        let target = channel.or_else(|| members.iter().find_map(|m| m.call)).or(voice.first().copied());
                        if let Some(ch) = target {
                            outbox.send(&C2S::JoinCall { channel: ch });
                            my_call = Some(ch);
                            outbox.send(&C2S::Send {
                                channel: ch,
                                text: "Hi! I'm a test person. Talk in this call and I'll repeat you one second later, so you can hear your microphone come back through the server. Type \"stream\" here to see a test stream, \"stop\" to end it.".into(),
                                emojis: Vec::new(),
                                sticker: None,
                            });
                        }
                        *status.lock().unwrap() = "In the call, repeating what it hears".into();
                        // Automated checks: with a camera, and with HEARTH_TEST_STREAM set, stream right away.
                        if std::env::var_os("HEARTH_TEST_BOT_CAMERA").is_some() {
                            let _ = screen.lock().unwrap().set_camera(true);
                        }
                        if std::env::var_os("HEARTH_TEST_STREAM").is_some() {
                            *status.lock().unwrap() = match screen.lock().unwrap().start() {
                                Ok(()) => "In the call, streaming a test picture".into(),
                                Err(e) => format!("couldn't start the test stream: {e}"),
                            };
                        }
                        ctx.request_repaint();
                    }
                    S2C::MemberUpdated { member } | S2C::MemberJoined { member } => {
                        if member.device == crate::music::DEVICE && !players.contains(&member.id) {
                            players.push(member.id);
                        }
                        // Follow people into their call.
                        if channel.is_none() && member.id != me && member.device != "test person" {
                            if let Some(c) = member.call {
                                if my_call != Some(c) {
                                    outbox.send(&C2S::JoinCall { channel: c });
                                    my_call = Some(c);
                                }
                            }
                        }
                    }
                    S2C::Message { msg } if msg.author != me && channel.is_none_or(|c| c == msg.channel) => {
                        let t = msg.text.to_lowercase();
                        let mut screen = screen.lock().unwrap();
                        if t.contains("stop") && screen.is_live() {
                            screen.stop();
                            outbox.send(&C2S::Send { channel: msg.channel, text: "Stopped my test stream.".into(), emojis: Vec::new(), sticker: None });
                        } else if t.contains("stream") && !screen.is_live() {
                            // Anyone may type this, so it never starts the big download: without
                            // the gameplay video it's the test picture.
                            let wanted = screen.video.gameplay;
                            let have = crate::clip::path().is_file();
                            screen.video.gameplay = wanted && have;
                            let text = match screen.start() {
                                Ok(()) if have || !wanted => "I'm sharing my screen now: click my screen icon to watch.".to_string(),
                                Ok(()) => "I'm sharing a test picture now: click my screen icon to watch. For real gameplay, press Test stream at the top.".into(),
                                Err(e) => format!("I couldn't start a test stream: {e}"),
                            };
                            outbox.send(&C2S::Send { channel: msg.channel, text, emojis: Vec::new(), sticker: None });
                            ctx.request_repaint();
                        } else if t.contains("hello") || t.contains("hi ") || t == "hi" {
                            outbox.send(&C2S::Send { channel: msg.channel, text: format!("Hello {}! I can see your messages.", msg.author_name), emojis: Vec::new(), sticker: None });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    {
        let mut s = screen.lock().unwrap();
        (s.stream, s.camera) = (None, None);
    }
    outbox.close();
    let _ = voice;
    Ok(())
}
