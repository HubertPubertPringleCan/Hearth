//! The host: a small headless server that keeps members, chat history, files and relays
//! voice and screen-share video. It never re-encodes video, so it stays light: video is only
//! forwarded to the people actually watching a stream. The same port also serves the web
//! app (for phones and browsers) over HTTP and WebSocket.

use crate::proto::*;
use crate::web;
use serde::{Deserialize, Serialize};
use crate::door::{Caller, Guard, Identity, Ticket};
use crate::guests::{self, Accounts};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Messages kept in memory per channel (older ones stay in the log on disk).
const HISTORY_KEEP: usize = 500;
/// Messages per channel sent to someone who joins.
const HISTORY_ON_JOIN: usize = 150;
/// Longest chat message, in characters.
const MAX_TEXT: usize = 4000;
/// A viewer whose video backlog grows past this skips ahead to the next key frame. Sized for
/// about 3 seconds of a 45 Mbps (4K60 or 1080p240) stream.
const VIDEO_BACKLOG_LIMIT: usize = 16 * 1024 * 1024;
/// Web viewers get still pictures; past this backlog pictures are skipped.
const JPEG_BACKLOG_LIMIT: usize = 2 * 1024 * 1024;
/// Largest group of pictures kept so a new viewer starts instantly: a 2-second group at the
/// highest bitrate (100 Mbps) is 25 MB.
const GOP_CACHE_LIMIT: usize = 32 * 1024 * 1024;
/// Voice backlog past which a listener's voice packets are dropped.
const VOICE_BACKLOG_LIMIT: usize = 1024 * 1024;
/// File data queued per download before the reader waits.
const FILE_BACKLOG_LIMIT: usize = 4 * 1024 * 1024;
/// Most custom emojis, and most stickers, a server keeps.
const MAX_EMOJIS: usize = 250;
/// Largest private message (or piece of one) passed on between members.
const MAX_RELAY: usize = 512 * 1024;
/// Someone who takes nothing in for this long is gone.
pub const STUCK: Duration = Duration::from_secs(30);
/// Uploads one member may have going, and downloads: at the same time, and waiting.
const MAX_UPLOADS: usize = 100;
const DOWNLOADS: usize = 6;
const DOWNLOADS_WAITING: usize = 2000;
/// Messages one member may send in one go, and per second after that.
const TALK_BURST: f32 = 30.0;
const TALK_PER_SEC: f32 = 3.0;
/// Guests' files and pictures leave this much of the disk free.
const KEEP_FREE: u64 = 2 * 1024 * 1024 * 1024;

/// Who may connect to a server at all. Anyone else is dropped before a single byte is read.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Access {
    /// Only devices on your private network (Tailscale) and this computer.
    #[default]
    PrivateNetwork,
    /// Your private network plus devices on your home network.
    HomeNetwork,
    /// From the internet too, but only people on the guest list (see `door`).
    Internet,
}

impl Access {
    pub fn allows(&self, ip: &IpAddr) -> bool {
        let ip = ip.to_canonical();
        if ip.is_loopback() {
            return true;
        }
        match self {
            Access::PrivateNetwork => crate::tailnet::is_tailnet_ip(&ip),
            Access::HomeNetwork => crate::tailnet::is_tailnet_ip(&ip) || crate::tailnet::is_home_ip(&ip),
            Access::Internet => true,
        }
    }

    /// Whether someone may also come in without a key: only from this computer or a private
    /// network. (`ours` is the address they reached. Providers that share one address among homes
    /// use the same range as Tailscale, but then it's not a Tailscale address they arrive at.)
    fn keyless(&self, ip: &IpAddr, ours: &IpAddr) -> bool {
        match self {
            Access::Internet => ip.to_canonical().is_loopback() || (crate::tailnet::is_tailnet_ip(ip) && crate::tailnet::is_tailnet_ip(ours)),
            _ => self.allows(ip),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Access::PrivateNetwork => "Private network only (Tailscale)",
            Access::HomeNetwork => "Private network + home Wi-Fi",
            Access::Internet => "From anywhere, with a code",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ServerConfig {
    pub name: String,
    pub port: u16,
    pub password: String,
    pub max_upload_mb: u64,
    pub upnp: bool,
    pub data_dir: PathBuf,
    pub access: Access,
    /// Install new versions and restart by itself (see `keeper`).
    pub auto_update: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "My Hearth".into(),
            port: DEFAULT_PORT,
            password: String::new(),
            max_upload_mb: 500,
            upnp: false,
            data_dir: default_data_dir(),
            access: Access::PrivateNetwork,
            auto_update: true,
        }
    }
}

pub fn servers_root() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("hearth")
}

pub fn default_data_dir() -> PathBuf {
    servers_root().join("server")
}

/// What a running host reports about itself (read by the app's Host page).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ServerStatus {
    pub pid: u32,
    pub name: String,
    pub port: u16,
    pub lan_ip: String,
    pub public_ip: Option<String>,
    pub upnp: String,
    pub started: u64,
    #[serde(default)]
    pub access: Access,
    /// The port at `public_ip`, when the router chose it.
    #[serde(default)]
    pub public_port: Option<u16>,
    /// It can answer the connection check's link itself (`netcheck`).
    #[serde(default)]
    pub checks: bool,
    #[serde(default)]
    pub version: String,
    /// It can't see the rest of the computer's files (see `hosting`).
    #[serde(default)]
    pub locked: bool,
}

fn locked() -> bool {
    std::env::var_os("HEARTH_LOCKED").is_some()
}

struct Upload {
    file_id: u64,
    file: File,
    path: PathBuf,
    size: u64,
    received: u64,
    channel: u32,
    text: String,
    emojis: Vec<EmojiRef>,
    name: String,
}

type Job = Box<dyn FnOnce() + Send>;

/// Files and pictures one member asked for: a few are sent at the same time, the rest wait.
#[derive(Default)]
struct Downloads(Mutex<(VecDeque<Job>, usize)>);

impl Downloads {
    /// False when far too many are waiting already.
    fn add(self: &Arc<Self>, job: Job) -> bool {
        let mut g = self.0.lock().unwrap();
        if g.0.len() >= DOWNLOADS_WAITING {
            return false;
        }
        g.0.push_back(job);
        if g.1 < DOWNLOADS {
            g.1 += 1;
            let me = self.clone();
            std::thread::spawn(move || loop {
                let mut g = me.0.lock().unwrap();
                let Some(job) = g.0.pop_front() else {
                    g.1 -= 1;
                    return;
                };
                drop(g);
                job();
            });
        }
        true
    }
}

/// How much a member may still say right now.
struct Talk(f32, std::time::Instant);

impl Talk {
    fn may(&mut self) -> bool {
        let now = std::time::Instant::now();
        self.0 = (self.0 + (now - self.1).as_secs_f32() * TALK_PER_SEC).min(TALK_BURST);
        self.1 = now;
        let ok = self.0 >= 1.0;
        if ok {
            self.0 -= 1.0;
        }
        ok
    }
}

/// Whether the disk has room for this much more, with some to spare.
fn has_room(dir: &std::path::Path, more: u64) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return true };
    let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut v) } != 0 {
        return true;
    }
    (v.f_bavail as u64).saturating_mul(v.f_frsize as u64) >= more.saturating_add(KEEP_FREE)
}

/// Systems often allow a program only 1024 open files and connections unless it asks for more.
fn allow_more_files() {
    unsafe {
        let mut l: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < 16_384 {
            l.rlim_cur = l.rlim_max.min(16_384);
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}

struct Conn {
    id: u32,
    profile: Profile,
    account: String,
    account_key: String,
    device: String,
    outbox: Arc<Outbox>,
    call: Option<u32>,
    muted: bool,
    deafened: bool,
    stream: Option<StreamInfo>,
    camera: Option<StreamInfo>,
    /// Whose cameras they want, and which of those wait for a picture to start from.
    cameras: HashSet<u32>,
    cameras_wait: HashSet<u32>,
    is_admin: bool,
    is_local: bool,
    web: bool,
    /// The device's key, when it came through the door.
    key: String,
    /// Asked for the guest list.
    wants_guests: bool,
    viewers: HashSet<u32>,
    need_key: HashSet<u32>,
    uploads: HashMap<u64, Upload>,
    downloads: Arc<Downloads>,
    talk: Talk,
    contact: Option<Contact>,
    /// Someone's music player: it has their `account_key`, but isn't them.
    helper: bool,
}

/// The look, picture and emojis of a server, kept next to its settings (`look.json`).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Dressing {
    look: Look,
    icon: Option<String>,
    emojis: Vec<CustomEmoji>,
}

/// A picture on its way to the host, and who's waiting for it.
struct Wanted {
    asked: std::time::Instant,
    from: Option<u32>,
    incoming: crate::pictures::Incoming,
    waiting: HashSet<u32>,
}

impl Conn {
    fn member(&self) -> Member {
        Member {
            id: self.id,
            profile: self.profile.clone(),
            account: self.account.clone(),
            device: self.device.clone(),
            call: self.call,
            muted: self.muted,
            deafened: self.deafened,
            stream: self.stream.clone(),
            camera: self.camera.clone(),
            is_host: self.is_admin,
            web: self.web,
            contact: self.contact.clone(),
        }
    }
}

#[derive(Default)]
struct Gop {
    packets: Vec<Vec<u8>>,
    bytes: usize,
    valid: bool,
}

impl Gop {
    fn add(&mut self, key: bool, packet: &[u8]) {
        if key {
            self.packets.clear();
            self.bytes = 0;
            self.valid = true;
        }
        if self.valid {
            self.bytes += packet.len();
            self.packets.push(packet.to_vec());
            if self.bytes > GOP_CACHE_LIMIT {
                *self = Gop::default();
            }
        }
    }
}

pub struct State {
    cfg: ServerConfig,
    conns: HashMap<u32, Conn>,
    next_conn: u32,
    channels: Vec<Channel>,
    history: HashMap<u32, VecDeque<ChatMessage>>,
    next_msg: u64,
    next_file: u64,
    gops: HashMap<u32, Gop>,
    camera_gops: HashMap<u32, Gop>,
    log: Option<File>,
    accounts: Accounts,
    book: guests::Book,
    /// The server's public key.
    key: String,
    /// The router's address on the internet, and what came of asking it to open the port.
    public_ip: Option<String>,
    /// The port there: routers may pick another one.
    public_port: u16,
    router: String,
    /// The router that opened the port with NAT-PMP.
    opened_at: Option<SocketAddr>,
    /// Web sessions: token -> member id.
    tokens: HashMap<String, u32>,
    /// Voice decoders for web listeners, per (speaker, stream sound).
    decoders: HashMap<(u32, bool), Option<crate::opus::Decoder>>,
    dressing: Dressing,
    /// Pictures asked for but not here yet, by id.
    wanted: HashMap<String, Wanted>,
    /// What an app on this computer shows to prove that it is (new at every start).
    local_key: String,
}

impl State {
    fn broadcast<T: Serialize>(&self, msg: &T, except: Option<u32>) {
        let packet = encode_json(msg);
        for c in self.conns.values() {
            if Some(c.id) != except {
                c.outbox.push(Lane::Control, packet.clone());
            }
        }
    }

    fn files_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("files")
    }

    fn settings(&self) -> ServerSettings {
        ServerSettings {
            name: self.cfg.name.clone(),
            max_upload_mb: self.cfg.max_upload_mb,
            has_password: !self.cfg.password.is_empty(),
            port: self.cfg.port,
            look: self.dressing.look.clone(),
            icon: self.dressing.icon.clone(),
            features: FEATURES,
        }
    }

    fn save_dressing(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.dressing) {
            let _ = fs::write(self.cfg.data_dir.join("look.json"), s);
        }
    }

    fn picture_path(&self, id: &str) -> Option<PathBuf> {
        crate::pictures::valid_id(id).then(|| self.cfg.data_dir.join("pictures").join(id))
    }

    /// Make sure the host has a picture that's being used: ask `from` (or, when they may be
    /// gone, everyone) for it. `waiting` gets it as soon as it's here.
    fn want_picture(&mut self, id: &str, from: Option<u32>, waiting: Option<u32>) {
        let Some(path) = self.picture_path(id) else { return };
        if path.exists() {
            return;
        }
        let known = self.wanted.get(id).is_some_and(|w| w.asked.elapsed() < Duration::from_secs(15));
        if !known && self.wanted.len() > 2000 {
            self.wanted.retain(|_, w| w.asked.elapsed() < Duration::from_secs(60));
        }
        let fresh = || Wanted {
            asked: std::time::Instant::now(),
            from: None,
            incoming: crate::pictures::Incoming { size: 0, data: Vec::new() },
            waiting: HashSet::new(),
        };
        let w = self.wanted.entry(id.to_string()).or_insert_with(fresh);
        w.waiting.extend(waiting);
        if known {
            return;
        }
        w.asked = std::time::Instant::now();
        w.from = None;
        let ask = S2C::NeedPicture { id: id.to_string() };
        match from.and_then(|f| self.conns.get(&f)) {
            Some(c) => c.outbox.send(&ask),
            None => self.broadcast(&ask, waiting),
        }
    }

    fn picture_part(&mut self, id: u32, pic: &str, at: u32, size: u32, data: &str) {
        let Some(path) = self.picture_path(pic) else { return };
        let Some(w) = self.wanted.get_mut(pic) else { return };
        // Several may answer: the first one's slices count.
        if *w.from.get_or_insert(id) != id {
            return;
        }
        w.asked = std::time::Instant::now();
        if !w.incoming.add(at, size, data) {
            self.wanted.remove(pic);
            return;
        }
        if !w.incoming.complete() {
            return;
        }
        let Some(w) = self.wanted.remove(pic) else { return };
        let bytes = w.incoming.data;
        if !crate::pictures::is_picture(&bytes) || crate::pictures::id_of(&bytes) != pic {
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if has_room(&self.cfg.data_dir, bytes.len() as u64) && fs::write(&path, &bytes).is_ok() {
            for c in w.waiting.iter().filter_map(|c| self.conns.get(c)) {
                let (outbox, pic, bytes) = (c.outbox.clone(), pic.to_string(), bytes.clone());
                c.downloads.add(Box::new(move || send_picture(outbox, pic, bytes)));
            }
        }
    }

    /// The custom emojis a message may show: the ones it came with, or (typed in a browser or an
    /// older version) this server's with those names.
    fn emojis_for(&mut self, id: u32, text: &str, sent: Vec<EmojiRef>) -> Vec<EmojiRef> {
        let mut out: Vec<EmojiRef> = Vec::new();
        for (_, _, name) in emoji_names(text) {
            if out.iter().any(|e| e.name == name) || out.len() >= 50 {
                continue;
            }
            let found = sent.iter().find(|e| e.name == name && crate::pictures::valid_id(&e.id)).cloned();
            let found = found.or_else(|| self.dressing.emojis.iter().find(|e| !e.sticker && e.name == name).map(|e| e.to_ref()));
            out.extend(found);
        }
        for e in &out {
            self.want_picture(&e.id, Some(id), None);
        }
        out
    }

    fn post(&mut self, msg: ChatMessage) {
        if let Some(log) = self.log.as_mut() {
            if let Ok(line) = serde_json::to_string(&msg) {
                let _ = writeln!(log, "{line}");
            }
        }
        let h = self.history.entry(msg.channel).or_default();
        h.push_back(msg.clone());
        while h.len() > HISTORY_KEEP {
            h.pop_front();
        }
        self.broadcast(&S2C::Message { msg }, None);
    }

    fn save_channels(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.channels) {
            let _ = fs::write(self.cfg.data_dir.join("channels.json"), s);
        }
    }

    fn save_accounts(&self) {
        write_private(&self.cfg.data_dir.join("accounts.json"), &self.accounts);
    }

    fn save_guests(&self) {
        self.save_accounts();
        write_private(&self.cfg.data_dir.join("guests.json"), &self.book);
    }

    /// Every address this server may be reached at, the best first.
    fn addrs(&self) -> Vec<String> {
        let port = self.cfg.port;
        let mut v = Vec::new();
        if !self.book.address.is_empty() {
            v.push(with_port(&self.book.address, port));
        }
        if self.cfg.access == Access::Internet {
            if let Some(ip) = self.public_ip.as_ref().and_then(|p| p.parse::<IpAddr>().ok()).filter(is_public) {
                v.push(with_port(&ip.to_string(), self.public_port));
            }
        }
        let own = interface_ips();
        if self.cfg.access == Access::Internet {
            v.extend(own.iter().filter(|ip| ip.is_ipv6() && is_public(ip)).take(4).map(|ip| with_port(&ip.to_string(), port)));
        }
        if self.cfg.access != Access::PrivateNetwork {
            v.push(with_port(&lan_ip(), port));
        }
        v.extend(own.iter().filter(|ip| crate::tailnet::is_tailnet_ip(ip)).map(|ip| with_port(&ip.to_string(), port)));
        let mut seen = HashSet::new();
        v.retain(|a| !a.starts_with("127.0.0.1") || *a == with_port(&self.book.address, port));
        v.retain(|a| seen.insert(a.clone()));
        v
    }

    /// The guest list as this member may see it.
    fn guests_for(&self, c: &Conn) -> Guests {
        let online = |f: &dyn Fn(&Conn) -> bool| self.conns.values().any(f);
        let mut people: Vec<Guest> = self
            .accounts
            .iter()
            .filter(|(a, _)| c.is_admin || (!c.account_key.is_empty() && **a == c.account_key))
            .map(|(a, r)| Guest {
                account: guests::short(a),
                profile: Profile { name: r.profile.name.clone(), avatar: r.profile.avatar.clone(), color: r.profile.color, ..Default::default() },
                admin: r.admin,
                removed: r.removed,
                online: online(&|x| x.account_key == *a),
                me: *a == c.account_key,
                devices: r
                    .keys
                    .iter()
                    .map(|d| GuestDevice {
                        key: d.key.clone(),
                        name: d.name.clone(),
                        added: d.added,
                        last: d.last,
                        waiting: d.waiting,
                        code: if c.is_admin { d.code.clone() } else { String::new() },
                        online: online(&|x| x.key == d.key),
                        this: d.key == c.key,
                    })
                    .collect(),
            })
            .collect();
        people.sort_by_key(|p| (p.removed, !p.me, p.profile.name.to_lowercase(), p.account.clone()));
        let mut g = Guests { people, ..Default::default() };
        if c.is_admin {
            let now = now_secs();
            g.codes = self
                .book
                .passes
                .iter()
                .filter(|p| p.until > now)
                .map(|p| OpenCode { id: p.key.clone(), label: p.label.clone(), made: p.made, until: p.until, admin: p.admin, account: p.account.as_deref().map(guests::short) })
                .collect();
            g.approve = self.book.approve;
            g.address = self.book.address.clone();
            g.addrs = self.addrs();
            g.internet = self.cfg.access == Access::Internet;
            g.router = self.router.clone();
        }
        g
    }

    /// Keep the changed guest list, and show it to those looking at it.
    fn guests_changed(&self) {
        self.save_guests();
        self.show_guests();
    }

    fn show_guests(&self) {
        for c in self.conns.values().filter(|c| c.wants_guests) {
            c.outbox.send(&S2C::Guests { guests: self.guests_for(c) });
        }
    }

    /// Tell everyone who came through the door where this server is (now).
    fn tell_addrs(&self) {
        let addrs = self.addrs();
        for c in self.conns.values().filter(|c| !c.key.is_empty()) {
            c.outbox.send(&S2C::Addresses { addrs: addrs.clone() });
        }
    }

    /// Write a code. `pass` None: it only tells people already on the list where the server is.
    fn code(&self, pass: Option<crate::door::Pass>) -> Result<String, String> {
        let mut addrs = self.addrs().into_iter();
        let a = addrs.next().ok_or("This server has no address others could reach. Let people connect from the internet or your home network first.")?;
        Ok(crate::mesh::encode_invite(&crate::mesh::Invite {
            n: self.cfg.name.clone(),
            a,
            s: Some(self.key.clone()),
            t: pass.map(|p| crate::door::hex(&p)),
            o: addrs.collect(),
            ..Default::default()
        }))
    }

    fn new_code(&mut self, admin: bool, account: Option<String>, hours: u32, label: &str) -> S2C {
        let r = (|| {
            self.code(None)?;
            let (pass, until) = self.book.make_pass(admin, account, hours, label, now_secs())?;
            Ok::<_, String>((self.code(Some(pass))?, until))
        })();
        match r {
            Ok((code, until)) => {
                self.guests_changed();
                S2C::Code { code, until, label: label.to_string() }
            }
            Err(reason) => S2C::CodeFailed { reason },
        }
    }

    /// Put members out at once: nothing they still send counts, and they get nothing more.
    fn put_out(&mut self, who: impl Fn(&Conn) -> bool, reason: &str) {
        let ids: Vec<u32> = self.conns.values().filter(|c| who(c)).map(|c| c.id).collect();
        for id in ids {
            let Some(outbox) = self.conns.get(&id).map(|c| c.outbox.clone()) else { continue };
            self.forget(id);
            outbox.clear();
            outbox.send(&S2C::Rejected { reason: reason.to_string() });
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                outbox.close();
            });
        }
    }

    fn tell(&self, id: u32, msg: &S2C) {
        if let Some(c) = self.conns.get(&id) {
            c.outbox.send(msg);
        }
    }

    fn save_config(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.cfg) {
            let _ = fs::write(self.cfg.data_dir.join("server.json"), s);
        }
    }

    fn member_updated(&self, id: u32) {
        if let Some(c) = self.conns.get(&id) {
            self.broadcast(&S2C::MemberUpdated { member: c.member() }, None);
        }
    }

    /// Tell a streamer how many web viewers want still pictures.
    fn notify_web_viewers(&self, streamer: u32) {
        if let Some(s) = self.conns.get(&streamer) {
            let count = s.viewers.iter().filter(|v| self.conns.get(v).map_or(false, |c| c.web)).count() as u32;
            s.outbox.send(&S2C::WebViewers { count });
        }
    }

    /// Tell a streamer and their other viewers that someone began or stopped watching.
    fn tell_viewer(&self, stream: u32, user: u32, joined: bool) {
        let Some(s) = self.conns.get(&stream) else { return };
        for id in s.viewers.iter().chain([&stream]).filter(|id| **id != user) {
            self.tell(*id, &S2C::Viewer { stream, user, joined });
        }
    }

    /// Their camera goes off. True if it was on.
    fn camera_off(&mut self, id: u32) -> bool {
        self.camera_gops.remove(&id);
        // (Whoever wanted it still does, should it come back on.)
        for c in self.conns.values_mut().filter(|c| c.cameras.contains(&id)) {
            c.cameras_wait.insert(id);
        }
        self.conns.get_mut(&id).is_some_and(|c| c.camera.take().is_some())
    }

    /// They leave their call, and what only people in it see.
    fn out_of_call(&mut self, id: u32) {
        self.camera_off(id);
        if let Some(c) = self.conns.get_mut(&id) {
            c.call = None;
            c.cameras.clear();
            c.cameras_wait.clear();
        }
    }

    fn unwatch_all(&mut self, id: u32) {
        let streamers: Vec<u32> =
            self.conns.values().filter(|c| c.viewers.contains(&id)).map(|c| c.id).collect();
        for s in streamers {
            if let Some(c) = self.conns.get_mut(&s) {
                c.viewers.remove(&id);
                c.need_key.remove(&id);
            }
            self.notify_web_viewers(s);
            self.tell_viewer(s, id, false);
        }
    }
}

pub fn is_image_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|e| lower.ends_with(e))
}

/// The address other computers on the home network use to reach this one.
/// Replace a file with secrets or the guest list in it: readable by this user only, and never
/// left half written.
pub fn write_private<T: Serialize>(path: &std::path::Path, what: &T) {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(text) = serde_json::to_string_pretty(what) else { return };
    let tmp = path.with_extension("new");
    let _ = fs::remove_file(&tmp);
    let done = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|_| fs::rename(&tmp, path));
    if let Err(e) = done {
        eprintln!("couldn't write {}: {e}", path.display());
    }
}

/// An address together with the port, unless it already has one.
fn with_port(a: &str, port: u16) -> String {
    let colons = a.matches(':').count();
    if colons == 1 || a.contains("]:") {
        a.to_string()
    } else if colons > 1 && !a.starts_with('[') {
        format!("[{a}]:{port}")
    } else {
        format!("{a}:{port}")
    }
}

/// Reachable from the internet, as far as the address tells.
pub fn is_public(ip: &IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_multicast() || v.is_documentation() || crate::tailnet::is_tailnet_ip(ip)),
        IpAddr::V6(v) => (v.segments()[0] & 0xe000) == 0x2000 && v.segments()[..2] != [0x2001, 0x0db8],
    }
}

/// The addresses of this computer's own network connections (without VPNs, except Tailscale).
fn interface_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut cur = list;
        while !cur.is_null() {
            let i = &*cur;
            cur = i.ifa_next;
            if i.ifa_addr.is_null() {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(i.ifa_name).to_string_lossy().to_string();
            if ["lo", "wg", "tun", "tap", "virbr", "docker", "br-", "veth", "mullvad", "proton", "nord"].iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let ip: IpAddr = match (*i.ifa_addr).sa_family as i32 {
                libc::AF_INET => std::net::Ipv4Addr::from(u32::from_be((*(i.ifa_addr as *const libc::sockaddr_in)).sin_addr.s_addr)).into(),
                libc::AF_INET6 => std::net::Ipv6Addr::from((*(i.ifa_addr as *const libc::sockaddr_in6)).sin6_addr.s6_addr).into(),
                _ => continue,
            };
            out.push(ip);
        }
        libc::freeifaddrs(list);
    }
    out
}

/// The network connection `lan_ip` belongs to, like `enp3s0`.
pub fn lan_interface() -> Option<String> {
    home_connection().map(|(name, _)| name)
}

pub fn lan_ip() -> String {
    if let Some((_, ip)) = home_connection() {
        return ip.to_string();
    }
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into())
}

fn home_connection() -> Option<(String, std::net::Ipv4Addr)> {
    // The address of a real network connection (Wi-Fi or cable). VPN tunnels, Tailscale and
    // virtual-machine bridges are skipped: their addresses mean nothing to other computers.
    let mut best = None;
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut cur = list;
            while !cur.is_null() {
                let ifa = &*cur;
                if !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET {
                    let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().to_string();
                    let virtual_if = ["lo", "wg", "tun", "tap", "tailscale", "virbr", "docker", "br-", "veth", "mullvad", "proton", "nord"]
                        .iter()
                        .any(|p| name.starts_with(p));
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if !virtual_if && ip.is_private() && best.is_none() {
                        best = Some((name, ip));
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    best
}

/// Accounts are stored by a one-way fingerprint of the number, never the number itself.
pub fn account_key(number: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("hearth-account:{number}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn load_state(cfg: ServerConfig, key: String) -> State {
    let dir = cfg.data_dir.clone();
    let _ = fs::create_dir_all(dir.join("files"));
    let mut channels: Vec<Channel> = fs::read_to_string(dir.join("channels.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Vec<Channel>| !v.is_empty())
        .unwrap_or_else(|| {
            vec![
                Channel { id: 1, name: "general".into(), kind: ChannelKind::Text },
                Channel { id: 2, name: "clips-and-pics".into(), kind: ChannelKind::Text },
                Channel { id: 3, name: "files".into(), kind: ChannelKind::Text },
            ]
        });
    if !channels.iter().any(|c| c.kind == ChannelKind::Voice) {
        let next = channels.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        channels.push(Channel { id: next, name: "Lounge".into(), kind: ChannelKind::Voice });
        channels.push(Channel { id: next + 1, name: "Gaming".into(), kind: ChannelKind::Voice });
    }
    let mut history: HashMap<u32, VecDeque<ChatMessage>> = HashMap::new();
    let mut next_msg = 1;
    let log_path = dir.join("messages.jsonl");
    if let Ok(f) = File::open(&log_path) {
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if let Ok(m) = serde_json::from_str::<ChatMessage>(&line) {
                next_msg = next_msg.max(m.id + 1);
                let h = history.entry(m.channel).or_default();
                h.push_back(m);
                if h.len() > HISTORY_KEEP {
                    h.pop_front();
                }
            }
        }
    }
    let mut next_file = 1;
    if let Ok(rd) = fs::read_dir(dir.join("files")) {
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) {
                next_file = next_file.max(n + 1);
            }
        }
    }
    let accounts = read_or_keep(&dir.join("accounts.json"));
    let book = read_or_keep(&dir.join("guests.json"));
    let public_port = cfg.port;
    let router = if cfg.upnp { "trying" } else { "off" }.to_string();
    let log = OpenOptions::new().create(true).append(true).open(&log_path).ok();
    let mut dressing: Dressing = fs::read_to_string(dir.join("look.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    dressing.look.clean();
    let local_key = make_local_key(&dir);
    let state = State {
        cfg,
        conns: HashMap::new(),
        next_conn: 1,
        channels,
        history,
        next_msg,
        next_file,
        gops: HashMap::new(),
        camera_gops: HashMap::new(),
        log,
        accounts,
        book,
        key,
        public_ip: None,
        public_port,
        opened_at: None,
        router,
        tokens: HashMap::new(),
        decoders: HashMap::new(),
        dressing,
        wanted: HashMap::new(),
        local_key,
    };
    state.save_channels();
    state
}

/// Read one of the server's files. One that can't be understood is put aside, not written over.
fn read_or_keep<T: serde::de::DeserializeOwned + Default>(path: &std::path::Path) -> T {
    let Ok(text) = fs::read_to_string(path) else { return T::default() };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        eprintln!("{} is damaged ({e}); it's kept as .damaged", path.display());
        let _ = fs::rename(path, path.with_extension("damaged"));
        T::default()
    })
}

/// A new secret in the server's folder. Only programs of this computer's user can read it, so
/// showing it proves being on this computer. (The address of a connection doesn't: people coming
/// through the private network can look like they're on this computer too.)
fn make_local_key(dir: &std::path::Path) -> String {
    use std::os::unix::fs::OpenOptionsExt;
    let key: String = random_bytes::<24>().iter().map(|b| format!("{b:02x}")).collect();
    let path = dir.join("local.key");
    let _ = fs::remove_file(&path);
    let written = OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&path).and_then(|mut f| f.write_all(key.as_bytes()));
    match written {
        Ok(()) => key,
        Err(_) => String::new(),
    }
}

/// Send a picture in slices, behind chat, voice and video.
fn send_picture(outbox: Arc<Outbox>, id: String, bytes: Vec<u8>) {
    for (at, size, data) in crate::pictures::parts(&bytes) {
        while outbox.queued(Lane::Bulk) > FILE_BACKLOG_LIMIT && !outbox.is_closed() {
            std::thread::sleep(Duration::from_millis(5));
        }
        outbox.push(Lane::Bulk, encode_json(&S2C::PicturePart { id: id.clone(), at, size, data }));
    }
}

fn write_status(cfg: &ServerConfig, public_ip: Option<String>, public_port: u16, upnp: &str) {
    let status = ServerStatus {
        pid: std::process::id(),
        name: cfg.name.clone(),
        port: cfg.port,
        lan_ip: lan_ip(),
        public_ip,
        upnp: upnp.into(),
        started: now_secs(),
        access: cfg.access,
        public_port: Some(public_port),
        checks: true,
        version: env!("CARGO_PKG_VERSION").into(),
        locked: locked(),
    };
    if let Ok(s) = serde_json::to_string_pretty(&status) {
        let _ = fs::write(cfg.data_dir.join("status.json"), s);
    }
}

/// Open the port with UPnP. Returns the router's address on the internet.
fn open_with_upnp(port: u16) -> Result<IpAddr, String> {
    let gw = igd_next::search_gateway(Default::default()).map_err(|e| e.to_string())?;
    let local: IpAddr = lan_ip().parse().map_err(|_| "no local address".to_string())?;
    gw.add_port(igd_next::PortMappingProtocol::TCP, port, SocketAddr::new(local, port), 3600, "Hearth host").map_err(|e| e.to_string())?;
    gw.get_external_ip().map_err(|e| e.to_string())
}

/// Ask the home router to open the port, and keep asking so it stays open: with NAT-PMP, which
/// answers (or not) quickly, else with UPnP.
fn router_loop(cfg: ServerConfig, state: Arc<Mutex<State>>) {
    let mut outside = cfg.port;
    loop {
        let quick = crate::natpmp::router().ok_or_else(|| "no router found".to_string()).and_then(|r| Ok((r, crate::natpmp::open(r, cfg.port, outside, crate::natpmp::LEASE)?)));
        let (result, by, again) = match quick {
            Ok((r, o)) => {
                outside = o.port;
                state.lock().unwrap().opened_at = Some(r);
                (Ok((IpAddr::V4(o.ip), o.port)), "NAT-PMP", (o.secs as u64 / 2).clamp(30, 600))
            }
            Err(no) => match open_with_upnp(cfg.port) {
                Ok(ip) => (Ok((ip, cfg.port)), "UPnP", 30 * 60),
                // Soon again: the computer may have started before the router.
                Err(e) => (Err(format!("NAT-PMP: {no}; UPnP: {e}")), "", 120),
            },
        };
        let mut st = state.lock().unwrap();
        let before = (st.public_ip.clone(), st.public_port);
        st.router = match &result {
            Ok((ip, port)) => {
                (st.public_ip, st.public_port) = (Some(ip.to_string()), *port);
                if is_public(ip) {
                    "forwarded".into()
                } else {
                    "failed: the router opened it, but has no address of its own on the internet: there's another router in front, or your provider shares one address among homes".into()
                }
            }
            // The last known address stays: it may well still work.
            Err(e) => format!("failed: {e}"),
        };
        println!("Router: {} {}", st.router, by);
        write_status(&st.cfg, st.public_ip.clone(), st.public_port, &st.router);
        if before != (st.public_ip.clone(), st.public_port) {
            st.tell_addrs();
        }
        st.show_guests();
        drop(st);
        std::thread::sleep(Duration::from_secs(again));
    }
}

pub fn run_server(cfg: ServerConfig) -> io::Result<()> {
    allow_more_files();
    fs::create_dir_all(&cfg.data_dir)?;
    let listener = TcpListener::bind(("::", cfg.port)).or_else(|_| TcpListener::bind(("0.0.0.0", cfg.port)))?;
    fs::write(cfg.data_dir.join("server.pid"), std::process::id().to_string())?;
    // Router forwarding only makes sense (and is only allowed) for internet servers.
    let mut cfg = cfg;
    cfg.upnp &= cfg.access == Access::Internet;
    write_status(&cfg, None, cfg.port, if cfg.upnp { "trying" } else { "off" });
    println!("Who can connect: {}", cfg.access.label());
    println!(
        "Hearth host \"{}\" listening on port {} (home network: {}:{}, web app: http://{}:{}/)",
        cfg.name,
        cfg.port,
        lan_ip(),
        cfg.port,
        lan_ip(),
        cfg.port
    );
    let access = cfg.access;
    let port = cfg.port;
    let door = Arc::new(Door { id: Identity::load(&cfg.data_dir.join("server.key"))?, guard: Arc::default() });
    let state = Arc::new(Mutex::new(load_state(cfg.clone(), crate::door::hex(&door.id.public()))));
    state.lock().unwrap().save_config();
    if cfg.upnp {
        let st = state.clone();
        std::thread::spawn(move || router_loop(cfg, st));
    }
    // People arriving through the Hearth network come in here (this computer only); they are
    // always guests, never the host.
    match TcpListener::bind(("127.0.0.1", crate::mesh::mesh_port(port))) {
        Ok(guest) => {
            let (st, door) = (state.clone(), door.clone());
            std::thread::spawn(move || {
                for s in guest.incoming().flatten() {
                    let (st, door) = (st.clone(), door.clone());
                    std::thread::spawn(move || {
                        let _ = route_conn(st, &door, s, true, None);
                    });
                }
            });
            // Offer this server on the Hearth network when it's set up on this computer.
            std::thread::spawn(move || {
                // (Never from tests: this changes the network of whoever runs them.)
                if !cfg!(test) && crate::mesh::dir().join("state").exists() && crate::mesh::ensure_running().is_ok() {
                    for _ in 0..20 {
                        if crate::mesh::status().connected() {
                            match crate::mesh::expose(port) {
                                Ok(()) => println!("Offered on the Hearth network"),
                                Err(e) => println!("Hearth network: {e}"),
                            }
                            break;
                        }
                        std::thread::sleep(Duration::from_secs(3));
                    }
                }
            });
        }
        Err(e) => println!("Hearth network entrance unavailable: {e}"),
    }
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // Not allowed here: hang up at once, without answering.
                let (Ok(peer), Ok(ours)) = (s.peer_addr().map(|a| a.ip()), s.local_addr().map(|a| a.ip())) else { continue };
                // Strangers may only knock (see `door`), and not too often.
                let ticket = if access.keyless(&peer, &ours) { None } else { door.guard.step_up(peer) };
                if !access.allows(&peer) || (ticket.is_none() && !access.keyless(&peer, &ours)) {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                    continue;
                }
                let (st, door) = (state.clone(), door.clone());
                std::thread::spawn(move || {
                    let _ = route_conn(st, &door, s, false, ticket);
                });
            }
            Err(e) => {
                eprintln!("accept failed: {e}");
                // Out of something: don't spin until it's back.
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}

/// What's needed to answer the door.
struct Door {
    id: Identity,
    guard: Arc<Guard>,
}

/// Apps with a code knock at the door. From this computer and private networks, desktop apps may
/// also speak the binary protocol right away, and browsers start with a web request. With a
/// `ticket` it's a stranger, who can only knock.
fn route_conn(state: Arc<Mutex<State>>, door: &Door, stream: TcpStream, guest: bool, ticket: Option<Ticket>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    if ticket.is_none() {
        stream.set_read_timeout(Some(Duration::from_secs(15)))?;
        let mut head = [0u8; 4];
        let mut n = stream.peek(&mut head)?;
        for _ in 0..100 {
            if n == 0 || n == 4 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            n = stream.peek(&mut head)?;
        }
        if head.starts_with(b"GET") || head.starts_with(b"POS") || head.starts_with(b"HEA") || head.starts_with(b"OPT") {
            return web::handle_http(state, stream, guest);
        }
        if head != *crate::door::MAGIC {
            let peer = stream.peer_addr()?.ip().to_canonical();
            let (r, w) = (stream.try_clone()?, stream.try_clone()?);
            return serve(state, Box::new(r), Box::new(w), stream, peer.is_loopback() && !guest, None);
        }
    }
    if ticket.is_some() {
        // Not while holding the lock: a stranger may take their time.
        let dir = state.lock().unwrap().cfg.data_dir.clone();
        if crate::netcheck::answer_test(&dir, &stream) {
            return Ok(());
        }
    }
    let sock = stream.try_clone()?;
    let r = crate::door::answer(stream, &door.id, &door.guard, |c| {
        let st = state.lock().unwrap();
        guests::known(&st.accounts, &st.book, c, now_secs())
    });
    if ticket.is_some() {
        let peer = sock.peer_addr()?.ip();
        match &r {
            Ok(_) => door.guard.right(peer),
            Err(_) => door.guard.wrong(peer),
        }
    }
    drop(ticket);
    match r {
        Ok((caller, r, w)) => {
            let Some(_seat) = door.guard.seat(caller.device) else {
                let _ = sock.shutdown(std::net::Shutdown::Both);
                return Ok(());
            };
            serve(state, Box::new(r), Box::new(w), sock, false, Some(caller))
        }
        Err(e) => {
            let _ = sock.shutdown(std::net::Shutdown::Both);
            Err(e)
        }
    }
}

/// What a hello led to.
pub enum Admitted {
    In(u32),
    /// An admin has to say yes first.
    Wait,
}

/// Register a member after their hello. Returns their id, or a reason to refuse.
pub fn admit(
    state: &Arc<Mutex<State>>,
    outbox: &Arc<Outbox>,
    hello: C2S,
    is_local: bool,
    web: bool,
    caller: Option<&Caller>,
) -> Result<Admitted, String> {
    let C2S::Hello { mut profile, password, version, account, device, contact, local_key, helper } = hello else {
        return Err("Not a Hearth app".into());
    };
    let mut st = state.lock().unwrap();
    let is_local = is_local && !web && !st.local_key.is_empty() && local_key == st.local_key;
    if version != PROTOCOL_VERSION {
        return Err("This host runs a different version of Hearth. Update the app on both sides.".into());
    }
    if !st.cfg.password.is_empty() && password != st.cfg.password && !is_local && caller.is_none() {
        return Err("Wrong password".into());
    }
    let number = clean_account_number(&account);
    let mut key = if number.len() >= 8 { account_key(&number) } else { String::new() };
    profile.clean();
    if profile.name.is_empty() {
        profile.name = "Guest".into();
    }
    let device: String = device.trim().chars().filter(|c| !c.is_control()).take(40).collect();
    if helper {
        // Whose key it came with, so it goes when they're taken off the list. Nothing else of theirs.
        key = String::new();
        if let Some(c) = caller {
            let State { accounts, book, .. } = &mut *st;
            if c.pass.is_some() {
                return Err("A code is for a person, not for a music player.".into());
            }
            match guests::enter(accounts, book, c, "", "", now_secs())? {
                guests::Entry::In(account) => key = account,
                guests::Entry::Wait => return Err("The host hasn't let you in yet.".into()),
            }
        }
    } else if let Some(c) = caller {
        let State { accounts, book, .. } = &mut *st;
        let asked_before = accounts.values().any(|r| r.keys.iter().any(|d| d.waiting && d.key == crate::door::hex(&c.device)));
        match guests::enter(accounts, book, c, &key, &device, now_secs())? {
            guests::Entry::In(account) => key = account,
            guests::Entry::Wait => {
                if !asked_before {
                    if let Some(r) = st.accounts.values_mut().find(|r| r.keys.iter().any(|d| d.key == crate::door::hex(&c.device))) {
                        r.profile = profile.clone();
                    }
                    for a in st.conns.values().filter(|a| a.is_admin) {
                        a.outbox.send(&S2C::Notice { text: format!("{} is waiting to be let in", profile.name) });
                    }
                    st.guests_changed();
                }
                return Ok(Admitted::Wait);
            }
        }
    } else if let Some(r) = st.accounts.get(&key).filter(|_| !is_local) {
        if r.removed {
            return Err("The host took you off this server's guest list.".into());
        }
        if r.keyed {
            return Err("This account only gets in from its own devices. Join with a code from the host.".into());
        }
    }
    let public = if helper { "" } else { &key };
    let public = public.strip_prefix("device:").unwrap_or(public).chars().take(8).collect::<String>();
    let is_local = is_local && !helper;
    let mut is_admin = is_local;
    if !key.is_empty() && !helper {
        let rec = st.accounts.entry(key.clone()).or_default();
        rec.profile = profile.clone();
        if caller.is_none() && !device.is_empty() && !rec.devices.contains(&device) {
            rec.devices.push(device.clone());
        }
        // Whoever hosts from this computer is an admin from their other devices too, once those
        // have a key. The number alone doesn't make an admin: it can be copied.
        if is_local {
            rec.admin = true;
        }
        is_admin |= rec.admin && caller.is_some();
        st.save_guests();
    }
    let id = st.next_conn;
    st.next_conn += 1;
    let token = if web {
        let t: String = random_bytes::<16>().iter().map(|b| format!("{b:02x}")).collect();
        st.tokens.insert(t.clone(), id);
        t
    } else {
        String::new()
    };
    let conn = Conn {
        id,
        profile,
        account: public,
        account_key: key,
        device,
        outbox: outbox.clone(),
        call: None,
        muted: false,
        deafened: false,
        stream: None,
        camera: None,
        cameras: HashSet::new(),
        cameras_wait: HashSet::new(),
        is_admin,
        is_local,
        web,
        key: caller.map(|c| crate::door::hex(&c.device)).unwrap_or_default(),
        wants_guests: false,
        viewers: HashSet::new(),
        need_key: HashSet::new(),
        uploads: HashMap::new(),
        downloads: Arc::default(),
        talk: Talk(TALK_BURST, std::time::Instant::now()),
        contact: contact.filter(|_| !helper).and_then(Contact::clean),
        helper,
    };
    let background = conn.profile.look.picture.clone();
    let member = conn.member();
    st.conns.insert(id, conn);
    let mut history = Vec::new();
    for ch in &st.channels {
        if let Some(h) = st.history.get(&ch.id) {
            let skip = h.len().saturating_sub(HISTORY_ON_JOIN);
            history.extend(h.iter().skip(skip).cloned());
        }
    }
    outbox.send(&S2C::Welcome {
        you: id,
        settings: st.settings(),
        channels: st.channels.clone(),
        members: st.conns.values().map(|c| c.member()).collect(),
        history,
        is_admin,
        token,
        emojis: st.dressing.emojis.clone(),
    });
    if let Some(p) = background {
        st.want_picture(&p, Some(id), None);
    }
    st.broadcast(&S2C::MemberJoined { member }, Some(id));
    if is_admin {
        // Whoever knocked while no admin was here.
        for r in st.accounts.values().filter(|r| r.keys.iter().any(|d| d.waiting)) {
            outbox.send(&S2C::Notice { text: format!("{} is waiting to be let in", r.profile.name) });
        }
    }
    if caller.is_some() {
        outbox.send(&S2C::Addresses { addrs: st.addrs() });
    }
    st.guests_changed();
    Ok(Admitted::In(id))
}

pub fn leave(state: &Arc<Mutex<State>>, id: u32) {
    let mut st = state.lock().unwrap();
    if let Some(o) = st.forget(id) {
        o.close();
    }
}

impl State {
    /// Forget a member and anything half-finished. Returns their outbox if they were still here.
    fn forget(&mut self, id: u32) -> Option<Arc<Outbox>> {
        self.unwatch_all(id);
        self.camera_off(id);
        let conn = self.conns.remove(&id)?;
        for (_, up) in conn.uploads {
            drop(up.file);
            let _ = fs::remove_file(up.path);
        }
        self.gops.remove(&id);
        self.tokens.retain(|_, v| *v != id);
        self.decoders.retain(|(u, _), _| *u != id);
        // Pictures they were sending: whoever needs them asks again.
        self.wanted.retain(|_, w| w.from != Some(id));
        for c in self.conns.values_mut() {
            c.viewers.remove(&id);
            c.need_key.remove(&id);
            c.cameras.remove(&id);
            c.cameras_wait.remove(&id);
        }
        self.broadcast(&S2C::MemberLeft { id }, None);
        self.show_guests();
        Some(conn.outbox)
    }
}

/// Someone who may talk to the server: hear their hello, then everything else.
fn serve(state: Arc<Mutex<State>>, r: Box<dyn Read + Send>, w: Box<dyn Write + Send>, sock: TcpStream, is_local: bool, caller: Option<Caller>) -> io::Result<()> {
    let outbox = Arc::new(Outbox::default());
    {
        let ob = outbox.clone();
        let sock = sock.try_clone()?;
        std::thread::spawn(move || {
            ob.run_writer(w);
            let _ = sock.shutdown(std::net::Shutdown::Both);
        });
    }
    let _closer = crate::proto::CloseOnDrop(outbox.clone());
    sock.set_write_timeout(Some(STUCK))?;
    sock.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut reader = BufReader::with_capacity(256 * 1024, r);
    let (kind, body) = read_packet(&mut reader)?;
    sock.set_read_timeout(None)?;
    let hello = if kind == KIND_JSON { serde_json::from_slice::<C2S>(&body).ok() } else { None };
    // Bare requests from this computer: to stop, for a code, or how it's doing.
    if let Some(C2S::StopHost { key, .. } | C2S::HostCode { key, .. } | C2S::HostState { key }) = &hello {
        let mut st = state.lock().unwrap();
        if !is_local || st.local_key.is_empty() || *key != st.local_key {
            return Ok(());
        }
        if let Some(C2S::HostCode { admin, hours, label, .. }) = &hello {
            let answer = st.new_code(*admin, None, *hours, label);
            drop(st);
            outbox.send(&answer);
            std::thread::sleep(Duration::from_millis(200));
        } else if let Some(C2S::HostState { .. }) = &hello {
            let in_call = st.conns.values().filter(|c| c.call.is_some() && !c.helper).count() as u32;
            drop(st);
            outbox.send(&S2C::HostState { version: env!("CARGO_PKG_VERSION").into(), in_call, locked: locked() });
            std::thread::sleep(Duration::from_millis(200));
        } else {
            drop(st);
            let updating = matches!(hello, Some(C2S::StopHost { updating: true, .. }));
            shutdown(&state, if updating { "The server is updating. You'll be back in a moment." } else { "The host is shutting down." });
        }
        return Ok(());
    }
    let mut waited = None;
    let admitted = loop {
        let r = match &hello {
            Some(h) => admit(&state, &outbox, h.clone(), is_local, false, caller.as_ref()),
            None => Err("Not a Hearth app".to_string()),
        };
        match r {
            Ok(Admitted::In(id)) => break Ok(id),
            Err(e) => break Err(if waited.is_some() { "The host didn't let you in.".into() } else { e }),
            Ok(Admitted::Wait) => {
                let since = *waited.get_or_insert_with(std::time::Instant::now);
                // Sending also shows whether they're still there.
                outbox.send(&S2C::Waiting);
                std::thread::sleep(Duration::from_secs(1));
                if outbox.is_closed() || since.elapsed() > Duration::from_secs(3600) {
                    return Ok(());
                }
            }
        }
    };
    let id = match admitted {
        Ok(id) => id,
        Err(reason) => {
            outbox.send(&S2C::Rejected { reason });
            std::thread::sleep(Duration::from_millis(200));
            outbox.close();
            return Ok(());
        }
    };
    let result = (|| -> io::Result<()> {
        loop {
            let (kind, body) = read_packet(&mut reader)?;
            dispatch(&state, id, kind, &body);
        }
    })();
    leave(&state, id);
    result
}

/// Handle one packet from a member (desktop or web).
pub fn dispatch(state: &Arc<Mutex<State>>, id: u32, kind: u8, body: &[u8]) {
    // Put out a moment ago.
    if !state.lock().unwrap().conns.contains_key(&id) {
        return;
    }
    match kind {
        KIND_JSON => {
            if let Ok(msg) = serde_json::from_slice::<C2S>(body) {
                on_message(state, id, msg);
            }
        }
        KIND_VIDEO => on_video(state, id, body),
        KIND_VIDEO_JPEG => on_jpeg(state, id, body),
        KIND_CAMERA => on_camera(state, id, body),
        KIND_AUDIO => on_audio(state, id, body),
        KIND_FILE => on_file_data(state, id, body),
        _ => {}
    }
}

fn shutdown(state: &Arc<Mutex<State>>, why: &str) {
    let st = state.lock().unwrap();
    st.broadcast(&S2C::Notice { text: why.into() }, None);
    let _ = fs::remove_file(st.cfg.data_dir.join("server.pid"));
    let _ = fs::remove_file(st.cfg.data_dir.join("status.json"));
    let (opened_at, port) = (st.opened_at, st.cfg.port);
    drop(st);
    // Don't leave the port open for whatever comes next (it would close by itself, but later).
    if let Some(router) = opened_at {
        std::thread::spawn(move || crate::natpmp::close(router, port));
    }
    std::thread::sleep(Duration::from_millis(300));
    std::process::exit(0);
}

fn clean_channel_name(name: &str, kind: ChannelKind) -> String {
    let name = name.trim();
    match kind {
        ChannelKind::Text => name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_whitespace() { '-' } else { c })
            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
            .take(32)
            .collect(),
        ChannelKind::Voice => name.chars().filter(|c| !c.is_control()).take(32).collect(),
    }
}

fn on_message(state: &Arc<Mutex<State>>, id: u32, msg: C2S) {
    let mut st = state.lock().unwrap();
    let is_admin = st.conns.get(&id).map_or(false, |c| c.is_admin);
    match msg {
        C2S::Hello { .. } => {}
        C2S::Ping { t } => {
            if let Some(c) = st.conns.get(&id) {
                c.outbox.send(&S2C::Pong { t });
            }
        }
        C2S::Send { channel, text, emojis, sticker } => {
            let mut text: String = text.trim().chars().take(MAX_TEXT).collect();
            let sticker = sticker.filter(|s| crate::pictures::valid_id(&s.id) && !clean_emoji_name(&s.name).is_empty());
            if let Some(s) = &sticker {
                // Older versions show the sticker's name.
                text = format!(":{}:", clean_emoji_name(&s.name));
            }
            if text.is_empty() || !st.channels.iter().any(|c| c.id == channel) {
                return;
            }
            let Some(c) = st.conns.get_mut(&id) else { return };
            if !c.talk.may() {
                c.outbox.send(&S2C::Notice { text: "That was too fast, so your last message wasn't sent. Wait a moment.".into() });
                return;
            }
            let (name, account) = (c.profile.name.clone(), c.account.clone());
            let emojis = match &sticker {
                Some(s) => {
                    st.want_picture(&s.id, Some(id), None);
                    Vec::new()
                }
                None => st.emojis_for(id, &text, emojis),
            };
            let msg = ChatMessage {
                id: st.next_msg,
                channel,
                author: id,
                author_name: name,
                account,
                time: now_secs(),
                text,
                attachment: None,
                emojis,
                sticker,
            };
            st.next_msg += 1;
            st.post(msg);
        }
        C2S::UploadBegin { upload_id, channel, text, name, size, emojis } => {
            let going = st.conns.get(&id).map_or(0, |c| if c.uploads.contains_key(&upload_id) { MAX_UPLOADS } else { c.uploads.len() });
            let begun = if going >= MAX_UPLOADS { Err("Too many files at once".into()) } else { begin_upload(&mut st, channel, &name, &text, size, emojis) };
            match begun {
                Ok(up) => {
                    if let Some(c) = st.conns.get_mut(&id) {
                        c.uploads.insert(upload_id, up);
                    }
                    if size == 0 {
                        finish_upload(&mut st, id, upload_id);
                    }
                }
                Err(reason) => {
                    if let Some(c) = st.conns.get(&id) {
                        c.outbox.send(&S2C::UploadFailed { upload_id, reason });
                    }
                }
            }
        }
        C2S::FetchFile { file_id, request_id } => {
            let Some((outbox, downloads)) = st.conns.get(&id).map(|c| (c.outbox.clone(), c.downloads.clone())) else { return };
            let path = st.files_dir().join(file_id.to_string());
            drop(st);
            let ob = outbox.clone();
            if !downloads.add(Box::new(move || send_file(ob, path, request_id))) {
                outbox.send(&S2C::FileMissing { request_id });
            }
        }
        C2S::JoinCall { channel } => {
            if !st.channels.iter().any(|c| c.id == channel && c.kind == ChannelKind::Voice) {
                return;
            }
            if st.conns.get(&id).is_some_and(|c| c.call != Some(channel)) {
                st.out_of_call(id);
            }
            if let Some(c) = st.conns.get_mut(&id) {
                c.call = Some(channel);
            }
            st.member_updated(id);
        }
        C2S::LeaveCall => {
            st.out_of_call(id);
            st.member_updated(id);
        }
        C2S::VoiceState { muted, deafened } => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.muted = muted;
                c.deafened = deafened;
            }
            st.member_updated(id);
        }
        C2S::UpdateProfile { mut profile } => {
            profile.clean();
            if profile.name.is_empty() || st.conns.get(&id).is_some_and(|c| c.helper) {
                return;
            }
            if let Some(p) = &profile.look.picture {
                st.want_picture(p, Some(id), None);
            }
            let key = st.conns.get(&id).map(|c| c.account_key.clone()).unwrap_or_default();
            // Every device signed in with the same account shows the new profile.
            let ids: Vec<u32> = st
                .conns
                .values()
                .filter(|c| c.id == id || (!key.is_empty() && c.account_key == key && !c.helper))
                .map(|c| c.id)
                .collect();
            for i in &ids {
                if let Some(c) = st.conns.get_mut(i) {
                    c.profile = profile.clone();
                }
            }
            if !key.is_empty() {
                st.accounts.entry(key).or_default().profile = profile;
                st.save_accounts();
            }
            for i in ids {
                st.member_updated(i);
            }
        }
        C2S::UpdateContact { contact } => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.contact = contact.clean();
            }
            st.member_updated(id);
        }
        C2S::GetPicture { id: pic } => {
            let Some(path) = st.picture_path(&pic) else { return };
            let Some((outbox, downloads)) = st.conns.get(&id).map(|c| (c.outbox.clone(), c.downloads.clone())) else { return };
            if path.exists() {
                drop(st);
                downloads.add(Box::new(move || {
                    if let Some(bytes) = fs::read(path).ok().filter(|_| !outbox.is_closed()) {
                        send_picture(outbox, pic, bytes);
                    }
                }));
            } else {
                st.want_picture(&pic, None, Some(id));
            }
        }
        C2S::PicturePart { id: pic, at, size, data } => st.picture_part(id, &pic, at, size, &data),
        C2S::Relay { to, data } => {
            if data.len() <= MAX_RELAY {
                if let Some(c) = st.conns.get(&to).filter(|c| !c.web && c.outbox.queued(Lane::Bulk) < FILE_BACKLOG_LIMIT * 8) {
                    c.outbox.push(Lane::Bulk, encode_json(&S2C::Relay { from: id, data }));
                }
            }
        }
        C2S::AddEmoji { mut emoji } => {
            emoji.name = clean_emoji_name(&emoji.name);
            let Some((account, name)) = st.conns.get(&id).map(|c| (c.account.clone(), c.profile.name.clone())) else { return };
            let full = st.dressing.emojis.iter().filter(|e| e.sticker == emoji.sticker).count() >= MAX_EMOJIS;
            let taken = st.dressing.emojis.iter().any(|e| e.name == emoji.name && e.sticker == emoji.sticker);
            if emoji.name.is_empty() || full || taken || !crate::pictures::valid_id(&emoji.id) {
                if let Some(c) = st.conns.get(&id) {
                    let text = if full { "This server has no room for more.".to_string() } else { format!("This server already has a :{}:", emoji.name) };
                    c.outbox.send(&S2C::Notice { text });
                }
                return;
            }
            (emoji.by, emoji.by_name) = (account, name);
            let pic = emoji.id.clone();
            st.dressing.emojis.push(emoji);
            st.save_dressing();
            st.want_picture(&pic, Some(id), None);
            st.broadcast(&S2C::Emojis { emojis: st.dressing.emojis.clone() }, None);
        }
        C2S::RemoveEmoji { id: pic } => {
            let account = st.conns.get(&id).map(|c| c.account.clone()).unwrap_or_default();
            let before = st.dressing.emojis.len();
            // Whoever added it, or the host.
            st.dressing.emojis.retain(|e| e.id != pic || !(is_admin || (!account.is_empty() && e.by == account)));
            if st.dressing.emojis.len() != before {
                st.save_dressing();
                st.broadcast(&S2C::Emojis { emojis: st.dressing.emojis.clone() }, None);
            }
        }
        C2S::SetLook { mut look, icon } if is_admin => {
            look.clean();
            for p in look.picture.iter().chain(icon.iter()) {
                st.want_picture(p, Some(id), None);
            }
            st.dressing.look = look;
            st.dressing.icon = icon.filter(|i| crate::pictures::valid_id(i));
            st.save_dressing();
            st.broadcast(&S2C::Settings { settings: st.settings() }, None);
        }
        C2S::StartStream { info } => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.stream = Some(info);
                let viewers: Vec<u32> = c.viewers.iter().copied().collect();
                c.need_key.extend(viewers);
            }
            st.gops.insert(id, Gop::default());
            st.member_updated(id);
            st.notify_web_viewers(id);
        }
        C2S::StopStream => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.stream = None;
                c.viewers.clear();
                c.need_key.clear();
            }
            st.gops.remove(&id);
            st.member_updated(id);
        }
        C2S::StartCamera { info } => {
            let Some(c) = st.conns.get_mut(&id).filter(|c| c.call.is_some()) else { return };
            c.camera = Some(info);
            st.camera_gops.insert(id, Gop::default());
            st.member_updated(id);
        }
        C2S::StopCamera => {
            if st.camera_off(id) {
                st.member_updated(id);
            }
        }
        C2S::Cameras { users } => {
            let Some(me) = st.conns.get(&id) else { return };
            let users: HashSet<u32> = users.into_iter().filter(|u| *u != id && st.conns.get(u).is_some_and(|c| c.call.is_some() && c.call == me.call)).collect();
            let (mut wait, out) = (HashSet::new(), me.outbox.clone());
            for u in &users {
                if me.cameras.contains(u) {
                    wait.extend(me.cameras_wait.get(u));
                    continue;
                }
                // Everything since the last whole picture, to begin at once.
                match st.camera_gops.get(u).filter(|g| g.valid) {
                    Some(g) => g.packets.iter().for_each(|p| out.push(Lane::Video, p.clone())),
                    None => _ = wait.insert(*u),
                }
            }
            if let Some(c) = st.conns.get_mut(&id) {
                (c.cameras, c.cameras_wait) = (users, wait);
            }
        }
        C2S::Watch { user } => {
            let Some((my_outbox, web)) = st.conns.get(&id).map(|c| (c.outbox.clone(), c.web)) else { return };
            let gop_valid = st.gops.get(&user).map(|g| g.valid).unwrap_or(false);
            let Some(target) = st.conns.get_mut(&user) else { return };
            if target.stream.is_none() {
                return;
            }
            let new = id != user && target.viewers.insert(id);
            if web {
                st.notify_web_viewers(user);
            } else if gop_valid {
                target.need_key.remove(&id);
                if let Some(g) = st.gops.get(&user) {
                    for p in &g.packets {
                        my_outbox.push(Lane::Video, p.clone());
                    }
                }
            } else {
                target.need_key.insert(id);
            }
            if new {
                st.tell_viewer(user, id, true);
            }
        }
        C2S::Unwatch { user } => {
            let mut was = false;
            if let Some(target) = st.conns.get_mut(&user) {
                was = target.viewers.remove(&id);
                target.need_key.remove(&id);
            }
            st.notify_web_viewers(user);
            if was {
                st.tell_viewer(user, id, false);
            }
        }
        C2S::CreateChannel { name, kind } if is_admin => {
            let name = clean_channel_name(&name, kind);
            if name.is_empty() || st.channels.iter().any(|c| c.name == name && c.kind == kind) {
                return;
            }
            let ch = Channel { id: st.channels.iter().map(|c| c.id).max().unwrap_or(0) + 1, name, kind };
            st.channels.push(ch);
            st.save_channels();
            st.broadcast(&S2C::Channels { channels: st.channels.clone() }, None);
        }
        C2S::RenameChannel { id: ch, name } if is_admin => {
            let Some(kind) = st.channels.iter().find(|c| c.id == ch).map(|c| c.kind) else { return };
            let name = clean_channel_name(&name, kind);
            if name.is_empty() {
                return;
            }
            if let Some(c) = st.channels.iter_mut().find(|c| c.id == ch) {
                c.name = name;
            }
            st.save_channels();
            st.broadcast(&S2C::Channels { channels: st.channels.clone() }, None);
        }
        C2S::DeleteChannel { id: ch } if is_admin => {
            let Some(kind) = st.channels.iter().find(|c| c.id == ch).map(|c| c.kind) else { return };
            // Keep at least one text channel.
            if kind == ChannelKind::Text && st.channels.iter().filter(|c| c.kind == ChannelKind::Text).count() <= 1 {
                return;
            }
            st.channels.retain(|c| c.id != ch);
            let in_it: Vec<u32> = st.conns.values().filter(|c| c.call == Some(ch)).map(|c| c.id).collect();
            for i in in_it {
                st.out_of_call(i);
                st.member_updated(i);
            }
            st.save_channels();
            st.broadcast(&S2C::Channels { channels: st.channels.clone() }, None);
        }
        C2S::UpdateServer { name, max_upload_mb, password } if is_admin => {
            let name: String = name.trim().chars().filter(|c| !c.is_control()).take(48).collect();
            if !name.is_empty() {
                st.cfg.name = name;
            }
            st.cfg.max_upload_mb = max_upload_mb.clamp(1, 100_000);
            if let Some(p) = password {
                st.cfg.password = p;
            }
            st.save_config();
            let cfg = st.cfg.clone();
            write_status(&cfg, st.public_ip.clone(), st.public_port, &st.router);
            st.broadcast(&S2C::Settings { settings: st.settings() }, None);
        }
        C2S::GetGuests => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.wants_guests = true;
            }
            if let Some(c) = st.conns.get(&id) {
                c.outbox.send(&S2C::Guests { guests: st.guests_for(c) });
            }
        }
        C2S::MakeCode { admin, hours, label } if is_admin => {
            let answer = st.new_code(admin, None, hours, &label);
            st.tell(id, &answer);
        }
        C2S::MakeDeviceCode { account } => {
            // Only from a device that's proven to be theirs: a number alone must not lead to a key.
            let mine = st.conns.get(&id).filter(|c| c.is_local || !c.key.is_empty()).map(|c| c.account_key.clone()).unwrap_or_default();
            let account = match account {
                Some(a) if is_admin => guests::by_short(&st.accounts, &a),
                Some(_) => None,
                None => Some(mine),
            };
            let answer = match account.filter(|a| !a.is_empty() && !a.starts_with("device:") && st.accounts.get(a).is_some_and(|r| !r.removed && !r.keys.iter().any(|d| d.waiting))) {
                // One at a time, and not for long: it opens someone's account.
                Some(a) => {
                    st.book.passes.retain(|p| p.account.as_ref() != Some(&a));
                    let label = format!("{}'s new device", st.accounts[&a].profile.name);
                    st.new_code(false, Some(a), 1, &label)
                }
                None => S2C::CodeFailed { reason: "There's no such account to add a device to.".into() },
            };
            st.tell(id, &answer);
        }
        C2S::MakeAddressCode if is_admin => {
            let answer = match st.code(None) {
                Ok(code) => S2C::Code { code, until: 0, label: String::new() },
                Err(reason) => S2C::CodeFailed { reason },
            };
            st.tell(id, &answer);
        }
        C2S::CancelCode { id: code } if is_admin => {
            st.book.passes.retain(|p| p.key != code);
            st.guests_changed();
        }
        C2S::Approve { key, yes } if is_admin => {
            let who = st.accounts.iter().find(|(_, r)| r.keys.iter().any(|d| d.key == key && d.waiting)).map(|(a, _)| a.clone());
            let Some(a) = who else { return };
            if yes {
                if let Some(d) = st.accounts.get_mut(&a).and_then(|r| r.keys.iter_mut().find(|d| d.key == key)) {
                    d.waiting = false;
                }
            } else if let Some(r) = st.accounts.get_mut(&a) {
                r.keys.retain(|d| d.key != key);
                r.removed = r.keys.is_empty();
            }
            st.guests_changed();
        }
        C2S::RemoveDevice { key } => {
            let me = st.conns.get(&id).map(|c| (c.account_key.clone(), c.key.clone())).unwrap_or_default();
            let owner = st.accounts.iter().find(|(_, r)| r.keys.iter().any(|d| d.key == key)).map(|(a, _)| a.clone());
            let Some(a) = owner.filter(|a| is_admin || *a == me.0) else { return };
            if key == me.1 {
                st.tell(id, &S2C::Notice { text: "That's the device you're on. Remove it from another one.".into() });
                return;
            }
            if let Some(r) = st.accounts.get_mut(&a) {
                r.keys.retain(|d| d.key != key);
            }
            // Codes it may have made for itself go with it.
            st.book.passes.retain(|p| p.account.as_ref() != Some(&a));
            st.put_out(|c| c.key == key, "This device was taken off the server's guest list.");
            st.guests_changed();
        }
        C2S::RemovePerson { account } if is_admin => {
            let me = st.conns.get(&id).map(|c| c.account_key.clone()).unwrap_or_default();
            let Some(a) = guests::by_short(&st.accounts, &account).filter(|a| *a != me) else { return };
            if let Some(r) = st.accounts.get_mut(&a) {
                r.keys.clear();
                (r.admin, r.removed) = (false, true);
            }
            st.book.passes.retain(|p| p.account.as_ref() != Some(&a));
            st.put_out(|c| c.account_key == a, "The host took you off this server's guest list.");
            st.guests_changed();
        }
        C2S::SetAdmin { account, admin } if is_admin => {
            let me = st.conns.get(&id).map(|c| c.account_key.clone()).unwrap_or_default();
            let Some(a) = guests::by_short(&st.accounts, &account).filter(|a| *a != me) else { return };
            if let Some(r) = st.accounts.get_mut(&a).filter(|r| !r.removed) {
                r.admin = admin;
            }
            let ids: Vec<u32> = st.conns.values_mut().filter(|c| c.account_key == a && !c.is_local && !c.key.is_empty() && !c.helper).map(|c| {
                c.is_admin = admin;
                c.id
            }).collect();
            for i in ids {
                st.member_updated(i);
            }
            st.guests_changed();
        }
        C2S::SetDoor { approve, address } if is_admin => match guests::clean_address(&address) {
            Some(address) => {
                let moved = address != st.book.address;
                (st.book.approve, st.book.address) = (approve, address);
                if moved {
                    st.tell_addrs();
                }
                st.guests_changed();
            }
            None => st.tell(id, &S2C::Notice { text: "That doesn't look like an address.".into() }),
        },
        C2S::Shutdown => {
            let local = st.conns.get(&id).map_or(false, |c| c.is_local);
            if is_admin && local {
                drop(st);
                shutdown(state, "The host is shutting down.");
            }
        }
        _ => {}
    }
}

fn begin_upload(st: &mut State, channel: u32, name: &str, text: &str, size: u64, emojis: Vec<EmojiRef>) -> Result<Upload, String> {
    let max = st.cfg.max_upload_mb * 1024 * 1024;
    if size > max {
        return Err(format!("Files can be up to {} MB on this host", st.cfg.max_upload_mb));
    }
    if !st.channels.iter().any(|c| c.id == channel) {
        return Err("That channel no longer exists".into());
    }
    let coming: u64 = st.conns.values().flat_map(|c| c.uploads.values()).map(|u| u.size - u.received).sum();
    if !has_room(&st.cfg.data_dir, coming.saturating_add(size)) {
        return Err("The host's disk is almost full".into());
    }
    let file_id = st.next_file;
    st.next_file += 1;
    let path = st.files_dir().join(file_id.to_string());
    let file = File::create(&path).map_err(|e| format!("The host could not store the file: {e}"))?;
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(120)
        .collect();
    Ok(Upload {
        file_id,
        file,
        path,
        size,
        received: 0,
        channel,
        text: text.chars().take(MAX_TEXT).collect(),
        emojis,
        name: if name.is_empty() { "file".into() } else { name },
    })
}

fn finish_upload(st: &mut State, id: u32, upload_id: u64) {
    let Some(up) = st.conns.get_mut(&id).and_then(|c| c.uploads.remove(&upload_id)) else { return };
    post_upload(st, id, up);
    if let Some(c) = st.conns.get(&id) {
        c.outbox.send(&S2C::UploadDone { upload_id });
    }
}

fn post_upload(st: &mut State, id: u32, up: Upload) {
    let _ = up.file.sync_all();
    let Some((name, account)) = st.conns.get(&id).map(|c| (c.profile.name.clone(), c.account.clone())) else {
        return;
    };
    let emojis = st.emojis_for(id, &up.text, up.emojis);
    let msg = ChatMessage {
        id: st.next_msg,
        channel: up.channel,
        author: id,
        author_name: name,
        account,
        time: now_secs(),
        text: up.text,
        attachment: Some(Attachment {
            file_id: up.file_id,
            image: is_image_name(&up.name),
            name: up.name,
            size: up.size,
        }),
        emojis,
        sticker: None,
    };
    st.next_msg += 1;
    st.post(msg);
}

/// A whole file sent by a web browser over HTTP.
pub fn web_upload(
    state: &Arc<Mutex<State>>,
    token: &str,
    channel: u32,
    name: &str,
    text: &str,
    size: u64,
    body: &mut impl Read,
) -> Result<(), String> {
    let (id, mut up) = {
        let mut st = state.lock().unwrap();
        let id = *st.tokens.get(token).ok_or("Not signed in")?;
        (id, begin_upload(&mut st, channel, name, text, size, Vec::new())?)
    };
    if io::copy(&mut body.take(size), &mut up.file).ok() != Some(size) {
        let _ = fs::remove_file(&up.path);
        return Err("The upload broke off".into());
    }
    up.received = size;
    let mut st = state.lock().unwrap();
    post_upload(&mut st, id, up);
    Ok(())
}

/// The address the host typed in for this server, if any.
pub fn typed_address(state: &Arc<Mutex<State>>) -> String {
    state.lock().unwrap().book.address.clone()
}

/// What anyone may know about this server before joining (for connection tests).
pub fn public_info(state: &Arc<Mutex<State>>) -> String {
    let st = state.lock().unwrap();
    serde_json::json!({
        "app": "hearth",
        "name": st.cfg.name,
        "version": PROTOCOL_VERSION,
        "members": st.conns.len(),
        "password": !st.cfg.password.is_empty(),
    })
    .to_string()
}

/// A look's, emoji's or sticker's picture for a web browser.
pub fn web_picture(state: &Arc<Mutex<State>>, token: &str, pic: &str) -> Option<Vec<u8>> {
    let path = {
        let mut st = state.lock().unwrap();
        st.tokens.get(token)?;
        let p = st.picture_path(pic)?;
        if !p.exists() {
            st.want_picture(pic, None, None);
        }
        p
    };
    fs::read(path).ok()
}

/// Path of a stored file, if the web token is valid.
pub fn web_file(state: &Arc<Mutex<State>>, token: &str, file_id: u64) -> Option<PathBuf> {
    let st = state.lock().unwrap();
    st.tokens.get(token)?;
    let p = st.files_dir().join(file_id.to_string());
    p.exists().then_some(p)
}

fn on_file_data(state: &Arc<Mutex<State>>, id: u32, body: &[u8]) {
    if body.len() < 8 {
        return;
    }
    let upload_id = u64::from_be_bytes(body[..8].try_into().unwrap());
    let data = &body[8..];
    let mut st = state.lock().unwrap();
    let mut done = false;
    let mut failed = false;
    if let Some(up) = st.conns.get_mut(&id).and_then(|c| c.uploads.get_mut(&upload_id)) {
        if up.received + data.len() as u64 > up.size || up.file.write_all(data).is_err() {
            failed = true;
        } else {
            up.received += data.len() as u64;
            done = up.received >= up.size;
        }
    }
    if failed {
        if let Some(c) = st.conns.get_mut(&id) {
            if let Some(up) = c.uploads.remove(&upload_id) {
                let _ = fs::remove_file(up.path);
            }
            c.outbox.send(&S2C::UploadFailed { upload_id, reason: "The upload broke off".into() });
        }
    } else if done {
        finish_upload(&mut st, id, upload_id);
    }
}

fn send_file(outbox: Arc<Outbox>, path: PathBuf, request_id: u64) {
    if outbox.is_closed() {
        return;
    }
    let Ok(mut f) = File::open(&path) else {
        outbox.send(&S2C::FileMissing { request_id });
        return;
    };
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    outbox.send(&S2C::FileBegin { request_id, size });
    let mut buf = vec![0u8; FILE_CHUNK];
    let rid = request_id.to_be_bytes();
    loop {
        while outbox.queued(Lane::Bulk) > FILE_BACKLOG_LIMIT {
            if outbox.is_closed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        match f.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => outbox.push(Lane::Bulk, encode_packet(KIND_FILE, &[&rid, &buf[..n]])),
        }
    }
}

fn on_video(state: &Arc<Mutex<State>>, id: u32, body: &[u8]) {
    if body.is_empty() {
        return;
    }
    let key = body[0] & VIDEO_FLAG_KEY != 0;
    let mut st = state.lock().unwrap();
    if !st.conns.get(&id).map_or(false, |c| c.stream.is_some()) {
        return;
    }
    let packet = encode_packet(KIND_VIDEO, &[&id.to_be_bytes(), body]);
    let gop = st.gops.entry(id).or_default();
    gop.add(key, &packet);
    let viewers: Vec<(u32, Arc<Outbox>)> = {
        let me = &st.conns[&id];
        me.viewers
            .iter()
            .filter_map(|v| st.conns.get(v).filter(|c| !c.web).map(|c| (*v, c.outbox.clone())))
            .collect()
    };
    let me = st.conns.get_mut(&id).unwrap();
    for (v, ob) in viewers {
        if me.need_key.contains(&v) {
            if key {
                me.need_key.remove(&v);
                ob.push(Lane::Video, packet.clone());
            }
        } else if ob.queued(Lane::Video) > VIDEO_BACKLOG_LIMIT {
            me.need_key.insert(v);
        } else {
            ob.push(Lane::Video, packet.clone());
        }
    }
}

/// Someone's camera: to those in the same call who want it.
fn on_camera(state: &Arc<Mutex<State>>, id: u32, body: &[u8]) {
    let Some(flags) = body.first() else { return };
    let key = flags & VIDEO_FLAG_KEY != 0;
    let mut st = state.lock().unwrap();
    let Some(call) = st.conns.get(&id).filter(|c| c.camera.is_some()).and_then(|c| c.call) else { return };
    let packet = encode_packet(KIND_CAMERA, &[&id.to_be_bytes(), body]);
    st.camera_gops.entry(id).or_default().add(key, &packet);
    for c in st.conns.values_mut().filter(|c| c.call == Some(call) && c.cameras.contains(&id)) {
        if key {
            c.cameras_wait.remove(&id);
        } else if c.outbox.queued(Lane::Video) > VIDEO_BACKLOG_LIMIT {
            c.cameras_wait.insert(id);
        }
        if !c.cameras_wait.contains(&id) {
            c.outbox.push(Lane::Video, packet.clone());
        }
    }
}

fn on_jpeg(state: &Arc<Mutex<State>>, id: u32, body: &[u8]) {
    let st = state.lock().unwrap();
    let Some(me) = st.conns.get(&id) else { return };
    let packet = encode_packet(KIND_VIDEO_JPEG, &[&id.to_be_bytes(), body]);
    for v in &me.viewers {
        if let Some(c) = st.conns.get(v).filter(|c| c.web) {
            if c.outbox.queued(Lane::Video) < JPEG_BACKLOG_LIMIT {
                c.outbox.push(Lane::Video, packet.clone());
            }
        }
    }
}

/// 48 kHz -> 16 kHz for browsers (average of each three samples).
fn down3(pcm: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pcm.len() / 3 * 2);
    for c in pcm.chunks(3) {
        let v = c.iter().map(|&s| s as i32).sum::<i32>() / c.len() as i32;
        out.extend_from_slice(&(v as i16).to_le_bytes());
    }
    out
}

/// 16 kHz -> 48 kHz for desktop apps (straight-line in between).
fn up3(bytes: &[u8]) -> Vec<u8> {
    let s: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    let mut out = Vec::with_capacity(s.len() * 6);
    for i in 0..s.len() {
        let a = s[i] as i32;
        let b = *s.get(i + 1).unwrap_or(&s[i]) as i32;
        for k in 0..3 {
            let v = a + (b - a) * k / 3;
            out.extend_from_slice(&(v as i16).to_le_bytes());
        }
    }
    out
}

fn on_audio(state: &Arc<Mutex<State>>, id: u32, body: &[u8]) {
    if body.is_empty() {
        return;
    }
    let mut st = state.lock().unwrap();
    let Some(me) = st.conns.get(&id) else { return };
    let stream_sound = body[0] & AUDIO_FLAG_STREAM != 0;
    let codec = body[0] & !AUDIO_FLAG_STREAM;
    // Voice goes to the others in the same call; screen sound to the stream's viewers.
    let listeners: Vec<(Arc<Outbox>, bool)> = if stream_sound {
        if me.stream.is_none() {
            return;
        }
        me.viewers.iter().filter_map(|v| st.conns.get(v)).map(|c| (c.outbox.clone(), c.web)).collect()
    } else {
        let Some(call) = me.call else { return };
        // Muted people send no microphone sound (their own Hearth zeroes it); what still comes
        // is soundboard sound, which plays while muted too.
        st.conns
            .values()
            .filter(|c| c.id != id && c.call == Some(call) && !c.deafened)
            .map(|c| (c.outbox.clone(), c.web))
            .collect()
    };
    if listeners.is_empty() {
        return;
    }
    let flag = if stream_sound { AUDIO_FLAG_STREAM } else { 0 };
    let uid = id.to_be_bytes();
    let data = &body[1..];
    let native_packet = if codec == AUDIO_CODEC_PCM16K {
        encode_packet(KIND_AUDIO, &[&uid, &[AUDIO_CODEC_PCM | flag], &up3(data)])
    } else {
        encode_packet(KIND_AUDIO, &[&uid, body])
    };
    let web_packet = if listeners.iter().any(|(_, w)| *w) {
        let pcm16: Option<Vec<u8>> = match codec {
            AUDIO_CODEC_PCM16K => Some(data.to_vec()),
            AUDIO_CODEC_PCM => {
                let s: Vec<i16> = data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                Some(down3(&s))
            }
            _ => st
                .decoders
                .entry((id, stream_sound))
                .or_insert_with(crate::opus::Decoder::new)
                .as_mut()
                .and_then(|d| d.decode(data))
                .map(|p| down3(&p)),
        };
        pcm16.map(|p| encode_packet(KIND_AUDIO, &[&uid, &[AUDIO_CODEC_PCM16K | flag], &p]))
    } else {
        None
    };
    for (ob, web) in listeners {
        if ob.queued(Lane::Control) >= VOICE_BACKLOG_LIMIT {
            continue;
        }
        if web {
            if let Some(p) = &web_packet {
                ob.push(Lane::Control, p.clone());
            }
        } else {
            ob.push(Lane::Control, native_packet.clone());
        }
    }
}
