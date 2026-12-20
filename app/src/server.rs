//! The host: a small headless server that keeps members, chat history, files and relays
//! voice and screen-share video. It never re-encodes video, so it stays light: video is only
//! forwarded to the people actually watching a stream. The same port also serves the web
//! app (for phones and browsers) over HTTP and WebSocket.

use crate::proto::*;
use crate::web;
use serde::{Deserialize, Serialize};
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
/// Largest avatar picture accepted (base64 text).
const MAX_AVATAR: usize = 96 * 1024;

/// Who may connect to a server at all. Anyone else is dropped before a single byte is read.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Access {
    /// Only devices on your private network (Tailscale) and this computer.
    #[default]
    PrivateNetwork,
    /// Your private network plus devices on your home network.
    HomeNetwork,
    /// Anyone who can reach the port, including the internet.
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

    pub fn label(&self) -> &'static str {
        match self {
            Access::PrivateNetwork => "Private network only (Tailscale)",
            Access::HomeNetwork => "Private network + home Wi-Fi",
            Access::Internet => "Anyone on the internet (open port)",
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
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct AccountRecord {
    profile: Profile,
    devices: Vec<String>,
    admin: bool,
}

struct Upload {
    file_id: u64,
    file: File,
    path: PathBuf,
    size: u64,
    received: u64,
    channel: u32,
    text: String,
    name: String,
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
    is_admin: bool,
    is_local: bool,
    web: bool,
    viewers: HashSet<u32>,
    need_key: HashSet<u32>,
    uploads: HashMap<u64, Upload>,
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
            is_host: self.is_admin,
            web: self.web,
        }
    }
}

#[derive(Default)]
struct Gop {
    packets: Vec<Vec<u8>>,
    bytes: usize,
    valid: bool,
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
    log: Option<File>,
    accounts: HashMap<String, AccountRecord>,
    /// Web sessions: token -> member id.
    tokens: HashMap<String, u32>,
    /// Voice decoders for web listeners, per (speaker, stream sound).
    decoders: HashMap<(u32, bool), Option<crate::opus::Decoder>>,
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
        }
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
        if let Ok(s) = serde_json::to_string_pretty(&self.accounts) {
            let _ = fs::write(self.cfg.data_dir.join("accounts.json"), s);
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

    fn unwatch_all(&mut self, id: u32) {
        let streamers: Vec<u32> =
            self.conns.values().filter(|c| c.viewers.contains(&id)).map(|c| c.id).collect();
        for s in streamers {
            if let Some(c) = self.conns.get_mut(&s) {
                c.viewers.remove(&id);
                c.need_key.remove(&id);
            }
            self.notify_web_viewers(s);
        }
    }
}

pub fn is_image_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|e| lower.ends_with(e))
}

/// The address other computers on the home network use to reach this one.
pub fn lan_ip() -> String {
    // The address of a real network connection (Wi-Fi or cable). VPN tunnels, Tailscale and
    // virtual-machine bridges are skipped: their addresses mean nothing to other computers.
    let mut best: Option<std::net::Ipv4Addr> = None;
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
                        best = Some(ip);
                    }
                }
                cur = ifa.ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    if let Some(ip) = best {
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

/// Accounts are stored by a one-way fingerprint of the number, never the number itself.
pub fn account_key(number: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("hearth-account:{number}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn load_state(cfg: ServerConfig) -> State {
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
    let accounts = fs::read_to_string(dir.join("accounts.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let log = OpenOptions::new().create(true).append(true).open(&log_path).ok();
    let state = State {
        cfg,
        conns: HashMap::new(),
        next_conn: 1,
        channels,
        history,
        next_msg,
        next_file,
        gops: HashMap::new(),
        log,
        accounts,
        tokens: HashMap::new(),
        decoders: HashMap::new(),
    };
    state.save_channels();
    state
}

fn write_status(cfg: &ServerConfig, public_ip: Option<String>, upnp: &str) {
    let status = ServerStatus {
        pid: std::process::id(),
        name: cfg.name.clone(),
        port: cfg.port,
        lan_ip: lan_ip(),
        public_ip,
        upnp: upnp.into(),
        started: now_secs(),
        access: cfg.access,
    };
    if let Ok(s) = serde_json::to_string_pretty(&status) {
        let _ = fs::write(cfg.data_dir.join("status.json"), s);
    }
}

/// Ask the home router to forward the port (UPnP) and keep the lease fresh.
fn upnp_loop(cfg: ServerConfig) {
    loop {
        let result = (|| -> Result<Option<String>, String> {
            let gw = igd_next::search_gateway(Default::default()).map_err(|e| e.to_string())?;
            let local: IpAddr = lan_ip().parse().map_err(|_| "no local address".to_string())?;
            gw.add_port(
                igd_next::PortMappingProtocol::TCP,
                cfg.port,
                SocketAddr::new(local, cfg.port),
                3600,
                "Hearth host",
            )
            .map_err(|e| e.to_string())?;
            Ok(gw.get_external_ip().ok().map(|ip| ip.to_string()))
        })();
        match result {
            Ok(ip) => {
                println!("UPnP: port {} forwarded, public address {:?}", cfg.port, ip);
                write_status(&cfg, ip, "forwarded");
            }
            Err(e) => {
                println!("UPnP failed: {e}");
                write_status(&cfg, None, &format!("failed: {e}"));
            }
        }
        std::thread::sleep(Duration::from_secs(30 * 60));
    }
}

pub fn run_server(cfg: ServerConfig) -> io::Result<()> {
    fs::create_dir_all(&cfg.data_dir)?;
    let listener = TcpListener::bind(("::", cfg.port)).or_else(|_| TcpListener::bind(("0.0.0.0", cfg.port)))?;
    fs::write(cfg.data_dir.join("server.pid"), std::process::id().to_string())?;
    // Router forwarding only makes sense (and is only allowed) for internet servers.
    let mut cfg = cfg;
    cfg.upnp &= cfg.access == Access::Internet;
    write_status(&cfg, None, if cfg.upnp { "trying" } else { "off" });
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
    if cfg.upnp {
        let c = cfg.clone();
        std::thread::spawn(move || upnp_loop(c));
    }
    let access = cfg.access;
    let port = cfg.port;
    let state = Arc::new(Mutex::new(load_state(cfg)));
    state.lock().unwrap().save_config();
    // People arriving through the Hearth network come in here (this computer only); they are
    // always guests, never the host.
    match TcpListener::bind(("127.0.0.1", crate::mesh::mesh_port(port))) {
        Ok(guest) => {
            let st = state.clone();
            std::thread::spawn(move || {
                for s in guest.incoming().flatten() {
                    let st = st.clone();
                    std::thread::spawn(move || {
                        let _ = route_conn(st, s, true);
                    });
                }
            });
            // Offer this server on the Hearth network when it's set up on this computer.
            std::thread::spawn(move || {
                if crate::mesh::dir().join("state").exists() && crate::mesh::ensure_running().is_ok() {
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
                if !s.peer_addr().map_or(false, |a| access.allows(&a.ip())) {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                    continue;
                }
                let st = state.clone();
                std::thread::spawn(move || {
                    let _ = route_conn(st, s, false);
                });
            }
            Err(e) => eprintln!("accept failed: {e}"),
        }
    }
    Ok(())
}

/// Desktop apps speak the binary protocol; browsers start with an HTTP request.
fn route_conn(state: Arc<Mutex<State>>, stream: TcpStream, guest: bool) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut head = [0u8; 4];
    let n = stream.peek(&mut head)?;
    if n >= 3 && (head.starts_with(b"GET") || head.starts_with(b"POS") || head.starts_with(b"HEA") || head.starts_with(b"OPT")) {
        return web::handle_http(state, stream, guest);
    }
    handle_native(state, stream, guest)
}

/// Register a member after their hello. Returns their id, or a reason to refuse.
pub fn admit(
    state: &Arc<Mutex<State>>,
    outbox: &Arc<Outbox>,
    hello: C2S,
    is_local: bool,
    web: bool,
) -> Result<u32, String> {
    let C2S::Hello { mut profile, password, version, account, device } = hello else {
        return Err("Not a Hearth app".into());
    };
    let mut st = state.lock().unwrap();
    if version != PROTOCOL_VERSION {
        return Err("This host runs a different version of Hearth. Update the app on both sides.".into());
    }
    if !st.cfg.password.is_empty() && password != st.cfg.password && !is_local {
        return Err("Wrong password".into());
    }
    let number = clean_account_number(&account);
    let key = if number.len() >= 8 { account_key(&number) } else { String::new() };
    let public = key.chars().take(8).collect::<String>();
    profile.name = profile.name.trim().chars().filter(|c| !c.is_control()).take(32).collect();
    if profile.name.is_empty() {
        profile.name = "Guest".into();
    }
    if profile.avatar.as_ref().map_or(false, |a| a.len() > MAX_AVATAR) {
        profile.avatar = None;
    }
    profile.status = profile.status.chars().take(80).collect();
    let device: String = device.trim().chars().filter(|c| !c.is_control()).take(40).collect();
    let mut is_admin = is_local;
    if !key.is_empty() {
        let rec = st.accounts.entry(key.clone()).or_default();
        rec.profile = profile.clone();
        if !device.is_empty() && !rec.devices.contains(&device) {
            rec.devices.push(device.clone());
        }
        // Whoever hosts from this computer stays an admin from any of their devices.
        if is_local {
            rec.admin = true;
        }
        is_admin |= rec.admin;
        st.save_accounts();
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
        is_admin,
        is_local,
        web,
        viewers: HashSet::new(),
        need_key: HashSet::new(),
        uploads: HashMap::new(),
    };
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
    });
    st.broadcast(&S2C::MemberJoined { member }, Some(id));
    Ok(id)
}

/// Forget a member and anything half-finished.
pub fn leave(state: &Arc<Mutex<State>>, id: u32) {
    let mut st = state.lock().unwrap();
    st.unwatch_all(id);
    if let Some(conn) = st.conns.remove(&id) {
        for (_, up) in conn.uploads {
            drop(up.file);
            let _ = fs::remove_file(up.path);
        }
        conn.outbox.close();
    }
    st.gops.remove(&id);
    st.tokens.retain(|_, v| *v != id);
    st.decoders.retain(|(u, _), _| *u != id);
    for c in st.conns.values_mut() {
        c.viewers.remove(&id);
        c.need_key.remove(&id);
    }
    st.broadcast(&S2C::MemberLeft { id }, None);
}

fn handle_native(state: Arc<Mutex<State>>, stream: TcpStream, guest: bool) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    let is_local = peer.ip().to_canonical().is_loopback() && !guest;
    let outbox = Arc::new(Outbox::default());
    {
        let ob = outbox.clone();
        let w = stream.try_clone()?;
        std::thread::spawn(move || {
            ob.run_writer(&w);
            let _ = w.shutdown(std::net::Shutdown::Both);
        });
    }
    let _closer = crate::proto::CloseOnDrop(outbox.clone());
    let mut reader = BufReader::with_capacity(256 * 1024, stream.try_clone()?);
    let (kind, body) = read_packet(&mut reader)?;
    stream.set_read_timeout(None)?;
    let hello = if kind == KIND_JSON { serde_json::from_slice::<C2S>(&body).ok() } else { None };
    // A bare shutdown request from this computer (used by the app to stop a host).
    if let Some(C2S::Shutdown) = hello {
        if is_local {
            shutdown(&state);
        }
        return Ok(());
    }
    let admitted = match hello {
        Some(h) => admit(&state, &outbox, h, is_local, false),
        None => Err("Not a Hearth app".to_string()),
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
    match kind {
        KIND_JSON => {
            if let Ok(msg) = serde_json::from_slice::<C2S>(body) {
                on_message(state, id, msg);
            }
        }
        KIND_VIDEO => on_video(state, id, body),
        KIND_VIDEO_JPEG => on_jpeg(state, id, body),
        KIND_AUDIO => on_audio(state, id, body),
        KIND_FILE => on_file_data(state, id, body),
        _ => {}
    }
}

fn shutdown(state: &Arc<Mutex<State>>) {
    let st = state.lock().unwrap();
    st.broadcast(&S2C::Notice { text: "The host is shutting down.".into() }, None);
    let _ = fs::remove_file(st.cfg.data_dir.join("server.pid"));
    let _ = fs::remove_file(st.cfg.data_dir.join("status.json"));
    drop(st);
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
        C2S::Send { channel, text } => {
            let text: String = text.trim().chars().take(MAX_TEXT).collect();
            if text.is_empty() || !st.channels.iter().any(|c| c.id == channel) {
                return;
            }
            let Some((name, account)) = st.conns.get(&id).map(|c| (c.profile.name.clone(), c.account.clone())) else {
                return;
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
            };
            st.next_msg += 1;
            st.post(msg);
        }
        C2S::UploadBegin { upload_id, channel, text, name, size } => {
            match begin_upload(&mut st, id, channel, &name, &text, size) {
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
            let Some(outbox) = st.conns.get(&id).map(|c| c.outbox.clone()) else { return };
            let path = st.files_dir().join(file_id.to_string());
            drop(st);
            std::thread::spawn(move || send_file(outbox, path, request_id));
        }
        C2S::JoinCall { channel } => {
            if !st.channels.iter().any(|c| c.id == channel && c.kind == ChannelKind::Voice) {
                return;
            }
            if let Some(c) = st.conns.get_mut(&id) {
                c.call = Some(channel);
            }
            st.member_updated(id);
        }
        C2S::LeaveCall => {
            if let Some(c) = st.conns.get_mut(&id) {
                c.call = None;
            }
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
            profile.name = profile.name.trim().chars().filter(|c| !c.is_control()).take(32).collect();
            if profile.name.is_empty() {
                return;
            }
            if profile.avatar.as_ref().map_or(false, |a| a.len() > MAX_AVATAR) {
                profile.avatar = None;
            }
            profile.status = profile.status.chars().take(80).collect();
            let key = st.conns.get(&id).map(|c| c.account_key.clone()).unwrap_or_default();
            // Every device signed in with the same account shows the new profile.
            let ids: Vec<u32> = st
                .conns
                .values()
                .filter(|c| c.id == id || (!key.is_empty() && c.account_key == key))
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
        C2S::Watch { user } => {
            let Some((my_outbox, web)) = st.conns.get(&id).map(|c| (c.outbox.clone(), c.web)) else { return };
            let gop_valid = st.gops.get(&user).map(|g| g.valid).unwrap_or(false);
            let Some(target) = st.conns.get_mut(&user) else { return };
            if target.stream.is_none() {
                return;
            }
            target.viewers.insert(id);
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
        }
        C2S::Unwatch { user } => {
            if let Some(target) = st.conns.get_mut(&user) {
                target.viewers.remove(&id);
                target.need_key.remove(&id);
            }
            st.notify_web_viewers(user);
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
                if let Some(c) = st.conns.get_mut(&i) {
                    c.call = None;
                }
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
            write_status(&cfg, None, if cfg.upnp { "trying" } else { "off" });
            st.broadcast(&S2C::Settings { settings: st.settings() }, None);
        }
        C2S::Shutdown => {
            let local = st.conns.get(&id).map_or(false, |c| c.is_local);
            if is_admin && local {
                drop(st);
                shutdown(state);
            }
        }
        _ => {}
    }
}

fn begin_upload(st: &mut State, _id: u32, channel: u32, name: &str, text: &str, size: u64) -> Result<Upload, String> {
    let max = st.cfg.max_upload_mb * 1024 * 1024;
    if size > max {
        return Err(format!("Files can be up to {} MB on this host", st.cfg.max_upload_mb));
    }
    if !st.channels.iter().any(|c| c.id == channel) {
        return Err("That channel no longer exists".into());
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
        (id, begin_upload(&mut st, id, channel, name, text, size)?)
    };
    let mut buf = vec![0u8; 64 * 1024];
    let mut left = size;
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = body.read(&mut buf[..want]).map_err(|e| e.to_string())?;
        if n == 0 {
            let _ = fs::remove_file(&up.path);
            return Err("The upload broke off".into());
        }
        up.file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        left -= n as u64;
    }
    up.received = size;
    let mut st = state.lock().unwrap();
    post_upload(&mut st, id, up);
    Ok(())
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
    if key {
        gop.packets.clear();
        gop.bytes = 0;
        gop.valid = true;
    }
    if gop.valid {
        gop.bytes += packet.len();
        gop.packets.push(packet.clone());
        if gop.bytes > GOP_CACHE_LIMIT {
            gop.packets.clear();
            gop.bytes = 0;
            gop.valid = false;
        }
    }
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
