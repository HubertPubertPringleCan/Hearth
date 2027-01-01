//! The app's connection to a host: keeps the member list, chat and transfers up to date and
//! hands video and voice to the decoders.

use crate::audio::AudioEngine;
use crate::media::VideoDecoder;
use crate::proto::*;
use egui::ColorImage;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Images up to this size are fetched automatically to show in the chat.
pub const AUTO_PREVIEW_BYTES: u64 = 25 * 1024 * 1024;
/// Chat thumbnails fit in this box.
pub const THUMB_MAX: u32 = 480;
/// Upload data queued before the reader waits.
const UPLOAD_BACKLOG_LIMIT: usize = 4 * 1024 * 1024;
/// How a refusal by the host starts (trying again by itself wouldn't help).
pub const REJECTED: &str = "The host said no: ";

#[derive(Clone, PartialEq, Debug)]
pub enum ConnStatus {
    Connecting,
    Connected,
    Failed(String),
}

pub enum FileState {
    Loading { received: u64, size: u64 },
    Image { thumb: Arc<ColorImage>, full: Arc<ColorImage> },
    Saved(PathBuf),
    Failed(String),
}

pub struct UploadState {
    pub name: String,
    pub size: u64,
    pub sent: u64,
    pub failed: Option<String>,
}

enum Sink {
    Memory(Vec<u8>),
    Disk(File, PathBuf),
}

struct Download {
    file_id: u64,
    size: u64,
    received: u64,
    sink: Sink,
}

pub struct Shared {
    pub status: ConnStatus,
    pub me: u32,
    pub server_name: String,
    pub settings: ServerSettings,
    pub channels: Vec<Channel>,
    pub members: BTreeMap<u32, Member>,
    pub messages: HashMap<u32, Vec<ChatMessage>>,
    pub max_upload: u64,
    pub is_admin: bool,
    pub unread: HashMap<u32, u32>,
    pub notices: VecDeque<(String, Instant)>,
    pub uploads: BTreeMap<u64, UploadState>,
    pub files: HashMap<u64, FileState>,
    pub ping_ms: Option<u64>,
    pub current_channel: u32,
    /// New messages from others, for notifications.
    pub incoming: Vec<ChatMessage>,
    /// This server's custom emojis and stickers.
    pub emojis: Vec<CustomEmoji>,
    /// On the guest list, but an admin has to let me in first.
    pub waiting: bool,
    /// The guest list, once asked for with `GetGuests`.
    pub guests: Option<Guests>,
    /// The code asked for last: itself, until when it's good, and who it's for. Or why there's none.
    pub new_code: Option<Result<(String, u64, String), String>>,
    /// Where the server says it can be reached.
    pub addrs: Vec<String>,
    /// The music player here: its member number, what it last said, and when.
    pub music: Option<(u32, crate::music::State, Instant)>,
    /// People who began (true) or stopped watching a stream, for the sounds.
    pub viewers: Vec<(u32, bool)>,
    /// Not on screen: every new message counts as unread.
    hidden: bool,
    downloads: HashMap<u64, Download>,
}

impl Shared {
    pub fn notice(&mut self, text: impl Into<String>) {
        self.notices.push_back((text.into(), Instant::now()));
        while self.notices.len() > 4 {
            self.notices.pop_front();
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub addr: String,
    pub outbox: Arc<Outbox>,
    pub shared: Arc<Mutex<Shared>>,
    pub video: Arc<Mutex<HashMap<u32, VideoDecoder>>>,
    /// The cameras of the others in my call.
    pub cameras: Arc<Mutex<HashMap<u32, VideoDecoder>>>,
    /// The ones the server was asked for.
    pub asked_cameras: Arc<Mutex<Vec<u32>>>,
    pub audio: Arc<Mutex<Option<AudioEngine>>>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    next_id: Arc<AtomicU64>,
    ctx: egui::Context,
    /// Web viewers of my stream (they get still pictures).
    pub web_viewers: Arc<std::sync::atomic::AtomicU32>,
    /// Pictures asked for here, and what has arrived of them.
    pictures: Arc<Mutex<HashMap<String, (Instant, crate::pictures::Incoming)>>>,
}

impl Client {
    /// A client that isn't connected to anything (yet).
    pub fn idle(addr: &str, ctx: egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            status: ConnStatus::Connecting,
            me: 0,
            server_name: addr.to_string(),
            settings: ServerSettings::default(),
            channels: Vec::new(),
            members: BTreeMap::new(),
            messages: HashMap::new(),
            max_upload: 0,
            is_admin: false,
            unread: HashMap::new(),
            notices: VecDeque::new(),
            uploads: BTreeMap::new(),
            files: HashMap::new(),
            ping_ms: None,
            current_channel: 0,
            incoming: Vec::new(),
            emojis: Vec::new(),
            waiting: false,
            guests: None,
            new_code: None,
            addrs: Vec::new(),
            music: None,
            viewers: Vec::new(),
            hidden: false,
            downloads: HashMap::new(),
        }));
        Client {
            addr: addr.trim().to_string(),
            outbox: Arc::new(Outbox::default()),
            shared,
            video: Arc::new(Mutex::new(HashMap::new())),
            cameras: Arc::default(),
            asked_cameras: Arc::default(),
            audio: Arc::new(Mutex::new(None)),
            socket: Arc::new(Mutex::new(None)),
            next_id: Arc::new(AtomicU64::new(1)),
            ctx,
            web_viewers: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            pictures: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Connect to a server: through its door when it has one, else the plain way.
    pub fn connect(addr: &str, door: Option<crate::settings::Door>, profile: Profile, password: &str, account: &str, device: &str, ctx: egui::Context) -> Self {
        let client = Self::idle(addr, ctx);
        let c = client.clone();
        let mut hello = C2S::Hello {
            profile,
            password: password.to_string(),
            version: PROTOCOL_VERSION,
            account: account.to_string(),
            device: device.to_string(),
            contact: crate::dm::my_contact(),
            local_key: String::new(),
            helper: false,
        };
        std::thread::spawn(move || {
            if let C2S::Hello { local_key, .. } = &mut hello {
                if door.is_none() {
                    *local_key = crate::hosting::local_key_for(&c.addr);
                }
            }
            let result = run_connection(&c, door, hello);
            c.outbox.close();
            c.video.lock().unwrap().clear();
            c.cameras.lock().unwrap().clear();
            *c.audio.lock().unwrap() = None;
            let mut s = c.shared.lock().unwrap();
            if let Err(e) = result {
                crate::settings::log_line(&format!("connection to {} paused: {e}", c.addr));
                s.status = ConnStatus::Failed(e);
            } else if s.status != ConnStatus::Connecting {
                s.status = ConnStatus::Failed("The connection to the host was lost.".into());
            }
            drop(s);
            c.ctx.request_repaint();
        });
        client
    }

    /// Whether the server knows looks, custom emojis and private messages.
    pub fn modern(&self) -> bool {
        self.shared.lock().unwrap().settings.features >= 1
    }

    /// Ask for a picture this computer doesn't have (again every now and then, while it's wanted).
    pub fn want_picture(&self, id: &str) {
        let mut p = self.pictures.lock().unwrap();
        if p.get(id).is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(8)) || !crate::pictures::valid_id(id) {
            return;
        }
        p.insert(id.to_string(), (Instant::now(), crate::pictures::Incoming { size: 0, data: Vec::new() }));
        drop(p);
        self.send(&C2S::GetPicture { id: id.to_string() });
    }

    /// Send a picture the other side asked for, if it's on this computer.
    fn send_picture(&self, id: String) {
        if crate::pictures::path(&id).is_none() {
            return;
        }
        let outbox = self.outbox.clone();
        std::thread::spawn(move || {
            let Some(bytes) = crate::pictures::read(&id) else { return };
            for (at, size, data) in crate::pictures::parts(&bytes) {
                outbox.push(Lane::Bulk, encode_json(&C2S::PicturePart { id: id.clone(), at, size, data }));
            }
        });
    }

    fn picture_part(&self, id: &str, at: u32, size: u32, data: &str) {
        let mut p = self.pictures.lock().unwrap();
        let Some((t, inc)) = p.get_mut(id) else { return };
        *t = Instant::now();
        if !inc.add(at, size, data) {
            p.remove(id);
        } else if inc.complete() {
            let Some((_, inc)) = p.remove(id) else { return };
            drop(p);
            crate::pictures::receive(id, &inc.data);
            self.ctx.request_repaint();
        }
    }

    /// Take in one packet from the host.
    pub fn on_packet(&self, kind: u8, body: &[u8]) -> Result<(), String> {
        match kind {
            KIND_JSON => {
                let Ok(msg) = serde_json::from_slice::<S2C>(body) else { return Ok(()) };
                return self.on_message(msg);
            }
            KIND_VIDEO if body.len() >= 5 => {
                let user = u32::from_be_bytes(body[..4].try_into().unwrap());
                let key = body[4] & VIDEO_FLAG_KEY != 0;
                if let Some(d) = self.video.lock().unwrap().get(&user) {
                    d.push(key, &body[5..]);
                }
            }
            KIND_CAMERA if body.len() >= 5 => {
                let user = u32::from_be_bytes(body[..4].try_into().unwrap());
                if let Some(d) = self.cameras.lock().unwrap().get(&user) {
                    d.push(body[4] & VIDEO_FLAG_KEY != 0, &body[5..]);
                }
            }
            KIND_AUDIO if body.len() >= 5 => {
                let user = u32::from_be_bytes(body[..4].try_into().unwrap());
                if let Some(a) = self.audio.lock().unwrap().as_ref() {
                    a.on_audio(user, body[4], &body[5..]);
                }
            }
            KIND_FILE if body.len() >= 8 => {
                let rid = u64::from_be_bytes(body[..8].try_into().unwrap());
                on_file_data(&self.shared, rid, &body[8..], &self.ctx);
            }
            _ => {}
        }
        Ok(())
    }

    pub fn on_message(&self, msg: S2C) -> Result<(), String> {
        match msg {
            S2C::Rejected { reason } => return Err(format!("{REJECTED}{reason}")),
            S2C::WebViewers { count } => self.web_viewers.store(count, Ordering::Relaxed),
            S2C::NeedPicture { id } => self.send_picture(id),
            S2C::PicturePart { id, at, size, data } => self.picture_part(&id, at, size, &data),
            S2C::Relay { from, data } if crate::music::is_note(&data) => {
                let mut s = self.shared.lock().unwrap();
                if s.members.get(&from).is_some_and(|m| m.device == crate::music::DEVICE) {
                    if let Some(state) = crate::music::read_state(&data) {
                        s.music = Some((from, state, Instant::now()));
                        self.ctx.request_repaint();
                    }
                }
            }
            S2C::Relay { from, data } => crate::dm::relayed(self, from, &data),
            msg => {
                // People who can be messaged privately: keep where they are up to date.
                match &msg {
                    S2C::Welcome { members, you, .. } => members.iter().filter(|m| m.id != *you).for_each(|m| crate::dm::seen(self, m)),
                    S2C::MemberJoined { member } | S2C::MemberUpdated { member } => crate::dm::seen(self, member),
                    S2C::MemberLeft { id } => crate::dm::gone(self, *id),
                    _ => {}
                }
                on_message(&self.shared, msg, &self.ctx);
                self.ctx.request_repaint();
            }
        }
        Ok(())
    }

    pub fn send(&self, msg: &C2S) {
        self.outbox.send(msg);
    }

    /// Whether this server is on screen.
    pub fn set_hidden(&self, hidden: bool) {
        let mut s = self.shared.lock().unwrap();
        s.hidden = hidden;
        if !hidden {
            let ch = s.current_channel;
            s.unread.remove(&ch);
        }
    }

    /// A private conversation (see `dm`) rather than a server.
    pub fn is_dm(&self) -> bool {
        self.addr.starts_with(crate::dm::PREFIX)
    }

    pub fn disconnect(&self) {
        // Conversations go on in the background: only what's on screen ends.
        if !self.is_dm() {
            self.outbox.close();
        }
        if let Some(s) = self.socket.lock().unwrap().as_ref() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.video.lock().unwrap().clear();
        self.cameras.lock().unwrap().clear();
        *self.audio.lock().unwrap() = None;
    }

    pub fn status(&self) -> ConnStatus {
        self.shared.lock().unwrap().status.clone()
    }

    /// Fetch a file: images into memory for a preview, others straight to the Downloads folder.
    pub fn fetch(&self, att: &Attachment, to_disk: bool) {
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut s = self.shared.lock().unwrap();
        let sink = if to_disk {
            let path = unique_download_path(&att.name);
            match File::create(&path) {
                Ok(f) => Sink::Disk(f, path),
                Err(e) => {
                    s.files.insert(att.file_id, FileState::Failed(format!("Can't save: {e}")));
                    return;
                }
            }
        } else {
            Sink::Memory(Vec::with_capacity(att.size as usize))
        };
        s.files.insert(att.file_id, FileState::Loading { received: 0, size: att.size });
        s.downloads.insert(request_id, Download { file_id: att.file_id, size: att.size, received: 0, sink });
        drop(s);
        self.send(&C2S::FetchFile { file_id: att.file_id, request_id });
    }

    /// Send a file (with optional text) to a channel.
    pub fn upload(&self, path: PathBuf, channel: u32, text: String, emojis: Vec<EmojiRef>) {
        let upload_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let max = self.shared.lock().unwrap().max_upload;
        {
            let mut s = self.shared.lock().unwrap();
            if max > 0 && size > max {
                s.notice(format!("\"{name}\" is too big: this host accepts files up to {}.", human_size(max)));
                return;
            }
            s.uploads.insert(upload_id, UploadState { name: name.clone(), size, sent: 0, failed: None });
        }
        let (outbox, shared, ctx) = (self.outbox.clone(), self.shared.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let mut f = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    if let Some(u) = shared.lock().unwrap().uploads.get_mut(&upload_id) {
                        u.failed = Some(e.to_string());
                    }
                    return;
                }
            };
            outbox.send(&C2S::UploadBegin { upload_id, channel, text, name, size, emojis });
            let mut buf = vec![0u8; FILE_CHUNK];
            let id = upload_id.to_be_bytes();
            let mut last_paint = Instant::now();
            loop {
                while outbox.queued(Lane::Bulk) > UPLOAD_BACKLOG_LIMIT {
                    if outbox.is_closed() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                let n = match f.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                outbox.push(Lane::Bulk, encode_packet(KIND_FILE, &[&id, &buf[..n]]));
                if let Some(u) = shared.lock().unwrap().uploads.get_mut(&upload_id) {
                    u.sent += n as u64;
                }
                if last_paint.elapsed() > Duration::from_millis(100) {
                    last_paint = Instant::now();
                    ctx.request_repaint();
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn is_speaking(&self, user: u32) -> bool {
        self.audio.lock().unwrap().as_ref().map_or(false, |a| a.is_speaking(user))
    }

    pub fn speaking_level(&self, user: u32) -> f32 {
        self.audio.lock().unwrap().as_ref().map_or(0.0, |a| a.speaking_level(user))
    }
}

pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", b / 1024.0 / 1024.0 / 1024.0)
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} bytes")
    }
}

fn unique_download_path(name: &str) -> PathBuf {
    let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    let clean: String = name.chars().filter(|c| *c != '/' && *c != '\\').collect();
    let p = Path::new(&clean);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut path = dir.join(&clean);
    let mut i = 1;
    while path.exists() {
        path = dir.join(format!("{stem} ({i}){ext}"));
        i += 1;
    }
    path
}

fn decode_image(bytes: &[u8]) -> Result<(Arc<ColorImage>, Arc<ColorImage>), String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let full = img.to_rgba8();
    let (w, h) = full.dimensions();
    let full_ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], full.as_raw());
    let thumb = if w > THUMB_MAX || h > THUMB_MAX {
        img.thumbnail(THUMB_MAX, THUMB_MAX).to_rgba8()
    } else {
        full.clone()
    };
    let (tw, th) = thumb.dimensions();
    let thumb_ci = ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], thumb.as_raw());
    Ok((Arc::new(thumb_ci), Arc::new(full_ci)))
}

/// This device's lasting key, for servers with a guest list.
fn my_identity() -> Result<&'static crate::door::Identity, String> {
    static ME: std::sync::OnceLock<Result<crate::door::Identity, String>> = std::sync::OnceLock::new();
    ME.get_or_init(|| crate::door::Identity::load(&crate::settings::config_dir().join("device.key")).map_err(|e| format!("This device's key can't be used: {e}")))
        .as_ref()
        .map_err(|e| e.clone())
}

pub type Lines = (Box<dyn Read + Send>, Box<dyn std::io::Write + Send>, TcpStream);

fn knock_at(addr: &str, key: &crate::door::Key, pass: Option<&crate::door::Pass>) -> Result<Lines, String> {
    let s = crate::mesh::dial(addr, Duration::from_secs(6))?;
    s.set_nodelay(true).ok();
    let sock = s.try_clone().map_err(|e| e.to_string())?;
    match crate::door::enter(s, my_identity()?, key, pass) {
        Ok((r, w)) => Ok((Box::new(r), Box::new(w), sock)),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Err(format!("Something at {addr} answered, but it couldn't prove that it's this server. Nothing was sent to it.")),
        Err(_) => Err(format!("{addr} hung up without a word. Servers do that when this device isn't on their guest list (any more), when a code was already used or is too old, or when this computer's date is wrong.")),
    }
}

/// Get through a server's door: where it was last time, else at all its addresses at once.
fn through_door(addr: &str, door: &crate::settings::Door) -> Result<Lines, String> {
    static LAST: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
    let key: crate::door::Key = crate::door::unhex(&door.key).ok_or("This server's saved key is damaged. Join again with a new code.")?;
    let pass: Option<crate::door::Pass> = door.pass.as_deref().and_then(crate::door::unhex);
    let mut places = vec![addr.to_string()];
    places.extend(door.addrs.iter().cloned());
    let mut seen = std::collections::HashSet::new();
    places.retain(|p| seen.insert(p.clone()));
    let last = LAST.lock().unwrap().iter().find(|(k, _)| *k == door.key).map(|(_, a)| a.clone());
    if let Some(l) = last.filter(|l| places.contains(l)) {
        match knock_at(&l, &key, pass.as_ref()) {
            Ok(x) => return Ok(x),
            Err(e) if places.len() == 1 => return Err(e),
            Err(_) => places.retain(|p| *p != l),
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for p in places {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let r = knock_at(&p, &key, pass.as_ref());
            let _ = tx.send((p, r));
        });
    }
    drop(tx);
    let mut why: Option<String> = None;
    for (p, r) in rx {
        match r {
            Ok(x) => {
                let mut l = LAST.lock().unwrap();
                l.retain(|(k, _)| *k != door.key);
                l.push((door.key.clone(), p));
                return Ok(x);
            }
            // Someone answering says more than nobody answering.
            Err(e) => {
                if why.as_ref().is_none_or(|w| w.starts_with("Couldn't reach") || w.starts_with("Can't find")) {
                    why = Some(e);
                }
            }
        }
    }
    Err(why.unwrap_or_else(|| "This server has no address.".into()))
}

fn plain_lines(addr: &str) -> Result<Lines, String> {
    let s = crate::mesh::dial(addr, Duration::from_secs(8))?;
    s.set_nodelay(true).ok();
    let copy = || s.try_clone().map_err(|e| e.to_string());
    Ok((Box::new(copy()?), Box::new(copy()?), copy()?))
}

/// A way in for this device's music player: the same as for the app itself.
pub fn helper_lines(addr: &str, door: Option<&crate::settings::Door>) -> Result<Lines, String> {
    match door {
        Some(d) => through_door(addr, &crate::settings::Door { pass: None, ..d.clone() }),
        None => plain_lines(addr),
    }
}

fn run_connection(c: &Client, door: Option<crate::settings::Door>, hello: C2S) -> Result<(), String> {
    // A server known by its key is never talked to any other way.
    let (r, w, stream) = match &door {
        Some(d) => through_door(&c.addr, d)?,
        None => plain_lines(&c.addr)?,
    };
    *c.socket.lock().unwrap() = stream.try_clone().ok();
    // Given up on while still connecting.
    if c.outbox.is_closed() {
        return Ok(());
    }
    {
        let ob = c.outbox.clone();
        std::thread::spawn(move || {
            ob.run_writer(w);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        });
    }
    c.outbox.send(&hello);
    {
        let ob = c.outbox.clone();
        std::thread::spawn(move || {
            while !ob.is_closed() {
                ob.send(&C2S::Ping { t: now_millis() });
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }
    let mut reader = BufReader::with_capacity(512 * 1024, r);
    loop {
        let (kind, body) = match read_packet(&mut reader) {
            Ok(p) => p,
            Err(_) => {
                if c.status() == ConnStatus::Connecting {
                    return Err("The host closed the connection.".into());
                }
                return Ok(());
            }
        };
        c.on_packet(kind, &body)?;
    }
}

fn on_message(shared: &Arc<Mutex<Shared>>, msg: S2C, ctx: &egui::Context) {
    let mut s = shared.lock().unwrap();
    match msg {
        S2C::Waiting => s.waiting = true,
        S2C::Guests { guests } => s.guests = Some(guests),
        S2C::Code { code, until, label } => s.new_code = Some(Ok((code, until, label))),
        S2C::CodeFailed { reason } => s.new_code = Some(Err(reason)),
        // Only for `keeper`.
        S2C::HostState { .. } => {}
        S2C::Addresses { addrs } => s.addrs = addrs.into_iter().filter(|a| crate::guests::clean_address(a).is_some()).take(12).collect(),
        S2C::Welcome { you, settings, channels, members, history, is_admin, emojis, .. } => {
            s.waiting = false;
            s.status = ConnStatus::Connected;
            s.me = you;
            s.server_name = settings.name.clone();
            s.max_upload = settings.max_upload_mb * 1024 * 1024;
            s.settings = settings;
            // Coming back after a break: the same channel as before.
            if !channels.iter().any(|c| c.id == s.current_channel) {
                s.current_channel = channels.iter().find(|c| c.kind == ChannelKind::Text).or(channels.first()).map(|c| c.id).unwrap_or(0);
            }
            s.channels = channels;
            s.members = members.into_iter().map(|m| (m.id, m)).collect();
            s.messages.clear();
            for m in history {
                s.messages.entry(m.channel).or_default().push(m);
            }
            s.is_admin = is_admin;
            s.emojis = emojis;
        }
        S2C::Emojis { emojis } => s.emojis = emojis,
        // Handled before getting here.
        S2C::Rejected { .. } | S2C::NeedPicture { .. } | S2C::PicturePart { .. } | S2C::Relay { .. } => {}
        S2C::MemberJoined { member } | S2C::MemberUpdated { member } => {
            // Being made an admin (or not any more) while connected.
            if member.id == s.me {
                s.is_admin = member.is_host;
            }
            s.members.insert(member.id, member);
        }
        S2C::Viewer { stream, joined, .. } => {
            s.viewers.push((stream, joined));
            let old = s.viewers.len().saturating_sub(8);
            s.viewers.drain(..old);
        }
        S2C::MemberLeft { id } => {
            if s.music.as_ref().is_some_and(|m| m.0 == id) {
                s.music = None;
            }
            if let Some(m) = s.members.remove(&id) {
                let text = format!("{} left", m.name());
                s.notice(text);
            }
        }
        S2C::Message { msg } => {
            if (s.hidden && msg.author != s.me) || (!s.hidden && msg.channel != s.current_channel) {
                *s.unread.entry(msg.channel).or_default() += 1;
            }
            if msg.author != s.me {
                s.incoming.push(msg.clone());
            }
            s.messages.entry(msg.channel).or_default().push(msg);
        }
        S2C::Channels { channels } => {
            if !channels.iter().any(|c| c.id == s.current_channel) {
                s.current_channel = channels.iter().find(|c| c.kind == ChannelKind::Text).map(|c| c.id).unwrap_or(0);
            }
            s.channels = channels;
        }
        S2C::Settings { settings } => {
            s.server_name = settings.name.clone();
            s.max_upload = settings.max_upload_mb * 1024 * 1024;
            s.settings = settings;
        }
        S2C::WebViewers { .. } => {}
        S2C::UploadDone { upload_id } => {
            s.uploads.remove(&upload_id);
        }
        S2C::UploadFailed { upload_id, reason } => {
            if let Some(u) = s.uploads.get_mut(&upload_id) {
                u.failed = Some(reason);
            }
        }
        S2C::FileBegin { request_id, size } => {
            if let Some(d) = s.downloads.get_mut(&request_id) {
                d.size = size;
            }
            if size == 0 {
                let pending = finish_download(&mut s, request_id);
                drop(s);
                decode_later(shared, pending, ctx);
            }
        }
        S2C::FileMissing { request_id } => {
            if let Some(d) = s.downloads.remove(&request_id) {
                s.files.insert(d.file_id, FileState::Failed("The host no longer has this file".into()));
            }
        }
        S2C::Pong { t } => s.ping_ms = Some(now_millis().saturating_sub(t)),
        S2C::Notice { text } => s.notice(text),
    }
}

fn on_file_data(shared: &Arc<Mutex<Shared>>, rid: u64, data: &[u8], ctx: &egui::Context) {
    let mut s = shared.lock().unwrap();
    let Some(d) = s.downloads.get_mut(&rid) else { return };
    d.received += data.len() as u64;
    let ok = match &mut d.sink {
        Sink::Memory(v) => {
            v.extend_from_slice(data);
            true
        }
        Sink::Disk(f, _) => f.write_all(data).is_ok(),
    };
    let (file_id, received, size) = (d.file_id, d.received, d.size);
    if !ok {
        s.downloads.remove(&rid);
        s.files.insert(file_id, FileState::Failed("Couldn't write the file".into()));
        return;
    }
    s.files.insert(file_id, FileState::Loading { received, size });
    if received >= size {
        let pending = finish_download(&mut s, rid);
        drop(s);
        decode_later(shared, pending, ctx);
    }
    ctx.request_repaint();
}

/// Finish a download; returns picture bytes still to be decoded.
fn finish_download(s: &mut Shared, rid: u64) -> Option<(u64, Vec<u8>)> {
    let Some(d) = s.downloads.remove(&rid) else { return None };
    match d.sink {
        Sink::Disk(f, path) => {
            drop(f);
            s.notice(format!("Saved to {}", path.display()));
            s.files.insert(d.file_id, FileState::Saved(path));
            None
        }
        Sink::Memory(bytes) => Some((d.file_id, bytes)),
    }
}

/// Decoding big pictures takes a moment: do it off the connection thread.
fn decode_later(shared: &Arc<Mutex<Shared>>, pending: Option<(u64, Vec<u8>)>, ctx: &egui::Context) {
    let Some((file_id, bytes)) = pending else { return };
    let (shared, ctx) = (shared.clone(), ctx.clone());
    std::thread::spawn(move || {
        let state = match decode_image(&bytes) {
            Ok((thumb, full)) => FileState::Image { thumb, full },
            Err(e) => FileState::Failed(format!("Can't show this picture: {e}")),
        };
        shared.lock().unwrap().files.insert(file_id, state);
        ctx.request_repaint();
    });
}

/// Where everything asked of the desktop runs (screen and file pickers, notifications). They share
/// one connection to it, which only works while the runtime it was first used on does. So there's
/// a single one, for as long as Hearth runs: with one each, the second picker never opened.
pub fn desk() -> Result<&'static tokio::runtime::Runtime, String> {
    static DESK: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> = std::sync::OnceLock::new();
    DESK.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("desktop").enable_all().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| e.clone())
}

/// Ask the desktop's file picker for files (works inside sandboxes too). `parent` is Hearth's
/// window: without it KDE may open the picker behind the window, so it looks like nothing happened.
/// Closing the picker without choosing gives an empty list; a picker that can't open gives the
/// reason, so it can be shown instead of silently doing nothing.
/// What a file picker is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Any files (several).
    Any,
    /// One picture.
    Image,
    /// Sound files (several).
    Audio,
}

pub fn pick_files(title: &str, parent: Option<ashpd::WindowIdentifier>, kind: Pick) -> Result<Vec<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, OpenFileOptions};
    desk()?.block_on(async {
        let proxy = ashpd::desktop::file_chooser::FileChooserProxy::new()
            .await
            .map_err(|e| format!("This desktop has no file picker Hearth can use ({e}). You can drop files on the window instead."))?;
        let mut opts = OpenFileOptions::default().set_multiple(kind != Pick::Image).set_modal(true);
        let pictures = FileFilter::new("Pictures")
            .mimetype("image/png")
            .mimetype("image/jpeg")
            .mimetype("image/gif")
            .mimetype("image/webp")
            .mimetype("image/bmp");
        let sounds = FileFilter::new("Sounds")
            .mimetype("audio/mpeg")
            .mimetype("audio/wav")
            .mimetype("audio/x-wav")
            .mimetype("audio/ogg")
            .mimetype("audio/opus")
            .mimetype("audio/flac")
            .mimetype("audio/mp4")
            .mimetype("audio/aac")
            .mimetype("audio/webm")
            .glob("*.mp3")
            .glob("*.wav")
            .glob("*.ogg")
            .glob("*.opus")
            .glob("*.flac")
            .glob("*.m4a")
            .glob("*.aac");
        opts = match kind {
            Pick::Image => opts.set_filters([pictures]),
            Pick::Audio => opts.set_filters([sounds, FileFilter::new("All files").glob("*")]),
            Pick::Any => opts.set_filters([FileFilter::new("All files").glob("*"), pictures]),
        };
        let req = proxy
            .open_file(parent.as_ref(), title, opts)
            .await
            .map_err(|e| format!("The file picker didn't open: {e}. You can drop files on the window instead."))?;
        match req.response() {
            Ok(f) => Ok(f.uris().iter().filter_map(|u| uri_to_path(u.as_str())).collect()),
            // Closed without choosing anything.
            Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(Vec::new()),
            Err(e) => Err(format!("The file picker failed: {e}")),
        }
    })
}

pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// Overall progress of several transfers, as the original updater computes it (function
/// 0x294fae): each transfer counts once with its done/total share (an empty one counts as
/// done), and the sum is divided by the number of transfers, never by less than 1.
pub fn overall_progress(items: &[(u64, u64)]) -> f32 {
    let sum: f64 = items
        .iter()
        .map(|&(done, total)| if total == 0 { 1.0 } else { (done as f64 / total as f64).clamp(0.0, 1.0) })
        .sum();
    (sum / (items.len() as f64).max(1.0)) as f32
}

/// Check that the server of a code answers and lets this device in, without joining (the code
/// stays unused).
pub fn probe_door(addr: &str, door: &crate::settings::Door) -> Result<String, String> {
    through_door(addr, door).map(|_| "Reached the server, and it's the right one. The connection is encrypted.".into())
}

/// Check that a Hearth server answers at an address, without joining it.
pub fn probe(addr: &str) -> Result<String, String> {
    use std::io::Write;
    let mut s = crate::mesh::dial(addr, Duration::from_secs(5))?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    write!(s, "GET /info HTTP/1.0\r\nHost: {}\r\n\r\n", addr.trim()).map_err(|e| e.to_string())?;
    let mut text = String::new();
    let _ = s.read_to_string(&mut text);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| "Something answered, but it isn't a Hearth server (or it's an older Hearth host).".to_string())?;
    if v["app"] != "hearth" {
        return Err("Something answered, but it isn't a Hearth server.".into());
    }
    let version = v["version"].as_u64().unwrap_or(0);
    let mut msg = format!(
        "Reached \"{}\": {} online{}.",
        v["name"].as_str().unwrap_or("?"),
        v["members"].as_u64().unwrap_or(0),
        if v["password"].as_bool().unwrap_or(false) { ", needs a password" } else { "" }
    );
    if version != PROTOCOL_VERSION as u64 {
        msg.push_str(" It runs a different version of Hearth: update both sides.");
    }
    Ok(msg)
}
