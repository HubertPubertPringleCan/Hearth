//! Private messages: two Hearths talking to each other without a server in between.
//!
//! They connect straight to each other over the private network (Tailscale). When there's no way
//! through but both are on the same server, that server passes the conversation on. Either way it's
//! encrypted between the two of them (see `Cipher`), so nobody on the way can read it, and it's
//! kept only on their two computers. Messages written while the other one is away are delivered as
//! soon as both are there.
//!
//! To the rest of the app a conversation is a `Client` like any server's, answered from here
//! instead of by a host: chat, files, emojis, calls and screen sharing all work the same way.

use crate::client::{Client, ConnStatus};
use crate::proto::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use ring::{aead, agreement, hkdf, rand, signature};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Where a Hearth listens for private messages. Only the private network gets an answer.
pub const PORT: u16 = 41078;
/// How a conversation's address starts, where servers have "host:port".
pub const PREFIX: &str = "dm:";
const MAGIC: &[u8; 10] = b"hearth-dm1";
/// The one channel of a conversation, and who's who in it.
pub const CHANNEL: u32 = 1;
pub const ME: u32 = 1;
pub const THEM: u32 = 2;
const MAX_FILE_MB: u64 = 500;
/// Files up to this size are fetched without being asked for.
const AUTO_FILE: u64 = 25 * 1024 * 1024;
const HISTORY: usize = 500;
/// No sign of life for this long: the connection is gone.
const SILENCE: Duration = Duration::from_secs(30);
const VIDEO_BACKLOG: usize = 16 * 1024 * 1024;
const FILE_BACKLOG: usize = 2 * 1024 * 1024;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn random_id() -> u64 {
    u64::from_be_bytes(random_bytes::<8>()) >> 1
}

// ---------------------------------------------------------------- what's kept on disk

/// One of a person's computers.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Device {
    key: String,
    #[serde(default)]
    addrs: Vec<String>,
    /// My messages up to this number have arrived there.
    #[serde(default)]
    acked: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Record {
    id: String,
    profile: Profile,
    /// Short public account, as told by a server we share.
    account: String,
    devices: Vec<Device>,
    /// Number of my last message.
    sent: u64,
    unread: u32,
    last: u64,
    blocked: bool,
    /// Listed even before the first message.
    added: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Line {
    /// My messages are numbered; theirs are 0.
    n: u64,
    uid: u64,
    msg: ChatMessage,
}

/// Who I am, as the other side sees it.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Card {
    pub profile: Profile,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub contact: Contact,
}

/// What two Hearths say to each other (inside the encryption).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type")]
enum Say {
    Msg {
        n: u64,
        uid: u64,
        time: u64,
        text: String,
        #[serde(default)]
        emojis: Vec<EmojiRef>,
        #[serde(default)]
        sticker: Option<EmojiRef>,
        #[serde(default)]
        file: Option<Attachment>,
    },
    Ack { n: u64 },
    /// Whether I'm in the conversation's call, and what I share there.
    State {
        call: bool,
        muted: bool,
        deafened: bool,
        stream: Option<StreamInfo>,
        #[serde(default)]
        camera: Option<StreamInfo>,
    },
    Watch { on: bool },
    Card { card: Card },
    GetFile { id: u64 },
    GetPicture { id: String },
    PicturePart { id: String, at: u32, size: u32, data: String },
    Ping { t: u64 },
    Pong { t: u64 },
}

// ---------------------------------------------------------------- encryption

/// Encrypts one direction of a connection. Every packet gets the next number, so nothing can be
/// repeated, left out or reordered without being noticed.
struct Cipher {
    key: aead::LessSafeKey,
    n: u64,
}

impl Cipher {
    fn new(key: &[u8; 32]) -> Self {
        Cipher { key: aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).expect("key length")), n: 0 }
    }

    fn nonce(&mut self) -> aead::Nonce {
        let mut b = [0u8; 12];
        b[4..].copy_from_slice(&self.n.to_be_bytes());
        self.n += 1;
        aead::Nonce::assume_unique_for_key(b)
    }

    fn seal(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        let nonce = self.nonce();
        self.key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut out).expect("packet size");
        out
    }

    fn open(&mut self, mut data: Vec<u8>) -> Option<Vec<u8>> {
        let nonce = self.nonce();
        let n = self.key.open_in_place(nonce, aead::Aad::empty(), &mut data).ok()?.len();
        data.truncate(n);
        Some(data)
    }
}

/// A way to pass packets to the other side and back: the direct connection, or a server's relay.
struct Pipe {
    send: Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>,
    recv: Box<dyn FnMut() -> io::Result<Vec<u8>> + Send>,
    close: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Serialize, Deserialize)]
struct Proof {
    key: String,
    signature: String,
    card: Card,
}

fn bad(e: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

struct HkdfLen;
impl hkdf::KeyType for HkdfLen {
    fn len(&self) -> usize {
        32
    }
}

/// Agree on fresh keys with the other side and prove to each other who we are: each signs the
/// one-time keys of this connection with their lasting key. `expect` lists the keys the other side
/// may have (empty: anyone).
fn handshake(pipe: &mut Pipe, starts: bool, id: &Ed25519KeyPair, card: Card, expect: &[String]) -> io::Result<(Cipher, Cipher, Proof)> {
    let rng = rand::SystemRandom::new();
    let mine = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng).map_err(|_| bad("no randomness"))?;
    let my_pub = mine.compute_public_key().map_err(|_| bad("key"))?;
    let mut hello = MAGIC.to_vec();
    hello.extend_from_slice(my_pub.as_ref());
    (pipe.send)(&hello)?;
    let theirs = (pipe.recv)()?;
    if theirs.len() != MAGIC.len() + 32 || !theirs.starts_with(MAGIC) {
        return Err(bad("that isn't Hearth, or it's another version"));
    }
    let their_pub = &theirs[MAGIC.len()..];
    let (a, b) = if starts { (my_pub.as_ref(), their_pub) } else { (their_pub, my_pub.as_ref()) };
    let both = [&MAGIC[..], a, b].concat();
    let (k1, k2) = agreement::agree_ephemeral(mine, &agreement::UnparsedPublicKey::new(&agreement::X25519, their_pub), |secret| {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &both).extract(secret);
        let key = |info: &[u8]| {
            let mut k = [0u8; 32];
            prk.expand(&[info], HkdfLen).and_then(|o| o.fill(&mut k)).expect("key length");
            k
        };
        (key(b"from the one who called"), key(b"from the one who answered"))
    })
    .map_err(|_| bad("key exchange failed"))?;
    let (mut out, mut inn) = if starts { (Cipher::new(&k1), Cipher::new(&k2)) } else { (Cipher::new(&k2), Cipher::new(&k1)) };
    let to_sign = |starts: bool| [if starts { &b"caller "[..] } else { &b"answerer "[..] }, &both].concat();
    let me = Proof { key: hex(id.public_key().as_ref()), signature: hex(id.sign(&to_sign(starts)).as_ref()), card };
    (pipe.send)(&out.seal(&serde_json::to_vec(&me)?))?;
    let them = inn.open((pipe.recv)()?).ok_or_else(|| bad("the encryption doesn't match"))?;
    let them: Proof = serde_json::from_slice(&them)?;
    let (key, sig) = (unhex(&them.key).unwrap_or_default(), unhex(&them.signature).unwrap_or_default());
    signature::UnparsedPublicKey::new(&signature::ED25519, &key).verify(&to_sign(!starts), &sig).map_err(|_| bad("they couldn't prove who they are"))?;
    if them.key == me.key {
        return Err(bad("that's this computer"));
    }
    if !expect.is_empty() && !expect.contains(&them.key) {
        return Err(bad("someone else answered"));
    }
    Ok((out, inn, them))
}

fn tcp_pipe(s: TcpStream) -> io::Result<Pipe> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(SILENCE))?;
    s.set_write_timeout(Some(SILENCE))?;
    let (mut w, mut r, c) = (s.try_clone()?, s.try_clone()?, s);
    Ok(Pipe {
        send: Box::new(move |d| {
            let mut p = Vec::with_capacity(d.len() + 4);
            p.extend_from_slice(&(d.len() as u32).to_be_bytes());
            p.extend_from_slice(d);
            w.write_all(&p)
        }),
        recv: Box::new(move || {
            let mut len = [0u8; 4];
            r.read_exact(&mut len)?;
            let len = u32::from_be_bytes(len) as usize;
            if len > MAX_PACKET {
                return Err(bad("packet too big"));
            }
            let mut d = vec![0u8; len];
            r.read_exact(&mut d)?;
            Ok(d)
        }),
        close: Arc::new(move || {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }),
    })
}

/// Relayed packets are cut into pieces: [connection u64][what u8][piece].
const PIECE: usize = 200 * 1024;
const R_OPEN: u8 = 0;
const R_MORE: u8 = 1;
const R_LAST: u8 = 2;
const R_CLOSE: u8 = 3;

fn relay_send(c: &Client, to: u32, sid: u64, what: u8, piece: &[u8]) {
    use base64::Engine;
    let mut d = Vec::with_capacity(piece.len() + 9);
    d.extend_from_slice(&sid.to_be_bytes());
    d.push(what);
    d.extend_from_slice(piece);
    let data = base64::engine::general_purpose::STANDARD.encode(d);
    c.outbox.push(Lane::Bulk, encode_json(&C2S::Relay { to, data }));
}

fn relay_pipe(c: Client, to: u32, sid: u64, rx: Receiver<(u8, Vec<u8>)>) -> Pipe {
    let (cs, cc) = (c.clone(), c.clone());
    Pipe {
        send: Box::new(move |d| {
            while cs.outbox.queued(Lane::Bulk) > FILE_BACKLOG * 4 {
                std::thread::sleep(Duration::from_millis(5));
            }
            if cs.outbox.is_closed() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let mut pieces = d.chunks(PIECE).peekable();
            while let Some(p) = pieces.next() {
                relay_send(&cs, to, sid, if pieces.peek().is_some() { R_MORE } else { R_LAST }, p);
            }
            Ok(())
        }),
        recv: Box::new(move || {
            let mut whole = Vec::new();
            let mut quiet = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok((R_CLOSE, _)) | Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok((what, p)) => {
                        quiet = Instant::now();
                        whole.extend_from_slice(&p);
                        if whole.len() > MAX_PACKET {
                            return Err(bad("packet too big"));
                        }
                        if what == R_LAST {
                            return Ok(whole);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if c.outbox.is_closed() || quiet.elapsed() > SILENCE {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                    }
                }
            }
        }),
        close: Arc::new(move || relay_send(&cc, to, sid, R_CLOSE, &[])),
    }
}

// ---------------------------------------------------------------- conversations

/// One live connection to one of a person's computers.
struct Session {
    key: String,
    direct: bool,
    /// Who called, to agree on which one to keep when both called at once.
    caller: String,
    outbox: Arc<Outbox>,
    close: Arc<dyn Fn() + Send + Sync>,
    ping: AtomicU64,
}

impl Session {
    fn say(&self, s: &Say) {
        self.outbox.send(s);
    }

    fn end(&self) {
        self.outbox.close();
        (self.close)();
    }
}

struct Upload {
    file: File,
    id: u64,
    size: u64,
    got: u64,
    name: String,
    text: String,
    emojis: Vec<EmojiRef>,
}

#[derive(Default, Clone, PartialEq)]
struct CallState {
    call: bool,
    muted: bool,
    deafened: bool,
    stream: Option<StreamInfo>,
    camera: Option<StreamInfo>,
    /// Watching the other one's stream.
    watching: bool,
}

struct Person {
    rec: Record,
    client: Client,
    sessions: Vec<Arc<Session>>,
    log: Vec<Line>,
    uids: HashSet<u64>,
    next_msg: u64,
    me: CallState,
    them: CallState,
    uploads: HashMap<u64, Upload>,
    /// Files being received: (file, bytes so far, size).
    receiving: HashMap<u64, (File, u64, u64)>,
    /// Files the chat wants to show, once they're here: (file, request).
    waiting: Vec<(u64, u64)>,
    /// My stream since its last key frame, so the other one can start watching at once.
    gop: Vec<Vec<u8>>,
    need_key: bool,
    camera_need_key: bool,
    next_try: Instant,
    wait: Duration,
    trying: bool,
    ringing: bool,
}

/// Someone on a server we're both connected to.
struct Around {
    client: Client,
    member: u32,
    account: String,
}

struct Hub {
    st: Mutex<State>,
    ctx: egui::Context,
    id: Ed25519KeyPair,
    key: String,
}

#[derive(Default)]
struct State {
    dir: PathBuf,
    card: Card,
    people: Vec<Person>,
    /// By key.
    around: HashMap<String, Vec<Around>>,
    relays: HashMap<(String, u32, u64), Sender<(u8, Vec<u8>)>>,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// How a person can be reached right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Link {
    Away,
    /// Through a server we're both on.
    Relayed,
    /// Computer to computer.
    Direct,
}

/// A conversation, for lists.
#[derive(Clone)]
pub struct Chat {
    pub id: String,
    pub profile: Profile,
    pub link: Link,
    pub ping: Option<u64>,
    pub unread: u32,
    pub last: u64,
    pub preview: String,
    /// My messages that haven't arrived yet.
    pub pending: usize,
    pub blocked: bool,
    pub ringing: bool,
}

fn load_key(dir: &std::path::Path) -> Option<Ed25519KeyPair> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = dir.join("key");
    if let Ok(k) = fs::read(&path) {
        return Ed25519KeyPair::from_pkcs8(&k).ok();
    }
    let k = Ed25519KeyPair::generate_pkcs8(&rand::SystemRandom::new()).ok()?;
    let mut f = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&path).ok()?;
    f.write_all(k.as_ref()).ok()?;
    Ed25519KeyPair::from_pkcs8(k.as_ref()).ok()
}

/// Start private messages. `port` None: only connections made from here.
pub fn start(profile: Profile, device: &str, port: Option<u16>, ctx: &egui::Context) {
    if HUB.get().is_some() {
        return;
    }
    let Some(hub) = open_hub(crate::settings::account_dir().join("dm"), profile, device, ctx) else {
        crate::settings::log_line("private messages: their folder or key can't be used");
        return;
    };
    if HUB.set(hub.clone()).is_err() {
        return;
    }
    if let Some(port) = port {
        listen(&hub, port);
    }
    std::thread::spawn(move || loop {
        hub.look_for_people();
        std::thread::sleep(Duration::from_millis(500));
    });
}

/// Everything kept in `dir`, ready to go.
fn open_hub(dir: PathBuf, profile: Profile, device: &str, ctx: &egui::Context) -> Option<Arc<Hub>> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(&dir).ok()?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    let id = load_key(&dir)?;
    let key = hex(id.public_key().as_ref());
    let card = Card { profile, device: device.to_string(), contact: Contact { key: key.clone(), addrs: Vec::new() } };
    let recs: Vec<Record> = fs::read_to_string(dir.join("people.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let hub = Arc::new(Hub { st: Mutex::new(State { dir, card, ..Default::default() }), ctx: ctx.clone(), id, key });
    {
        let mut st = hub.st.lock().unwrap();
        for r in recs {
            let p = hub.person(&st, r);
            st.people.push(p);
        }
    }
    Some(hub)
}

fn listen(hub: &Arc<Hub>, port: u16) {
        match TcpListener::bind(("::", port)).or_else(|_| TcpListener::bind(("0.0.0.0", port))) {
            Ok(l) => {
                let h = hub.clone();
                std::thread::spawn(move || {
                    for s in l.incoming().flatten() {
                        // Anyone else is hung up on before a single byte is read.
                        if s.peer_addr().is_ok_and(|a| crate::server::Access::PrivateNetwork.allows(&a.ip())) {
                            let h = h.clone();
                            std::thread::spawn(move || {
                                if let Ok(p) = tcp_pipe(s) {
                                    h.run(p, false, true, &[]);
                                }
                            });
                        }
                    }
                });
            }
            Err(e) => crate::settings::log_line(&format!("private messages: port {port} can't be used ({e})")),
        }
}

/// How others reach me privately, for servers to pass on.
pub fn my_contact() -> Option<Contact> {
    Some(HUB.get()?.st.lock().unwrap().card.contact.clone())
}

/// My addresses on the private networks changed. True when that's news.
pub fn set_addrs(addrs: Vec<String>) -> bool {
    let Some(h) = HUB.get() else { return false };
    let mut st = h.st.lock().unwrap();
    if st.card.contact.addrs == addrs {
        return false;
    }
    st.card.contact.addrs = addrs;
    st.tell_everyone();
    true
}

pub fn set_profile(p: Profile) {
    let Some(h) = HUB.get() else { return };
    let mut st = h.st.lock().unwrap();
    st.card.profile = p;
    st.tell_everyone();
    for p in &st.people {
        p.show_member(ME, &st.card.profile);
    }
}

pub fn list() -> Vec<Chat> {
    let Some(h) = HUB.get() else { return Vec::new() };
    let st = h.st.lock().unwrap();
    let mut out: Vec<Chat> = st.people.iter().filter(|p| p.rec.added || !p.log.is_empty()).map(Person::chat).collect();
    out.sort_by(|a, b| b.last.cmp(&a.last).then_with(|| a.profile.name.cmp(&b.profile.name)));
    out
}

pub fn chat(id: &str) -> Option<Chat> {
    HUB.get()?.st.lock().unwrap().people.iter().find(|p| p.rec.id == id).map(Person::chat)
}

/// The conversation with a person, for the chat screen.
pub fn client(id: &str) -> Option<Client> {
    HUB.get()?.st.lock().unwrap().people.iter().find(|p| p.rec.id == id).map(|p| p.client.clone())
}

pub fn clients() -> Vec<Client> {
    HUB.get().map(|h| h.st.lock().unwrap().people.iter().map(|p| p.client.clone()).collect()).unwrap_or_default()
}

/// Open a conversation with a member of a server. Returns its id.
pub fn open_with(m: &Member) -> Option<String> {
    let c = m.contact.clone()?;
    add(m.profile.clone(), &m.account, c)
}

/// Add someone (from a server's member list, or from their friend code). Returns their id.
pub fn add(profile: Profile, account: &str, contact: Contact) -> Option<String> {
    let h = HUB.get()?;
    let mut st = h.st.lock().unwrap();
    if contact.key == h.key || contact.clone().clean().is_none() {
        return None;
    }
    let i = h.find_or_make(&mut st, &contact.key, account, &profile);
    let p = &mut st.people[i];
    p.rec.added = true;
    p.rec.blocked = false;
    if let Some(d) = p.rec.devices.iter_mut().find(|d| d.key == contact.key) {
        if !contact.addrs.is_empty() {
            d.addrs = contact.addrs;
        }
    }
    p.hurry();
    let id = p.rec.id.clone();
    st.save();
    Some(id)
}

/// The conversation is on screen: its messages are read, and connecting is urgent.
pub fn read(id: &str) {
    let Some(h) = HUB.get() else { return };
    let mut st = h.st.lock().unwrap();
    let Some(p) = st.people.iter_mut().find(|p| p.rec.id == id) else { return };
    if p.sessions.is_empty() && p.wait > Duration::from_secs(5) {
        p.hurry();
    }
    if std::mem::take(&mut p.rec.unread) > 0 {
        st.save();
    }
}

pub fn stop_ringing(id: &str) {
    if let Some(h) = HUB.get() {
        h.st.lock().unwrap().people.iter_mut().filter(|p| p.rec.id == id).for_each(|p| p.ringing = false);
    }
}

pub fn set_blocked(id: &str, blocked: bool) {
    let Some(h) = HUB.get() else { return };
    let mut st = h.st.lock().unwrap();
    if let Some(p) = st.people.iter_mut().find(|p| p.rec.id == id) {
        p.rec.blocked = blocked;
        if blocked {
            p.ringing = false;
            p.sessions.drain(..).for_each(|s| s.end());
            p.other_left();
        } else {
            p.hurry();
        }
    }
    st.save();
}

/// Delete a conversation, with its messages and files on this computer.
pub fn delete(id: &str) {
    let Some(h) = HUB.get() else { return };
    let mut st = h.st.lock().unwrap();
    if let Some(i) = st.people.iter().position(|p| p.rec.id == id) {
        let p = st.people.remove(i);
        p.sessions.iter().for_each(|s| s.end());
        p.client.outbox.close();
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            let _ = fs::remove_dir_all(st.dir.join(id));
        }
    }
    st.save();
}

/// A server told us about one of its members.
pub fn seen(c: &Client, m: &Member) {
    let (Some(h), Some(contact)) = (HUB.get(), m.contact.clone()) else { return };
    if c.is_dm() || contact.key == h.key {
        return;
    }
    let mut st = h.st.lock().unwrap();
    let list = st.around.entry(contact.key.clone()).or_default();
    list.retain(|a| !a.client.outbox.is_closed() && !(a.client.addr == c.addr && a.member == m.id));
    list.push(Around { client: c.clone(), member: m.id, account: m.account.clone() });
    let known = |p: &Person| p.rec.devices.iter().any(|d| d.key == contact.key) || (!m.account.is_empty() && p.rec.account == m.account);
    if st.people.iter().any(known) {
        let i = h.find_or_make(&mut st, &contact.key, &m.account, &m.profile);
        let p = &mut st.people[i];
        let d = p.rec.devices.iter_mut().find(|d| d.key == contact.key);
        if let Some(d) = d.filter(|d| !contact.addrs.is_empty() && d.addrs != contact.addrs) {
            d.addrs = contact.addrs.clone();
        }
        if p.rec.profile != m.profile {
            p.rec.profile = m.profile.clone();
            p.show_member(THEM, &m.profile);
        }
        if p.sessions.is_empty() {
            p.hurry();
        }
        st.save();
    }
}

pub fn gone(c: &Client, member: u32) {
    if let Some(h) = HUB.get().filter(|_| !c.is_dm()) {
        let mut st = h.st.lock().unwrap();
        for l in st.around.values_mut() {
            l.retain(|a| !(a.client.addr == c.addr && a.member == member));
        }
        st.around.retain(|_, l| !l.is_empty());
        // Whatever ran over that server ends.
        st.relays.retain(|k, _| !(k.0 == c.addr && k.1 == member));
    }
}

/// Something a server passed on to us from another member.
pub fn relayed(c: &Client, from: u32, data: &str) {
    use base64::Engine;
    let Some(h) = HUB.get().filter(|_| !c.is_dm()) else { return };
    let Ok(d) = base64::engine::general_purpose::STANDARD.decode(data) else { return };
    if d.len() < 9 {
        return;
    }
    let (sid, what, piece) = (u64::from_be_bytes(d[..8].try_into().unwrap()), d[8], d[9..].to_vec());
    let place = (c.addr.clone(), from, sid);
    let mut st = h.st.lock().unwrap();
    if what == R_OPEN {
        if st.relays.keys().filter(|k| k.0 == c.addr && k.1 == from).count() >= 4 {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        st.relays.insert(place.clone(), tx);
        drop(st);
        let (h, c) = (h.clone(), c.clone());
        std::thread::spawn(move || {
            h.run(relay_pipe(c, from, sid, rx), false, false, &[]);
            h.st.lock().unwrap().relays.remove(&place);
        });
    } else if let Some(tx) = st.relays.get(&place) {
        let _ = tx.send((what, piece));
    }
}

// ---------------------------------------------------------------- friend codes

const CODE: &str = "hearth-friend1:";

/// What a friend needs to reach me without a server: who I am, where I am, and (optionally) a key
/// to my private network.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FriendCode {
    pub n: String,
    pub c: Contact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k: Option<String>,
}

pub fn encode_friend(c: &FriendCode) -> String {
    use base64::Engine;
    format!("{CODE}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(c).unwrap_or_default()))
}

pub fn decode_friend(text: &str) -> Option<FriendCode> {
    use base64::Engine;
    let start = text.find(CODE)?;
    let body: String = text[start + CODE.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let mut c: FriendCode = serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).ok()?).ok()?;
    c.c = c.c.clean()?;
    c.n = c.n.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    Some(c)
}

// ----------------------------------------------------------------

impl State {
    fn save(&self) {
        let recs: Vec<&Record> = self.people.iter().map(|p| &p.rec).collect();
        let (path, part) = (self.dir.join("people.json"), self.dir.join("people.json.part"));
        if let Ok(t) = serde_json::to_string_pretty(&recs) {
            if fs::write(&part, t).is_ok() {
                let _ = fs::rename(part, path);
            }
        }
    }

    fn tell_everyone(&self) {
        let card = Say::Card { card: self.card.clone() };
        self.people.iter().flat_map(|p| &p.sessions).for_each(|s| s.say(&card));
    }

    fn files(&self, id: &str) -> PathBuf {
        self.dir.join(id).join("files")
    }
}

impl Person {
    fn chat(&self) -> Chat {
        let best = self.best();
        let arrived = self.arrived();
        let last = self.log.last();
        let preview = last.map(|l| {
            let mut t = match (&l.msg.sticker, &l.msg.attachment) {
                (Some(_), _) => "Sticker".to_string(),
                (_, Some(a)) if l.msg.text.is_empty() => a.name.clone(),
                _ => l.msg.text.lines().next().unwrap_or("").chars().take(80).collect(),
            };
            if l.n > 0 {
                t.insert_str(0, "You: ");
            }
            t
        });
        Chat {
            id: self.rec.id.clone(),
            profile: self.rec.profile.clone(),
            link: best.map_or(Link::Away, |s| if s.direct { Link::Direct } else { Link::Relayed }),
            ping: best.map(|s| s.ping.load(Ordering::Relaxed)).filter(|p| *p != u64::MAX),
            unread: self.rec.unread,
            last: self.rec.last,
            preview: preview.unwrap_or_default(),
            pending: self.log.iter().rev().take_while(|l| l.n == 0 || l.n > arrived).filter(|l| l.n > 0).count(),
            blocked: self.rec.blocked,
            ringing: self.ringing,
        }
    }

    /// The connection to use: direct ones first.
    fn best(&self) -> Option<&Arc<Session>> {
        self.sessions.iter().find(|s| s.direct).or(self.sessions.first())
    }

    /// My messages up to this number have arrived somewhere.
    fn arrived(&self) -> u64 {
        self.rec.devices.iter().map(|d| d.acked).max().unwrap_or(0)
    }

    /// Try to connect right away.
    fn hurry(&mut self) {
        self.next_try = Instant::now();
        self.wait = Duration::from_secs(3);
    }

    fn state_of(&self, who: u32) -> &CallState {
        if who == ME {
            &self.me
        } else {
            &self.them
        }
    }

    /// Show the chat screen how someone in this conversation is doing.
    fn show_member(&self, who: u32, profile: &Profile) {
        let _ = self.client.on_message(S2C::MemberUpdated { member: self.member(who, profile) });
    }

    fn member(&self, who: u32, profile: &Profile) -> Member {
        let s = self.state_of(who);
        Member {
            id: who,
            profile: profile.clone(),
            account: if who == THEM { self.rec.id.clone() } else { String::new() },
            device: String::new(),
            call: s.call.then_some(CHANNEL),
            muted: s.muted,
            deafened: s.deafened,
            stream: s.stream.clone(),
            camera: s.camera.clone(),
            is_host: false,
            web: false,
            contact: None,
        }
    }

    fn other_left(&mut self) {
        self.them = CallState::default();
        self.receiving.clear();
        self.ringing = false;
        self.show_member(THEM, &self.rec.profile);
    }

    fn my_state(&self) -> Say {
        Say::State { call: self.me.call, muted: self.me.muted, deafened: self.me.deafened, stream: self.me.stream.clone(), camera: self.me.camera.clone() }
    }

    fn to_msg(l: &Line) -> Say {
        let m = &l.msg;
        Say::Msg { n: l.n, uid: l.uid, time: m.time, text: m.text.clone(), emojis: m.emojis.clone(), sticker: m.sticker.clone(), file: m.attachment.clone() }
    }

    /// Have the other side send a file of this conversation, unless it's here or on its way.
    fn ask_file(&mut self, files: &std::path::Path, s: &Session, id: u64) {
        let Some(size) = self.log.iter().rev().filter_map(|l| l.msg.attachment.as_ref()).find(|a| a.file_id == id).map(|a| a.size) else { return };
        if size > MAX_FILE_MB * 1024 * 1024 || self.receiving.contains_key(&id) || files.join(id.to_string()).exists() || fs::create_dir_all(files).is_err() {
            return;
        }
        if size == 0 {
            let _ = File::create(files.join(id.to_string()));
        } else if let Ok(f) = File::create(files.join(format!("{id}.part"))) {
            self.receiving.insert(id, (f, 0, size));
            s.say(&Say::GetFile { id });
        }
    }

    /// Add a message to the conversation: on disk, and on the chat screen.
    fn add_line(&mut self, dir: &std::path::Path, n: u64, uid: u64, mut msg: ChatMessage) {
        msg.id = self.next_msg;
        self.next_msg += 1;
        self.rec.last = self.rec.last.max(msg.time);
        let line = Line { n, uid, msg: msg.clone() };
        let d = dir.join(&self.rec.id);
        let _ = fs::create_dir_all(&d);
        if let (Ok(mut f), Ok(t)) = (OpenOptions::new().create(true).append(true).open(d.join("messages.jsonl")), serde_json::to_string(&line)) {
            let _ = writeln!(f, "{t}");
        }
        self.uids.insert(uid);
        self.log.push(line);
        let _ = self.client.on_message(S2C::Message { msg });
    }
}

impl Hub {
    fn person(self: &Arc<Self>, st: &State, rec: Record) -> Person {
        let mut log = Vec::new();
        if let Ok(t) = fs::read_to_string(st.dir.join(&rec.id).join("messages.jsonl")) {
            log.extend(t.lines().filter_map(|l| serde_json::from_str::<Line>(l).ok()));
        }
        let client = Client::idle(&format!("{PREFIX}{}", rec.id), self.ctx.clone());
        let p = Person {
            uids: log.iter().map(|l| l.uid).collect(),
            next_msg: log.last().map_or(1, |l| l.msg.id + 1),
            log,
            client,
            sessions: Vec::new(),
            me: CallState::default(),
            them: CallState::default(),
            uploads: HashMap::new(),
            receiving: HashMap::new(),
            waiting: Vec::new(),
            gop: Vec::new(),
            need_key: true,
            camera_need_key: true,
            next_try: Instant::now(),
            wait: Duration::from_secs(3),
            trying: false,
            ringing: false,
            rec,
        };
        let history = p.log.iter().skip(p.log.len().saturating_sub(HISTORY)).map(|l| l.msg.clone()).collect();
        let _ = p.client.on_message(S2C::Welcome {
            you: ME,
            settings: ServerSettings { name: p.rec.profile.name.clone(), max_upload_mb: MAX_FILE_MB, features: FEATURES, ..Default::default() },
            channels: vec![Channel { id: CHANNEL, name: p.rec.profile.name.clone(), kind: ChannelKind::Text }],
            members: vec![p.member(ME, &st.card.profile), p.member(THEM, &p.rec.profile)],
            history,
            is_admin: false,
            token: String::new(),
            emojis: Vec::new(),
        });
        // What the chat screen sends is answered here.
        let (h, c, id) = (self.clone(), p.client.clone(), p.rec.id.clone());
        std::thread::spawn(move || {
            while let Some(packet) = c.outbox.pop() {
                h.from_screen(&id, packet[4], &packet[5..]);
            }
        });
        p
    }

    /// The person with this key. A new key is a new person, unless a server we share says it
    /// belongs to someone we know.
    fn find_or_make(self: &Arc<Self>, st: &mut State, key: &str, account: &str, profile: &Profile) -> usize {
        if let Some(i) = st.people.iter().position(|p| p.rec.devices.iter().any(|d| d.key == key)) {
            if st.people[i].rec.account.is_empty() {
                st.people[i].rec.account = account.to_string();
            }
            return i;
        }
        if let Some(i) = (!account.is_empty()).then(|| st.people.iter().position(|p| p.rec.account == account)).flatten() {
            let p = &mut st.people[i];
            // Their other computer only gets what hasn't arrived anywhere yet.
            let acked = p.arrived();
            p.rec.devices.push(Device { key: key.to_string(), addrs: Vec::new(), acked });
            p.client.shared.lock().unwrap().notice(format!("{} is using Hearth on another computer: your messages go there too.", p.rec.profile.name));
            return i;
        }
        let mut profile = profile.clone();
        profile.clean();
        let rec = Record {
            id: key[..16].to_string(),
            profile,
            account: account.to_string(),
            devices: vec![Device { key: key.to_string(), ..Default::default() }],
            ..Default::default()
        };
        let p = self.person(st, rec);
        st.people.push(p);
        st.people.len() - 1
    }

    // ------------------------------------------------------------ connecting

    /// Try everyone who isn't connected and is due.
    fn look_for_people(self: &Arc<Self>) {
        let mut st = self.st.lock().unwrap();
        st.around.retain(|_, l| {
            l.retain(|a| !a.client.outbox.is_closed());
            !l.is_empty()
        });
        let State { people, around, relays, .. } = &mut *st;
        for p in people.iter_mut() {
            if p.rec.blocked || !(p.rec.added || !p.log.is_empty()) || p.trying || p.next_try > Instant::now() || p.sessions.iter().any(|s| s.direct) {
                continue;
            }
            p.next_try = Instant::now() + p.wait;
            p.wait = (p.wait * 2).min(Duration::from_secs(60));
            // Through a server: at hand immediately, and replaced once there's a direct way.
            for d in &p.rec.devices {
                let here = around.get(&d.key).and_then(|l| l.iter().find(|a| a.client.status() == ConnStatus::Connected));
                if let Some(a) = here.filter(|_| !p.sessions.iter().any(|s| s.key == d.key)) {
                    let sid = random_id();
                    let (tx, rx) = std::sync::mpsc::channel();
                    let place = (a.client.addr.clone(), a.member, sid);
                    relays.insert(place.clone(), tx);
                    let (h, c, to, expect) = (self.clone(), a.client.clone(), a.member, vec![d.key.clone()]);
                    std::thread::spawn(move || {
                        relay_send(&c, to, sid, R_OPEN, &[]);
                        h.run(relay_pipe(c, to, sid, rx), true, false, &expect);
                        h.st.lock().unwrap().relays.remove(&place);
                    });
                }
            }
            let addrs: Vec<(String, String)> = p.rec.devices.iter().flat_map(|d| d.addrs.iter().map(|a| (d.key.clone(), a.clone()))).collect();
            if addrs.is_empty() {
                continue;
            }
            p.trying = true;
            let (h, id) = (self.clone(), p.rec.id.clone());
            std::thread::spawn(move || {
                let tries: Vec<_> = addrs
                    .into_iter()
                    // Addresses come from others: only ever call the private network.
                    .filter(|(_, a)| crate::mesh::needs_network(a) || std::env::var("HEARTH_DM_ADDR").is_ok())
                    .map(|(key, a)| {
                        let h = h.clone();
                        std::thread::spawn(move || {
                            if let Ok(pipe) = crate::mesh::dial(&a, Duration::from_secs(6)).map_err(|_| ()).and_then(|s| tcp_pipe(s).map_err(|_| ())) {
                                std::thread::spawn(move || h.run(pipe, true, true, &[key]));
                            }
                        })
                    })
                    .collect();
                for t in tries {
                    let _ = t.join();
                }
                h.st.lock().unwrap().people.iter_mut().filter(|p| p.rec.id == id).for_each(|p| p.trying = false);
            });
        }
    }

    /// Run a connection from handshake to end.
    fn run(self: &Arc<Self>, mut pipe: Pipe, starts: bool, direct: bool, expect: &[String]) {
        let card = self.st.lock().unwrap().card.clone();
        let (mut out, mut inn, them) = match handshake(&mut pipe, starts, &self.id, card, expect) {
            Ok(r) => r,
            Err(_) => return (pipe.close)(),
        };
        let caller = if starts { self.key.clone() } else { them.key.clone() };
        let outbox = Arc::new(Outbox::default());
        let s = Arc::new(Session { key: them.key.clone(), direct, caller, outbox: outbox.clone(), close: pipe.close.clone(), ping: AtomicU64::new(u64::MAX) });
        if self.opened(&s, them.card) {
            let (s2, mut send) = (s.clone(), pipe.send);
            std::thread::spawn(move || {
                while let Some(p) = s2.outbox.pop() {
                    if send(&out.seal(&p[4..])).is_err() {
                        break;
                    }
                }
                s2.end();
            });
            let s3 = s.clone();
            std::thread::spawn(move || {
                while !s3.outbox.is_closed() {
                    s3.say(&Say::Ping { t: now_millis() });
                    std::thread::sleep(Duration::from_secs(5));
                }
            });
            while let Ok(p) = (pipe.recv)() {
                let Some(p) = inn.open(p).filter(|p| !p.is_empty()) else { break };
                if s.outbox.is_closed() {
                    break;
                }
                self.from_them(&s, p[0], &p[1..]);
            }
        }
        s.end();
        self.closed(&s);
    }

    /// A connection is ready: keep it, unless there's a better one already.
    fn opened(self: &Arc<Self>, s: &Arc<Session>, card: Card) -> bool {
        let mut st = self.st.lock().unwrap();
        // The account is what a server we share says it is, never what they claim themselves.
        let account = st.around.get(&s.key).and_then(|l| l.iter().map(|a| a.account.clone()).find(|a| !a.is_empty())).unwrap_or_default();
        let i = self.find_or_make(&mut st, &s.key, &account, &card.profile);
        let p = &mut st.people[i];
        if p.rec.blocked {
            return false;
        }
        // Both called at once: both keep the one from the same caller. (A repeated call replaces
        // the earlier one, which must have died.)
        if let Some(j) = p.sessions.iter().position(|o| o.key == s.key && o.direct == s.direct) {
            if p.sessions[j].caller < s.caller {
                return false;
            }
            p.sessions.remove(j).end();
        }
        if s.direct {
            p.sessions.retain(|o| {
                let keep = o.key != s.key;
                if !keep {
                    o.end();
                }
                keep
            });
        }
        p.sessions.push(s.clone());
        p.wait = Duration::from_secs(3);
        self.take_card(p, &s.key, card);
        let acked = p.rec.devices.iter().find(|d| d.key == s.key).map_or(0, |d| d.acked);
        for l in p.log.iter().filter(|l| l.n > acked) {
            s.say(&Person::to_msg(l));
        }
        s.say(&p.my_state());
        if p.me.watching {
            s.say(&Say::Watch { on: true });
        }
        // Files that never made it here.
        let files = st.files(&st.people[i].rec.id);
        let p = &mut st.people[i];
        let missing: Vec<u64> = p
            .log
            .iter()
            .rev()
            .take(200)
            .filter(|l| l.n == 0)
            .filter_map(|l| l.msg.attachment.as_ref())
            .filter(|a| a.size <= AUTO_FILE || p.waiting.iter().any(|w| w.0 == a.file_id))
            .map(|a| a.file_id)
            .collect();
        for id in missing {
            p.ask_file(&files, s, id);
        }
        st.save();
        self.ctx.request_repaint();
        true
    }

    fn closed(&self, s: &Arc<Session>) {
        let mut st = self.st.lock().unwrap();
        for p in &mut st.people {
            let n = p.sessions.len();
            p.sessions.retain(|o| !Arc::ptr_eq(o, s));
            if p.sessions.len() != n {
                p.hurry();
                if p.sessions.is_empty() {
                    p.other_left();
                    self.ctx.request_repaint();
                }
            }
        }
    }

    fn take_card(&self, p: &mut Person, key: &str, mut card: Card) {
        card.profile.clean();
        if let Some(d) = p.rec.devices.iter_mut().find(|d| d.key == key) {
            if let Some(c) = card.contact.clean().filter(|c| !c.addrs.is_empty()) {
                d.addrs = c.addrs;
            }
        }
        if !card.profile.name.is_empty() && card.profile != p.rec.profile {
            p.rec.profile = card.profile;
        }
        let mut s = p.client.shared.lock().unwrap();
        s.server_name = p.rec.profile.name.clone();
        if let Some(c) = s.channels.first_mut() {
            c.name = p.rec.profile.name.clone();
        }
        drop(s);
        p.show_member(THEM, &p.rec.profile);
    }

    // ------------------------------------------------------------ from the other side

    fn from_them(self: &Arc<Self>, s: &Arc<Session>, kind: u8, body: &[u8]) {
        let mut st = self.st.lock().unwrap();
        let dir = st.dir.clone();
        let Some(i) = st.people.iter().position(|p| p.sessions.iter().any(|o| Arc::ptr_eq(o, s))) else { return };
        let files = st.files(&st.people[i].rec.id);
        let p = &mut st.people[i];
        match kind {
            KIND_VIDEO | KIND_AUDIO => {
                // Only what was asked for: their voice while I'm in the call, their stream while
                // I'm watching.
                let stream = kind == KIND_VIDEO || body.first().is_some_and(|b| b & AUDIO_FLAG_STREAM != 0);
                if if stream { p.me.watching } else { p.me.call } {
                    let c = p.client.clone();
                    drop(st);
                    let _ = c.on_packet(kind, &[&THEM.to_be_bytes(), body].concat());
                }
                return;
            }
            KIND_CAMERA => {
                if p.me.call {
                    let c = p.client.clone();
                    drop(st);
                    let _ = c.on_packet(kind, &[&THEM.to_be_bytes(), body].concat());
                }
                return;
            }
            KIND_FILE if body.len() >= 8 => {
                let id = u64::from_be_bytes(body[..8].try_into().unwrap());
                let Some((f, got, size)) = p.receiving.get_mut(&id) else { return };
                *got += body.len() as u64 - 8;
                if *got > *size || f.write_all(&body[8..]).is_err() {
                    p.receiving.remove(&id);
                    return;
                }
                if *got == *size {
                    p.receiving.remove(&id);
                    let path = files.join(id.to_string());
                    let _ = fs::rename(files.join(format!("{id}.part")), &path);
                    let ready: Vec<u64> = p.waiting.iter().filter(|w| w.0 == id).map(|w| w.1).collect();
                    p.waiting.retain(|w| w.0 != id);
                    let c = p.client.clone();
                    drop(st);
                    for r in ready {
                        show_file(c.clone(), path.clone(), r);
                    }
                }
                return;
            }
            KIND_JSON => {}
            _ => return,
        }
        let Ok(say) = serde_json::from_slice::<Say>(body) else { return };
        match say {
            Say::Ping { t } => return s.say(&Say::Pong { t }),
            Say::Pong { t } => {
                let ms = now_millis().saturating_sub(t);
                s.ping.store(ms, Ordering::Relaxed);
                p.client.shared.lock().unwrap().ping_ms = Some(ms);
                return;
            }
            Say::Msg { n, uid, time, text, emojis, sticker, file } => {
                s.say(&Say::Ack { n });
                if p.uids.contains(&uid) {
                    return;
                }
                let file = file.map(|f| Attachment { name: f.name.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(120).collect(), ..f });
                let fetch = file.as_ref().filter(|f| f.size <= AUTO_FILE).map(|f| f.file_id);
                let msg = ChatMessage {
                    id: 0,
                    channel: CHANNEL,
                    author: THEM,
                    author_name: p.rec.profile.name.clone(),
                    account: p.rec.id.clone(),
                    // A clock that's ahead doesn't push the conversation around.
                    time: time.min(now_secs()),
                    text: text.chars().take(4000).collect(),
                    attachment: file,
                    emojis: emojis.into_iter().filter(|e| crate::pictures::valid_id(&e.id)).take(50).collect(),
                    sticker: sticker.filter(|e| crate::pictures::valid_id(&e.id)),
                };
                p.rec.unread += 1;
                p.add_line(&dir, 0, uid, msg);
                if let Some(id) = fetch {
                    p.ask_file(&files, s, id);
                }
            }
            Say::Ack { n } => {
                if let Some(d) = p.rec.devices.iter_mut().find(|d| d.key == s.key) {
                    d.acked = d.acked.max(n);
                }
            }
            Say::State { call, muted, deafened, stream, camera } => {
                let was = p.them.clone();
                p.them = CallState { call, muted, deafened, stream, camera: camera.filter(|_| call), watching: was.watching };
                p.ringing = call && !p.me.call && (p.ringing || !was.call);
                if was == p.them {
                    return;
                }
                p.show_member(THEM, &p.rec.profile);
                self.ctx.request_repaint();
                return;
            }
            Say::Watch { on } => {
                p.them.watching = on;
                p.need_key = p.gop.is_empty();
                if on {
                    for g in &p.gop {
                        s.outbox.push(Lane::Video, g.clone());
                    }
                }
                return;
            }
            Say::Card { card } => self.take_card(p, &s.key, card),
            Say::GetFile { id } => {
                // Only files of this conversation are in its folder.
                let (path, out) = (files.join(id.to_string()), s.outbox.clone());
                std::thread::spawn(move || {
                    let Ok(mut f) = File::open(path) else { return };
                    let mut buf = vec![0u8; FILE_CHUNK / 2];
                    while let Ok(n @ 1..) = f.read(&mut buf) {
                        while out.queued(Lane::Bulk) > FILE_BACKLOG {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if out.is_closed() {
                            return;
                        }
                        out.push(Lane::Bulk, encode_packet(KIND_FILE, &[&id.to_be_bytes(), &buf[..n]]));
                    }
                });
                return;
            }
            Say::GetPicture { id } => {
                let out = s.outbox.clone();
                std::thread::spawn(move || {
                    let Some(bytes) = crate::pictures::read(&id) else { return };
                    for (at, size, data) in crate::pictures::parts(&bytes) {
                        out.push(Lane::Bulk, encode_json(&Say::PicturePart { id: id.clone(), at, size, data }));
                    }
                });
                return;
            }
            Say::PicturePart { id, at, size, data } => {
                let c = p.client.clone();
                drop(st);
                let _ = c.on_message(S2C::PicturePart { id, at, size, data });
                return;
            }
        }
        st.save();
        self.ctx.request_repaint();
    }

    // ------------------------------------------------------------ from the chat screen

    fn from_screen(self: &Arc<Self>, id: &str, kind: u8, body: &[u8]) {
        let mut st = self.st.lock().unwrap();
        let (dir, files, card) = (st.dir.clone(), st.files(id), st.card.clone());
        let Some(p) = st.people.iter_mut().find(|p| p.rec.id == id) else { return };
        match kind {
            KIND_VIDEO => {
                let Some(flags) = body.first() else { return };
                let key = flags & VIDEO_FLAG_KEY != 0;
                let packet = encode_packet(KIND_VIDEO, &[body]);
                if key {
                    p.gop.clear();
                }
                if key || !p.gop.is_empty() {
                    p.gop.push(packet.clone());
                }
                if p.gop.iter().map(|g| g.len()).sum::<usize>() > 2 * VIDEO_BACKLOG {
                    p.gop.clear();
                }
                if !p.them.watching {
                    return;
                }
                let Some(out) = p.best().map(|s| s.outbox.clone()) else { return };
                if key {
                    p.need_key = false;
                } else if out.queued(Lane::Video) > VIDEO_BACKLOG {
                    p.need_key = true;
                }
                if !p.need_key {
                    out.push(Lane::Video, packet);
                }
                return;
            }
            KIND_CAMERA => {
                let key = body.first().is_some_and(|f| f & VIDEO_FLAG_KEY != 0);
                let Some(out) = p.best().map(|s| s.outbox.clone()).filter(|_| p.them.call) else {
                    p.camera_need_key = true;
                    return;
                };
                p.camera_need_key = !key && (p.camera_need_key || out.queued(Lane::Video) > VIDEO_BACKLOG);
                if !p.camera_need_key {
                    out.push(Lane::Video, encode_packet(KIND_CAMERA, &[body]));
                }
                return;
            }
            KIND_AUDIO => {
                let stream = body.first().is_some_and(|b| b & AUDIO_FLAG_STREAM != 0);
                if if stream { p.them.watching } else { p.them.call && !p.them.deafened } {
                    if let Some(s) = p.best() {
                        s.outbox.push(Lane::Control, encode_packet(KIND_AUDIO, &[body]));
                    }
                }
                return;
            }
            KIND_FILE if body.len() >= 8 => {
                let up_id = u64::from_be_bytes(body[..8].try_into().unwrap());
                let Some(u) = p.uploads.get_mut(&up_id) else { return };
                u.got += body.len() as u64 - 8;
                if u.file.write_all(&body[8..]).is_err() || u.got > u.size {
                    p.uploads.remove(&up_id);
                    let _ = p.client.on_message(S2C::UploadFailed { upload_id: up_id, reason: "It couldn't be saved here.".into() });
                    return;
                }
                if u.got < u.size {
                    return;
                }
                self.upload_done(p, &dir, &files, &card, up_id);
                st.save();
                return;
            }
            KIND_JSON => {}
            _ => return,
        }
        let Ok(msg) = serde_json::from_slice::<C2S>(body) else { return };
        match msg {
            C2S::Send { text, emojis, sticker, .. } => {
                let mut text: String = text.trim().chars().take(4000).collect();
                if let Some(s) = &sticker {
                    text = format!(":{}:", s.name);
                }
                if !text.is_empty() {
                    self.write(p, &dir, &card, text, emojis, sticker, None);
                }
            }
            C2S::UploadBegin { upload_id, text, name, size, emojis, .. } => {
                let fid = random_id();
                let _ = fs::create_dir_all(&files);
                let file = File::create(files.join(format!("{fid}.part")));
                match file {
                    Ok(file) if size <= MAX_FILE_MB * 1024 * 1024 => {
                        p.uploads.insert(upload_id, Upload { file, id: fid, size, got: 0, name, text, emojis });
                        if size == 0 {
                            self.upload_done(p, &dir, &files, &card, upload_id);
                        }
                    }
                    other => {
                        let reason = other.err().map(|e| e.to_string()).unwrap_or_else(|| format!("Files can be up to {MAX_FILE_MB} MB"));
                        let _ = p.client.on_message(S2C::UploadFailed { upload_id, reason });
                    }
                }
            }
            C2S::FetchFile { file_id, request_id } => {
                let path = files.join(file_id.to_string());
                if path.exists() {
                    show_file(p.client.clone(), path, request_id);
                } else {
                    // Shown once it's here.
                    p.waiting.push((file_id, request_id));
                    if let Some(s) = p.best().cloned() {
                        p.ask_file(&files, &s, file_id);
                    }
                }
            }
            C2S::GetPicture { id } => {
                if let Some(s) = p.best() {
                    s.say(&Say::GetPicture { id });
                }
                return;
            }
            C2S::Watch { .. } | C2S::Unwatch { .. } => {
                let on = matches!(msg, C2S::Watch { .. });
                p.me.watching = on;
                if let Some(s) = p.best() {
                    s.say(&Say::Watch { on });
                }
                return;
            }
            C2S::JoinCall { .. } | C2S::LeaveCall | C2S::VoiceState { .. } | C2S::StartStream { .. } | C2S::StopStream | C2S::StartCamera { .. } | C2S::StopCamera => {
                match msg {
                    C2S::JoinCall { .. } => {
                        p.me.call = true;
                        p.ringing = false;
                    }
                    C2S::LeaveCall => (p.me.call, p.me.camera) = (false, None),
                    C2S::StartCamera { info } => (p.me.camera, p.camera_need_key) = (Some(info), true),
                    C2S::StopCamera => p.me.camera = None,
                    C2S::VoiceState { muted, deafened } => (p.me.muted, p.me.deafened) = (muted, deafened),
                    C2S::StartStream { info } => {
                        p.me.stream = Some(info);
                        p.gop.clear();
                        p.need_key = true;
                    }
                    _ => {
                        p.me.stream = None;
                        p.gop.clear();
                    }
                }
                p.show_member(ME, &card.profile);
                let state = p.my_state();
                p.sessions.iter().for_each(|s| s.say(&state));
                return;
            }
            _ => return,
        }
        st.save();
    }

    /// Write a message: kept here, sent to every computer of theirs that's connected.
    #[allow(clippy::too_many_arguments)]
    fn write(&self, p: &mut Person, dir: &std::path::Path, card: &Card, text: String, emojis: Vec<EmojiRef>, sticker: Option<EmojiRef>, file: Option<Attachment>) {
        p.rec.sent += 1;
        let msg = ChatMessage {
            id: 0,
            channel: CHANNEL,
            author: ME,
            author_name: card.profile.name.clone(),
            account: String::new(),
            time: now_secs(),
            text,
            attachment: file,
            emojis,
            sticker,
        };
        p.add_line(dir, p.rec.sent, random_id(), msg);
        if let Some(l) = p.log.last() {
            let say = Person::to_msg(l);
            p.sessions.iter().for_each(|s| s.say(&say));
        }
        if p.sessions.is_empty() {
            p.hurry();
        }
    }

    fn upload_done(&self, p: &mut Person, dir: &std::path::Path, files: &std::path::Path, card: &Card, up_id: u64) {
        let Some(u) = p.uploads.remove(&up_id) else { return };
        let _ = fs::rename(files.join(format!("{}.part", u.id)), files.join(u.id.to_string()));
        let file = Attachment { file_id: u.id, image: crate::server::is_image_name(&u.name), name: u.name, size: u.size };
        self.write(p, dir, card, u.text, u.emojis, None, Some(file));
        let _ = p.client.on_message(S2C::UploadDone { upload_id: up_id });
    }
}

/// Hand a file of the conversation to the chat screen, as a server would.
fn show_file(c: Client, path: PathBuf, request_id: u64) {
    std::thread::spawn(move || {
        let Ok(mut f) = File::open(&path) else {
            let _ = c.on_message(S2C::FileMissing { request_id });
            return;
        };
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = c.on_message(S2C::FileBegin { request_id, size });
        let mut buf = vec![0u8; FILE_CHUNK];
        while let Ok(n @ 1..) = f.read(&mut buf) {
            let _ = c.on_packet(KIND_FILE, &[&request_id.to_be_bytes(), &buf[..n]].concat());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub(name: &str) -> Arc<Hub> {
        let dir = std::env::temp_dir().join(format!("hearth-dm-{}-{name}-{}", std::process::id(), random_id()));
        open_hub(dir, Profile { name: name.into(), ..Default::default() }, "test", &egui::Context::default()).unwrap()
    }

    /// `h` knows someone with this key. Returns the conversation's id.
    fn know(h: &Arc<Hub>, other: &Arc<Hub>, name: &str) -> String {
        let mut st = h.st.lock().unwrap();
        let i = h.find_or_make(&mut st, &other.key, "", &Profile { name: name.into(), ..Default::default() });
        st.people[i].rec.id.clone()
    }

    fn pipes() -> (Pipe, Pipe) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (tcp_pipe(a).unwrap(), tcp_pipe(l.accept().unwrap().0).unwrap())
    }

    fn join(a: &Arc<Hub>, b: &Arc<Hub>) {
        let (pa, pb) = pipes();
        let (a2, b2, key) = (a.clone(), b.clone(), b.key.clone());
        std::thread::spawn(move || a2.run(pa, true, true, &[key]));
        std::thread::spawn(move || b2.run(pb, false, true, &[]));
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        for _ in 0..400 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never happened: {what}");
    }

    fn with<R>(h: &Arc<Hub>, id: &str, f: impl FnOnce(&mut Person) -> R) -> R {
        f(h.st.lock().unwrap().people.iter_mut().find(|p| p.rec.id == id).unwrap())
    }

    fn say(h: &Arc<Hub>, id: &str, text: &str) {
        with(h, id, |p| p.client.clone()).send(&C2S::Send { channel: CHANNEL, text: text.into(), emojis: Vec::new(), sticker: None });
    }

    fn texts(h: &Arc<Hub>, id: &str) -> Vec<String> {
        with(h, id, |p| p.client.shared.lock().unwrap().messages.get(&CHANNEL).map(|m| m.iter().map(|m| m.text.clone()).collect()).unwrap_or_default())
    }

    #[test]
    fn messages_wait_arrive_once_and_survive_a_restart() {
        let (a, b) = (hub("Ann"), hub("Ben"));
        let (ben, ann) = (know(&a, &b, "Ben"), know(&b, &a, "?"));
        // Written while Ben is away.
        say(&a, &ben, "one");
        say(&a, &ben, "two");
        until("kept here", || texts(&a, &ben).len() == 2);
        assert_eq!(with(&a, &ben, |p| p.chat().pending), 2);
        join(&a, &b);
        until("delivered", || texts(&b, &ann) == ["one", "two"]);
        until("confirmed", || with(&a, &ben, |p| p.chat().pending) == 0);
        // Ben sees who Ann really is, not what was guessed.
        assert_eq!(with(&b, &ann, |p| p.rec.profile.name.clone()), "Ann");
        say(&b, &ann, "three");
        until("answered", || texts(&a, &ben) == ["one", "two", "three"]);
        assert_eq!((with(&a, &ben, |p| p.rec.unread), with(&b, &ann, |p| p.rec.unread)), (1, 2));
        // Connecting again doesn't deliver anything twice.
        with(&a, &ben, |p| p.sessions.iter().for_each(|s| s.end()));
        until("gone", || with(&b, &ann, |p| p.sessions.is_empty()) && with(&a, &ben, |p| p.sessions.is_empty()));
        say(&b, &ann, "four");
        join(&b, &a);
        until("again", || texts(&a, &ben) == ["one", "two", "three", "four"]);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(texts(&b, &ann).len(), 4);
        // Everything is on disk, readable only by its owner.
        let dir = b.st.lock().unwrap().dir.clone();
        let again = open_hub(dir.clone(), Profile::default(), "test", &egui::Context::default()).unwrap();
        assert_eq!((again.key == b.key, texts(&again, &ann)), (true, texts(&b, &ann)));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(dir.join("key")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        for h in [a, b] {
            let _ = fs::remove_dir_all(&h.st.lock().unwrap().dir);
        }
    }

    #[test]
    fn files_and_calls_go_through() {
        let (a, b) = (hub("Ann"), hub("Ben"));
        let (ben, ann) = (know(&a, &b, "Ben"), know(&b, &a, "Ann"));
        join(&a, &b);
        until("connected", || with(&a, &ben, |p| p.sessions.len()) == 1 && with(&b, &ann, |p| p.sessions.len()) == 1);
        let data: Vec<u8> = (0..700_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let file = std::env::temp_dir().join(format!("hearth-dm-file-{}", random_id()));
        fs::write(&file, &data).unwrap();
        with(&a, &ben, |p| p.client.clone()).upload(file.clone(), CHANNEL, "look".into(), Vec::new());
        let got = || {
            let st = b.st.lock().unwrap();
            let p = st.people.iter().find(|p| p.rec.id == ann).unwrap();
            let id = p.log.last()?.msg.attachment.as_ref()?.file_id;
            fs::read(st.files(&ann).join(id.to_string())).ok()
        };
        until("the file is there", || got().as_ref() == Some(&data));
        // Ann joins the call: it rings at Ben's, until he joins too.
        with(&a, &ben, |p| p.client.clone()).send(&C2S::JoinCall { channel: CHANNEL });
        until("ringing", || with(&b, &ann, |p| p.ringing));
        with(&b, &ann, |p| p.client.clone()).send(&C2S::JoinCall { channel: CHANNEL });
        until("both in the call", || with(&a, &ben, |p| p.client.shared.lock().unwrap().members.values().filter(|m| m.call.is_some()).count()) == 2);
        assert!(!with(&b, &ann, |p| p.ringing));
        // Ann's camera shows at Ben's, and goes off with the call.
        let info = StreamInfo { width: 64, height: 64, fps: 30, kbps: 500, encoder: "x".into(), audio: false };
        let camera = || with(&b, &ann, |p| p.client.shared.lock().unwrap().members.get(&THEM).is_some_and(|m| m.camera.is_some()));
        with(&a, &ben, |p| p.client.clone()).send(&C2S::StartCamera { info });
        until("the camera is there", camera);
        with(&a, &ben, |p| p.client.clone()).send(&C2S::LeaveCall);
        until("it's off", || !camera());
        with(&a, &ben, |p| p.client.clone()).send(&C2S::JoinCall { channel: CHANNEL });
        until("back in the call", || with(&b, &ann, |p| p.them.call));
        // The connection breaks: Ben is out of the call at Ann's.
        with(&b, &ann, |p| p.sessions.iter().for_each(|s| s.end()));
        until("out of it", || with(&a, &ben, |p| !p.them.call && p.sessions.is_empty()));
        let _ = fs::remove_file(file);
        for h in [a, b] {
            let _ = fs::remove_dir_all(&h.st.lock().unwrap().dir);
        }
    }

    #[test]
    fn strangers_and_the_blocked_stay_out() {
        let (a, b, eve) = (hub("Ann"), hub("Ben"), hub("Eve"));
        let ben = know(&a, &b, "Ben");
        // Eve answers where Ben was expected.
        let (pa, pe) = pipes();
        let (e2, a2, key) = (eve.clone(), a.clone(), b.key.clone());
        std::thread::spawn(move || e2.run(pe, false, true, &[]));
        a2.run(pa, true, true, &[key]);
        assert!(with(&a, &ben, |p| p.sessions.is_empty()));
        assert_eq!(a.st.lock().unwrap().people.len(), 1);
        // Someone who's blocked gets no connection.
        with(&a, &ben, |p| p.rec.blocked = true);
        let ann = know(&b, &a, "Ann");
        say(&b, &ann, "hello?");
        join(&b, &a);
        std::thread::sleep(Duration::from_millis(300));
        assert!(texts(&a, &ben).is_empty() && with(&a, &ben, |p| p.sessions.is_empty()));
        for h in [a, b, eve] {
            let _ = fs::remove_dir_all(&h.st.lock().unwrap().dir);
        }
    }

    #[test]
    fn packets_cant_be_changed_repeated_or_reordered() {
        let (mut out, mut inn) = (Cipher::new(&[7; 32]), Cipher::new(&[7; 32]));
        let (one, two) = (out.seal(b"one"), out.seal(b"two"));
        assert!(!one.windows(3).any(|w| w == b"one"));
        assert_eq!(inn.open(one.clone()).as_deref(), Some(&b"one"[..]));
        assert_eq!(inn.open(one), None, "repeated");
        let mut inn = Cipher::new(&[7; 32]);
        assert_eq!(inn.open(two), None, "out of order");
        let mut bent = Cipher::new(&[7; 32]).seal(b"one");
        bent[1] ^= 1;
        assert_eq!(Cipher::new(&[7; 32]).open(bent), None, "changed");
    }

    #[test]
    fn friend_codes_come_back_as_they_were() {
        let c = FriendCode { n: "Ann".into(), c: Contact { key: "ab".repeat(32), addrs: vec!["100.64.0.7:41078".into()] }, k: None };
        let back = decode_friend(&format!("add me: {} !", encode_friend(&c))).unwrap();
        assert_eq!((back.n, back.c, back.k), (c.n, c.c, c.k));
        assert!(decode_friend("hearth-friend1:nonsense").is_none());
    }
}
