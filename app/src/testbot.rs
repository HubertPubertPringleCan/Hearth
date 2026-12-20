//! A test person: a pretend member who joins a server so you can try things without anyone
//! else. It follows you into your call and repeats what you say one second later (so you
//! hear your own voice come back through the server), and it can share a moving test picture
//! when someone types "stream" in a chat ("stop" ends it).

use crate::media::{self, Capabilities, EncoderKind, NalChunker, Quality};
use crate::proto::*;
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
}

impl TestPerson {
    pub fn start(addr: &str, password: &str, ctx: egui::Context) -> Self {
        let tp = TestPerson {
            stop: Arc::new(AtomicBool::new(false)),
            socket: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new("Joining…".into())),
            addr: addr.to_string(),
        };
        let (stop, socket, status) = (tp.stop.clone(), tp.socket.clone(), tp.status.clone());
        let (addr, password) = (addr.to_string(), password.to_string());
        std::thread::spawn(move || {
            let result = run(&addr, &password, stop.clone(), socket, status.clone(), ctx.clone());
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
}

impl Drop for TestStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The test stream's size, rate and bitrate: HEARTH_TEST_STREAM="WIDTHxHEIGHT@FPS:KBPS"
/// (default 1280x720@30:3000), for trying high-rate streams like 1920x1080@240:35000.
fn test_stream_settings() -> (u32, u32, u32, u32) {
    let spec = std::env::var("HEARTH_TEST_STREAM").unwrap_or_default();
    let parse = || -> Option<(u32, u32, u32, u32)> {
        let (size, rest) = spec.split_once('@')?;
        let (w, h) = size.split_once('x')?;
        let (fps, kbps) = rest.split_once(':')?;
        Some((w.parse().ok()?, h.parse().ok()?, fps.parse().ok()?, kbps.parse().ok()?))
    };
    parse().unwrap_or((1280, 720, 30, 3000))
}

fn start_stream(outbox: Arc<Outbox>, caps: &Capabilities) -> Result<TestStream, String> {
    let (w, h, fps, kbps) = test_stream_settings();
    let q = Quality { height: h, fps, kbps, encoder: std::env::var("HEARTH_TEST_ENCODER").unwrap_or_else(|_| "auto".into()) };
    let kind = media::pick_encoder(&q, caps).ok_or("no video encoder")?;
    let mut child = media::spawn_test_pattern(&kind, &q, (w, h)).map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().ok_or("no output")?;
    outbox.send(&C2S::StartStream {
        info: StreamInfo { width: w, height: h, fps, kbps, encoder: kind_id(&kind).into(), audio: false },
    });
    std::thread::spawn(move || {
        let mut chunker = NalChunker::default();
        let mut buf = vec![0u8; 128 * 1024];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            chunker.feed(&buf[..n], &mut |key, data| {
                let flags = if key { VIDEO_FLAG_KEY } else { 0 };
                outbox.push(Lane::Video, encode_packet(KIND_VIDEO, &[&[flags], &data]));
            });
        }
    });
    Ok(TestStream { child })
}

fn kind_id(k: &EncoderKind) -> &'static str {
    k.id()
}

fn run(
    addr: &str,
    password: &str,
    stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    status: Arc<Mutex<String>>,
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
        profile: Profile { name: BOT_NAME.into(), avatar: None, status: "Repeats what you say".into(), color: Some([0x4d, 0xb6, 0xb0]) },
        password: password.to_string(),
        version: PROTOCOL_VERSION,
        account: String::new(),
        device: "test person".into(),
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

    let caps = loop {
        if let Some(c) = media::capabilities() {
            break c;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut reader = BufReader::new(stream);
    let mut me = 0u32;
    let mut my_call: Option<u32> = None;
    let mut hear_decoder: Option<Option<crate::opus::Decoder>> = None;
    if std::env::var_os("HEARTH_TEST_HEAR").is_some() {
        println!("test person listening");
    }
    let (mut heard_frames, mut heard_peak) = (0u64, -100.0f32);
    let mut voice: Vec<u32> = Vec::new();
    let mut test_stream: Option<TestStream> = None;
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
                    echo.lock().unwrap().push_back((Instant::now() + ECHO_DELAY, body[4..].to_vec()));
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
                            heard_peak = heard_peak.max(crate::audio::rms_db(&pcm));
                            if heard_frames % 50 == 0 {
                                println!("heard {heard_frames} voice frames, loudest {heard_peak:.1} dBFS");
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
                        voice = channels.iter().filter(|c| c.kind == ChannelKind::Voice).map(|c| c.id).collect();
                        // Join whichever call someone is in, else the first voice channel.
                        let target = members.iter().find_map(|m| m.call).or(voice.first().copied());
                        if let Some(ch) = target {
                            outbox.send(&C2S::JoinCall { channel: ch });
                            my_call = Some(ch);
                            outbox.send(&C2S::Send {
                                channel: ch,
                                text: "Hi! I'm a test person. Talk in this call and I'll repeat you one second later, so you can hear your microphone come back through the server. Type \"stream\" here to see a test stream, \"stop\" to end it.".into(),
                            });
                        }
                        *status.lock().unwrap() = "In the call, repeating what it hears".into();
                        // Automated checks: with HEARTH_TEST_STREAM set, stream right away.
                        if std::env::var_os("HEARTH_TEST_STREAM").is_some() && test_stream.is_none() {
                            match start_stream(outbox.clone(), &caps) {
                                Ok(s) => {
                                    test_stream = Some(s);
                                    *status.lock().unwrap() = "In the call, streaming a test picture".into();
                                }
                                Err(e) => *status.lock().unwrap() = format!("couldn't start the test stream: {e}"),
                            }
                        }
                        ctx.request_repaint();
                    }
                    S2C::MemberUpdated { member } | S2C::MemberJoined { member } => {
                        // Follow people into their call.
                        if member.id != me && member.device != "test person" {
                            if let Some(c) = member.call {
                                if my_call != Some(c) {
                                    outbox.send(&C2S::JoinCall { channel: c });
                                    my_call = Some(c);
                                }
                            }
                        }
                    }
                    S2C::Message { msg } if msg.author != me => {
                        let t = msg.text.to_lowercase();
                        if t.contains("stop") && test_stream.is_some() {
                            test_stream = None;
                            outbox.send(&C2S::StopStream);
                            outbox.send(&C2S::Send { channel: msg.channel, text: "Stopped my test stream.".into() });
                        } else if t.contains("stream") && test_stream.is_none() {
                            match start_stream(outbox.clone(), &caps) {
                                Ok(s) => {
                                    test_stream = Some(s);
                                    outbox.send(&C2S::Send {
                                        channel: msg.channel,
                                        text: "I'm sharing a test picture now: click my screen icon to watch.".into(),
                                    });
                                }
                                Err(e) => outbox.send(&C2S::Send { channel: msg.channel, text: format!("I couldn't start a test stream: {e}") }),
                            }
                        } else if t.contains("hello") || t.contains("hi ") || t == "hi" {
                            outbox.send(&C2S::Send { channel: msg.channel, text: format!("Hello {}! I can see your messages.", msg.author_name) });
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    drop(test_stream);
    outbox.close();
    let _ = voice;
    Ok(())
}
