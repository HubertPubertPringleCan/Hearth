//! Wire format shared by the host (server), the desktop app and the web app.
//!
//! Desktop: every packet is `[u32 big-endian length][u8 kind][body]`, where length counts the
//! kind byte and the body. The web app speaks the same messages over a WebSocket: JSON as text
//! frames, and `[u8 kind][body]` as binary frames.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

pub const PROTOCOL_VERSION: u32 = 2;
pub const DEFAULT_PORT: u16 = 7777;

pub const KIND_JSON: u8 = 0;
pub const KIND_VIDEO: u8 = 1;
pub const KIND_AUDIO: u8 = 2;
pub const KIND_FILE: u8 = 3;
/// A still picture of a stream (JPEG) for viewers in a web browser.
pub const KIND_VIDEO_JPEG: u8 = 4;

/// Largest packet accepted (guards against garbage on the socket).
pub const MAX_PACKET: usize = 8 * 1024 * 1024;
/// Files travel in slices this big so chat and video keep flowing during transfers.
pub const FILE_CHUNK: usize = 256 * 1024;

/// Video chunk flag: the chunk starts a new group of pictures (SPS/PPS + key frame).
pub const VIDEO_FLAG_KEY: u8 = 1;

/// Audio codec byte (low bits) ...
pub const AUDIO_CODEC_PCM: u8 = 0;
pub const AUDIO_CODEC_OPUS: u8 = 1;
/// 16 kHz mono PCM, used by web browsers.
pub const AUDIO_CODEC_PCM16K: u8 = 2;
/// ... and this high bit marks the sound of a shared screen (not the voice).
pub const AUDIO_FLAG_STREAM: u8 = 0x80;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub encoder: String,
    #[serde(default)]
    pub audio: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub name: String,
    /// A small square PNG, base64-encoded.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub status: String,
    /// Name colour.
    #[serde(default)]
    pub color: Option<[u8; 3]>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Member {
    pub id: u32,
    pub profile: Profile,
    /// Short public form of the account (never the account number itself).
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub device: String,
    /// Voice channel this member is in.
    pub call: Option<u32>,
    pub muted: bool,
    pub deafened: bool,
    pub stream: Option<StreamInfo>,
    pub is_host: bool,
    #[serde(default)]
    pub web: bool,
}

impl Member {
    pub fn name(&self) -> &str {
        &self.profile.name
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ChannelKind {
    #[default]
    Text,
    Voice,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub kind: ChannelKind,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Attachment {
    pub file_id: u64,
    pub name: String,
    pub size: u64,
    pub image: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ChatMessage {
    pub id: u64,
    pub channel: u32,
    pub author: u32,
    pub author_name: String,
    #[serde(default)]
    pub account: String,
    pub time: u64,
    pub text: String,
    pub attachment: Option<Attachment>,
}

/// Settings of a server that its admins can change while it runs.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ServerSettings {
    pub name: String,
    pub max_upload_mb: u64,
    pub has_password: bool,
    pub port: u16,
}

/// App -> host.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type")]
pub enum C2S {
    Hello {
        profile: Profile,
        password: String,
        version: u32,
        #[serde(default)]
        account: String,
        #[serde(default)]
        device: String,
    },
    Send { channel: u32, text: String },
    UploadBegin { upload_id: u64, channel: u32, text: String, name: String, size: u64 },
    FetchFile { file_id: u64, request_id: u64 },
    JoinCall { channel: u32 },
    LeaveCall,
    VoiceState { muted: bool, deafened: bool },
    StartStream { info: StreamInfo },
    StopStream,
    Watch { user: u32 },
    Unwatch { user: u32 },
    UpdateProfile { profile: Profile },
    // Admin only.
    CreateChannel { name: String, kind: ChannelKind },
    RenameChannel { id: u32, name: String },
    DeleteChannel { id: u32 },
    UpdateServer { name: String, max_upload_mb: u64, password: Option<String> },
    Shutdown,
    Ping { t: u64 },
}

/// Host -> app.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type")]
pub enum S2C {
    Welcome {
        you: u32,
        settings: ServerSettings,
        channels: Vec<Channel>,
        members: Vec<Member>,
        history: Vec<ChatMessage>,
        is_admin: bool,
        /// Lets a web browser fetch and send files over plain HTTP.
        #[serde(default)]
        token: String,
    },
    Rejected { reason: String },
    MemberJoined { member: Member },
    MemberLeft { id: u32 },
    MemberUpdated { member: Member },
    Message { msg: ChatMessage },
    Channels { channels: Vec<Channel> },
    Settings { settings: ServerSettings },
    UploadDone { upload_id: u64 },
    UploadFailed { upload_id: u64, reason: String },
    FileBegin { request_id: u64, size: u64 },
    FileMissing { request_id: u64 },
    /// How many web viewers watch your stream (they need still pictures).
    WebViewers { count: u32 },
    Pong { t: u64 },
    Notice { text: String },
}

pub fn encode_packet(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(5 + body);
    out.extend_from_slice(&((body + 1) as u32).to_be_bytes());
    out.push(kind);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

pub fn encode_json<T: Serialize>(msg: &T) -> Vec<u8> {
    let json = serde_json::to_vec(msg).unwrap_or_default();
    encode_packet(KIND_JSON, &[&json])
}

pub fn read_packet(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_PACKET {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad packet length"));
    }
    let mut kind = [0u8; 1];
    r.read_exact(&mut kind)?;
    let mut body = vec![0u8; len - 1];
    r.read_exact(&mut body)?;
    Ok((kind[0], body))
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Random bytes from the system.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b
}

/// A new account number: 16 random digits, like "4821 0937 5512 8846".
pub fn new_account_number() -> String {
    random_bytes::<16>().iter().map(|b| char::from(b'0' + b % 10)).collect()
}

/// Keep only the digits of an account number.
pub fn clean_account_number(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub fn format_account_number(n: &str) -> String {
    n.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Priority lanes of an outgoing connection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Chat, presence and voice: always first.
    Control = 0,
    /// Screen-share video.
    Video = 1,
    /// File transfers: only when nothing else waits.
    Bulk = 2,
}

#[derive(Default)]
struct OutboxInner {
    lanes: [VecDeque<Vec<u8>>; 3],
    bytes: [usize; 3],
    closed: bool,
}

/// Outgoing queue of one connection with three priority lanes. A single writer thread
/// drains it, so a big file never holds up chat, voice or video.
#[derive(Default)]
pub struct Outbox {
    inner: Mutex<OutboxInner>,
    cv: Condvar,
}

/// Closes an outbox when dropped, so a connection that ends any way at all (even before its
/// hello) lets its sender thread finish and the socket close. Without it, every program that
/// only checked the port left a thread and an open socket behind, until the server ran out.
pub struct CloseOnDrop(pub Arc<Outbox>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Outbox {
    pub fn push(&self, lane: Lane, packet: Vec<u8>) {
        let mut g = self.inner.lock().unwrap();
        if g.closed {
            return;
        }
        g.bytes[lane as usize] += packet.len();
        g.lanes[lane as usize].push_back(packet);
        drop(g);
        self.cv.notify_one();
    }

    pub fn send<T: Serialize>(&self, msg: &T) {
        self.push(Lane::Control, encode_json(msg));
    }

    pub fn queued(&self, lane: Lane) -> usize {
        self.inner.lock().unwrap().bytes[lane as usize]
    }

    pub fn close(&self) {
        self.inner.lock().unwrap().closed = true;
        self.cv.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }

    /// Next packet in priority order; None once closed.
    pub fn pop(&self) -> Option<Vec<u8>> {
        let mut g = self.inner.lock().unwrap();
        loop {
            if g.closed {
                return None;
            }
            for lane in 0..3 {
                if let Some(p) = g.lanes[lane].pop_front() {
                    g.bytes[lane] -= p.len();
                    return Some(p);
                }
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    pub fn is_empty(&self) -> bool {
        let g = self.inner.lock().unwrap();
        g.lanes.iter().all(|l| l.is_empty())
    }

    /// Drain the queue into `w` until the outbox closes or writing fails.
    pub fn run_writer(&self, w: impl Write) {
        let mut w = io::BufWriter::with_capacity(256 * 1024, w);
        while let Some(p) = self.pop() {
            if w.write_all(&p).is_err() {
                break;
            }
            if self.is_empty() && w.flush().is_err() {
                break;
            }
        }
        let _ = w.flush();
        self.close();
    }
}
