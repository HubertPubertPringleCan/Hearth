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
/// Someone's camera, for the others in their call. Laid out like KIND_VIDEO.
pub const KIND_CAMERA: u8 = 5;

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
    /// A longer description, shown on the profile page.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// How the profile page looks.
    #[serde(default, skip_serializing_if = "Look::is_plain")]
    pub look: Look,
}

/// Longest name, status and description, in characters.
pub const MAX_NAME: usize = 32;
pub const MAX_STATUS: usize = 80;
pub const MAX_ABOUT: usize = 1000;

impl Profile {
    /// What a server or another person accepts: sizes within limits, no control characters.
    pub fn clean(&mut self) {
        self.name = self.name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
        self.status = self.status.chars().filter(|c| !c.is_control()).take(MAX_STATUS).collect();
        self.about = self.about.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_ABOUT).collect();
        if self.avatar.as_ref().is_some_and(|a| a.len() > MAX_AVATAR) {
            self.avatar = None;
        }
        self.look.clean();
    }
}

/// Largest avatar picture accepted (base64 text).
pub const MAX_AVATAR: usize = 96 * 1024;

/// How a profile page or a whole server looks. Everything is optional: nothing set is Hearth's
/// own look.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Look {
    /// The colour the page is made of; the other surfaces and the text follow from it.
    pub base: Option<[u8; 3]>,
    /// Buttons, links and selections.
    pub accent: Option<[u8; 3]>,
    /// Background running from one colour to another (top left to bottom right).
    pub gradient: Option<[[u8; 3]; 2]>,
    /// Background picture (see `pictures`), used instead of the gradient.
    pub picture: Option<String>,
    /// How much of the page colour lies over the background, in percent.
    pub dim: u8,
    /// What moves over the background ("snow", "embers"…). Names an older Hearth doesn't know
    /// are simply not drawn.
    pub effect: String,
    pub effect_color: Option<[u8; 3]>,
    /// How much of it, in percent.
    pub amount: u8,
}

impl Default for Look {
    fn default() -> Self {
        Look { base: None, accent: None, gradient: None, picture: None, dim: 45, effect: String::new(), effect_color: None, amount: 50 }
    }
}

impl Look {
    pub fn is_plain(&self) -> bool {
        *self == Look::default()
    }

    /// Whether something is drawn behind the page.
    pub fn has_background(&self) -> bool {
        self.gradient.is_some() || self.picture.is_some()
    }

    pub fn clean(&mut self) {
        self.dim = self.dim.min(100);
        self.amount = self.amount.min(100);
        if self.effect.len() > 24 {
            self.effect.clear();
        }
        if self.picture.as_ref().is_some_and(|p| !crate::pictures::valid_id(p)) {
            self.picture = None;
        }
    }
}

/// A custom emoji or sticker in a message: what it's called and which picture it is.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct EmojiRef {
    pub name: String,
    pub id: String,
}

/// A custom emoji or sticker in a collection (your own, or a server's).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CustomEmoji {
    pub name: String,
    pub id: String,
    #[serde(default)]
    pub sticker: bool,
    /// Who added it to the server (short public account, and name).
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub by_name: String,
}

impl CustomEmoji {
    pub fn to_ref(&self) -> EmojiRef {
        EmojiRef { name: self.name.clone(), id: self.id.clone() }
    }
}

/// Emoji names are typed between colons: letters, digits and underscores, 2 to 32 of them.
pub fn clean_emoji_name(name: &str) -> String {
    let n: String = name
        .trim()
        .trim_matches(':')
        .to_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '-' { '_' } else { c })
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(32)
        .collect();
    if n.chars().count() < 2 {
        String::new()
    } else {
        n
    }
}

/// Every `:name:` in a text, as (start, end, name) in bytes, colons included in the range.
pub fn emoji_names(text: &str) -> Vec<(usize, usize, &str)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b':' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_lowercase() || b[j].is_ascii_digit() || b[j] == b'_') {
                j += 1;
            }
            if j < b.len() && b[j] == b':' && (2..=32).contains(&(j - i - 1)) {
                out.push((i, j + 1, &text[i + 1..j]));
                i = j + 1;
                continue;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

/// Where someone's Hearth can be reached directly for private messages, and the key that proves
/// it's them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Contact {
    /// Public key (hex).
    pub key: String,
    /// Addresses on the private networks this Hearth is on.
    #[serde(default)]
    pub addrs: Vec<String>,
}

impl Contact {
    pub fn clean(mut self) -> Option<Contact> {
        self.addrs.retain(|a| a.len() <= 80);
        self.addrs.truncate(8);
        (self.key.len() == 64 && self.key.bytes().all(|b| b.is_ascii_hexdigit())).then_some(self)
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<StreamInfo>,
    pub is_host: bool,
    #[serde(default)]
    pub web: bool,
    /// How to message them privately (missing for web browsers and older versions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<Contact>,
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
    /// The custom emojis the text names, so they show everywhere and stay after being removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emojis: Vec<EmojiRef>,
    /// A sticker instead of text (the text then only names it, for older versions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<EmojiRef>,
}

/// Settings of a server that its admins can change while it runs.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ServerSettings {
    pub name: String,
    pub max_upload_mb: u64,
    pub has_password: bool,
    pub port: u16,
    #[serde(default)]
    pub look: Look,
    /// The server's picture in the server list.
    #[serde(default)]
    pub icon: Option<String>,
    /// The server knows looks, pictures, custom emojis and private messages (0: it doesn't).
    #[serde(default)]
    pub features: u32,
}

/// 2: the server has a guest list (see `guests`). 3: it knows helpers, and tells who watches. 4: cameras.
pub const FEATURES: u32 = 4;

/// The guest list as an admin sees it. Others only see themselves.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Guests {
    pub people: Vec<Guest>,
    pub codes: Vec<OpenCode>,
    /// New people wait for an admin's yes.
    pub approve: bool,
    /// The address typed in by an admin, and all the server knows of.
    pub address: String,
    pub addrs: Vec<String>,
    /// Whether people can come in from the internet at all (the host's setting).
    pub internet: bool,
    /// What asking the router to open the port led to ("off" when it isn't asked).
    pub router: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Guest {
    pub account: String,
    pub profile: Profile,
    pub admin: bool,
    /// Taken off the list (only shown while the number stays shut out).
    pub removed: bool,
    pub online: bool,
    /// This is you.
    pub me: bool,
    pub devices: Vec<GuestDevice>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct GuestDevice {
    pub key: String,
    pub name: String,
    pub added: u64,
    pub last: u64,
    pub waiting: bool,
    /// Who the code they came with was made for.
    pub code: String,
    pub online: bool,
    /// The device this was asked from.
    pub this: bool,
}

/// A code nobody has used yet.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct OpenCode {
    pub id: String,
    pub label: String,
    /// When it was made (0: a server before 1.0.8 doesn't say).
    pub made: u64,
    pub until: u64,
    pub admin: bool,
    /// For one more device of this account.
    pub account: Option<String>,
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
        #[serde(default)]
        contact: Option<Contact>,
        /// Proof of being on the host's own computer: what's in the server's `local.key`.
        #[serde(default)]
        local_key: String,
        /// The music player someone summoned, coming in with their key: a member of its own, that
        /// doesn't change their profile and can't manage anything.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        helper: bool,
    },
    Send {
        channel: u32,
        text: String,
        #[serde(default)]
        emojis: Vec<EmojiRef>,
        #[serde(default)]
        sticker: Option<EmojiRef>,
    },
    UploadBegin {
        upload_id: u64,
        channel: u32,
        text: String,
        name: String,
        size: u64,
        #[serde(default)]
        emojis: Vec<EmojiRef>,
    },
    FetchFile { file_id: u64, request_id: u64 },
    JoinCall { channel: u32 },
    LeaveCall,
    VoiceState { muted: bool, deafened: bool },
    StartStream { info: StreamInfo },
    StopStream,
    Watch { user: u32 },
    Unwatch { user: u32 },
    StartCamera { info: StreamInfo },
    StopCamera,
    /// Whose cameras I want to see from now on (only people in my call).
    Cameras { users: Vec<u32> },
    UpdateProfile { profile: Profile },
    UpdateContact { contact: Contact },
    AddEmoji { emoji: CustomEmoji },
    RemoveEmoji { id: String },
    GetPicture { id: String },
    /// A piece of a picture the host asked for (base64), from byte `at` of `size`.
    PicturePart { id: String, at: u32, size: u32, data: String },
    /// Pass something on to another member as it is (private messages, which the host can't read).
    Relay { to: u32, data: String },
    // Admin only.
    SetLook { look: Look, icon: Option<String> },
    CreateChannel { name: String, kind: ChannelKind },
    RenameChannel { id: u32, name: String },
    DeleteChannel { id: u32 },
    UpdateServer { name: String, max_upload_mb: u64, password: Option<String> },
    /// Someone new may come in with the code this makes.
    MakeCode { admin: bool, hours: u32, label: String },
    /// One more device for an account: one's own (`account` None), or as an admin anybody's.
    MakeDeviceCode { account: Option<String> },
    /// A code without a pass, for people already on the list: it only tells where the server is now.
    MakeAddressCode,
    CancelCode { id: String },
    /// Let in someone who waits (by device key), or turn them away.
    Approve { key: String, yes: bool },
    /// Take someone off the guest list. They're out at once.
    RemovePerson { account: String },
    SetAdmin { account: String, admin: bool },
    SetDoor { approve: bool, address: String },
    Shutdown,
    // Anyone, for their own account; admins for all.
    /// Ask for the guest list, and to be told when it changes.
    GetGuests,
    RemoveDevice { key: String },
    /// Make a code, asked by a program on the same computer (`key` is the server's `local.key`).
    HostCode { key: String, admin: bool, hours: u32, label: String },
    /// Stop the host, asked by the app on the same computer (`key` is the server's `local.key`).
    /// (`updating`: it comes right back.)
    StopHost {
        key: String,
        #[serde(default)]
        updating: bool,
    },
    /// What `keeper` needs to know before it restarts the host (`key` is its `local.key`).
    HostState { key: String },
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
        #[serde(default)]
        emojis: Vec<CustomEmoji>,
    },
    Emojis { emojis: Vec<CustomEmoji> },
    /// The host doesn't have this picture yet: whoever has it, please send it.
    NeedPicture { id: String },
    PicturePart { id: String, at: u32, size: u32, data: String },
    Relay { from: u32, data: String },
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
    /// Someone began or stopped watching `stream` (told to whoever streams and who else watches).
    Viewer { stream: u32, user: u32, joined: bool },
    /// How many web viewers watch your stream (they need still pictures).
    WebViewers { count: u32 },
    Pong { t: u64 },
    Guests { guests: Guests },
    /// A new code, for `label`. It's shown this once. (`until` 0: an address code.)
    Code { code: String, until: u64, label: String },
    CodeFailed { reason: String },
    /// The host's version, and how many people are in calls.
    HostState {
        version: String,
        in_call: u32,
        /// It runs in its box (see `hosting`).
        #[serde(default)]
        locked: bool,
    },
    /// On the guest list, but an admin has to say yes first.
    Waiting,
    /// Every address this server can be reached at.
    Addresses { addrs: Vec<String> },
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

/// The most that may wait for one connection: chat and voice, and everything together. Whoever is
/// this far behind isn't reading, and is hung up on instead of filling the memory.
const MAX_WAITING: usize = 32 * 1024 * 1024;
const MAX_WAITING_ALL: usize = 128 * 1024 * 1024;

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
        if g.bytes[Lane::Control as usize] > MAX_WAITING || g.bytes.iter().sum::<usize>() > MAX_WAITING_ALL {
            *g = OutboxInner { closed: true, ..Default::default() };
        }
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

    /// Drop everything that hasn't been sent.
    pub fn clear(&self) {
        let mut g = self.inner.lock().unwrap();
        g.lanes = Default::default();
        g.bytes = Default::default();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_emoji_names_in_text() {
        let names = |t: &str| emoji_names(t).into_iter().map(|e| e.2.to_string()).collect::<Vec<_>>();
        assert_eq!(names("hi :party_cat: and :ok:!"), ["party_cat", "ok"]);
        assert_eq!(names(":a: 10:30:45 http://x:8080/ ::: :Nope:"), ["30"]);
        assert_eq!(names(":one::two:"), ["one", "two"]);
        assert_eq!(names("é :ça: :fin"), Vec::<String>::new());
        assert_eq!(clean_emoji_name(" :Party Cat!: "), "party_cat");
        assert_eq!(clean_emoji_name("x"), "");
    }

    #[test]
    fn messages_from_older_versions_still_work() {
        let m: C2S = serde_json::from_str(r#"{"type":"Send","channel":1,"text":"hi"}"#).unwrap();
        assert!(matches!(m, C2S::Send { sticker: None, .. }));
        let h: C2S = serde_json::from_str(r#"{"type":"Hello","profile":{"name":"Sam"},"password":"","version":2}"#).unwrap();
        assert!(matches!(h, C2S::Hello { contact: None, ref profile, .. } if profile.look.is_plain()));
        // And the other way round: nothing new is sent when nothing new is used.
        let p = serde_json::to_string(&Profile { name: "Sam".into(), ..Default::default() }).unwrap();
        assert!(!p.contains("look") && !p.contains("about"));
    }

    #[test]
    fn profiles_are_kept_within_limits() {
        let mut p = Profile { name: "  🔥Sam🧭\u{7}  ".into(), about: "a\nb\u{1}".repeat(900), ..Default::default() };
        p.look.picture = Some("../../etc/passwd".into());
        p.look.dim = 250;
        p.clean();
        assert_eq!((p.name.as_str(), p.about.chars().count(), p.look.picture, p.look.dim), ("🔥Sam🧭", MAX_ABOUT, None, 100));
    }

    #[test]
    fn whoever_never_reads_is_hung_up_on() {
        let o = Outbox::default();
        for _ in 0..100 {
            o.push(Lane::Control, vec![0; 1024 * 1024]);
        }
        assert!(o.is_closed() && o.queued(Lane::Control) == 0);
    }
}
