//! The app's connection to a host: keeps the member list, chat and transfers up to date and
//! hands video and voice to the decoders.

use crate::audio::AudioEngine;
use crate::media::VideoDecoder;
use crate::proto::*;
use egui::ColorImage;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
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
    pub audio: Arc<Mutex<Option<AudioEngine>>>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    next_id: Arc<AtomicU64>,
    ctx: egui::Context,
    /// Web viewers of my stream (they get still pictures).
    pub web_viewers: Arc<std::sync::atomic::AtomicU32>,
}

fn resolve(addr: &str) -> Result<std::net::SocketAddr, String> {
    let addr = addr.trim();
    let with_port = if addr.parse::<std::net::SocketAddr>().is_ok() || addr.rsplit_once(':').map_or(false, |(h, p)| !h.contains(':') && p.parse::<u16>().is_ok()) {
        addr.to_string()
    } else if addr.contains(':') && !addr.starts_with('[') {
        format!("[{addr}]:{DEFAULT_PORT}")
    } else {
        format!("{addr}:{DEFAULT_PORT}")
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("Can't find \"{addr}\": {e}"))?
        .next()
        .ok_or_else(|| format!("Can't find \"{addr}\""))
}

impl Client {
    pub fn connect(addr: &str, profile: Profile, password: &str, account: &str, device: &str, ctx: egui::Context) -> Self {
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
            downloads: HashMap::new(),
        }));
        let client = Client {
            addr: addr.trim().to_string(),
            outbox: Arc::new(Outbox::default()),
            shared,
            video: Arc::new(Mutex::new(HashMap::new())),
            audio: Arc::new(Mutex::new(None)),
            socket: Arc::new(Mutex::new(None)),
            next_id: Arc::new(AtomicU64::new(1)),
            ctx,
            web_viewers: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        };
        let hello = C2S::Hello {
            profile,
            password: password.to_string(),
            version: PROTOCOL_VERSION,
            account: account.to_string(),
            device: device.to_string(),
        };
        let a = addr.to_string();
        let wv = client.web_viewers.clone();
        let (outbox, shared, video, audio, socket, ctx) = (
            client.outbox.clone(),
            client.shared.clone(),
            client.video.clone(),
            client.audio.clone(),
            client.socket.clone(),
            client.ctx.clone(),
        );
        std::thread::spawn(move || {
            let result = run_connection(&a, hello, outbox.clone(), shared.clone(), video.clone(), audio.clone(), socket, wv, ctx.clone());
            outbox.close();
            video.lock().unwrap().clear();
            *audio.lock().unwrap() = None;
            let mut s = shared.lock().unwrap();
            if let Err(e) = result {
                crate::settings::log_line(&format!("connection to {a} paused: {e}"));
                s.status = ConnStatus::Failed(e);
            } else if s.status != ConnStatus::Connecting {
                s.status = ConnStatus::Failed("The connection to the host was lost.".into());
            }
            ctx.request_repaint();
        });
        client
    }

    pub fn send(&self, msg: &C2S) {
        self.outbox.send(msg);
    }

    pub fn disconnect(&self) {
        self.outbox.close();
        if let Some(s) = self.socket.lock().unwrap().as_ref() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.video.lock().unwrap().clear();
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
    pub fn upload(&self, path: PathBuf, channel: u32, text: String) {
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
            outbox.send(&C2S::UploadBegin { upload_id, channel, text, name, size });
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

#[allow(clippy::too_many_arguments)]
fn run_connection(
    addr: &str,
    hello: C2S,
    outbox: Arc<Outbox>,
    shared: Arc<Mutex<Shared>>,
    video: Arc<Mutex<HashMap<u32, VideoDecoder>>>,
    audio: Arc<Mutex<Option<AudioEngine>>>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    web_viewers: Arc<std::sync::atomic::AtomicU32>,
    ctx: egui::Context,
) -> Result<(), String> {
    let stream = crate::mesh::dial(addr, Duration::from_secs(8))?;
    stream.set_nodelay(true).ok();
    *socket.lock().unwrap() = stream.try_clone().ok();
    {
        let ob = outbox.clone();
        let w = stream.try_clone().map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            ob.run_writer(&w);
            let _ = w.shutdown(std::net::Shutdown::Both);
        });
    }
    outbox.send(&hello);
    {
        let ob = outbox.clone();
        std::thread::spawn(move || {
            while !ob.is_closed() {
                ob.send(&C2S::Ping { t: now_millis() });
                std::thread::sleep(Duration::from_secs(5));
            }
        });
    }
    let mut reader = BufReader::with_capacity(512 * 1024, stream);
    loop {
        let (kind, body) = match read_packet(&mut reader) {
            Ok(p) => p,
            Err(_) => {
                let s = shared.lock().unwrap();
                if s.status == ConnStatus::Connecting {
                    return Err("The host closed the connection.".into());
                }
                return Ok(());
            }
        };
        match kind {
            KIND_JSON => {
                let Ok(msg) = serde_json::from_slice::<S2C>(&body) else { continue };
                if let S2C::Rejected { reason } = &msg {
                    return Err(format!("The host said no: {reason}"));
                }
                if let S2C::WebViewers { count } = &msg {
                    web_viewers.store(*count, Ordering::Relaxed);
                }
                on_message(&shared, msg, &ctx);
                ctx.request_repaint();
            }
            KIND_VIDEO if body.len() >= 5 => {
                let user = u32::from_be_bytes(body[..4].try_into().unwrap());
                let key = body[4] & VIDEO_FLAG_KEY != 0;
                if let Some(d) = video.lock().unwrap().get(&user) {
                    d.push(key, &body[5..]);
                }
            }
            KIND_AUDIO if body.len() >= 5 => {
                let user = u32::from_be_bytes(body[..4].try_into().unwrap());
                if let Some(a) = audio.lock().unwrap().as_ref() {
                    a.on_audio(user, body[4], &body[5..]);
                }
            }
            KIND_FILE if body.len() >= 8 => {
                let rid = u64::from_be_bytes(body[..8].try_into().unwrap());
                on_file_data(&shared, rid, &body[8..], &ctx);
            }
            _ => {}
        }
    }
}

fn on_message(shared: &Arc<Mutex<Shared>>, msg: S2C, ctx: &egui::Context) {
    let mut s = shared.lock().unwrap();
    match msg {
        S2C::Welcome { you, settings, channels, members, history, is_admin, .. } => {
            s.status = ConnStatus::Connected;
            s.me = you;
            s.server_name = settings.name.clone();
            s.max_upload = settings.max_upload_mb * 1024 * 1024;
            s.settings = settings;
            s.current_channel = channels.iter().find(|c| c.kind == ChannelKind::Text).or(channels.first()).map(|c| c.id).unwrap_or(0);
            s.channels = channels;
            s.members = members.into_iter().map(|m| (m.id, m)).collect();
            s.messages.clear();
            for m in history {
                s.messages.entry(m.channel).or_default().push(m);
            }
            s.is_admin = is_admin;
        }
        S2C::Rejected { .. } => {}
        S2C::MemberJoined { member } | S2C::MemberUpdated { member } => {
            s.members.insert(member.id, member);
        }
        S2C::MemberLeft { id } => {
            if let Some(m) = s.members.remove(&id) {
                let text = format!("{} left", m.name());
                s.notice(text);
            }
        }
        S2C::Message { msg } => {
            if msg.channel != s.current_channel {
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
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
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
