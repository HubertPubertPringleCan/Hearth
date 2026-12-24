//! The door of a server: how people get in without a private network around them.
//!
//! Every device and every server has a lasting secret key. A server only talks to devices on its
//! guest list, or holding a one-time pass from one of its codes. A connection starts like this:
//!
//! 1. The device sends one sealed message of a fixed size, the knock. Making it takes the server's
//!    public key (which is only in its codes) and the device's secret key, and the pass's secret
//!    when it uses one. Anything else gets no answer at all: the server hangs up.
//! 2. Then the two set up TLS 1.3, each accepting one single key from the other: the server's from
//!    the code, the device's from the knock. That gives fresh keys to every connection, and
//!    everything after it is encrypted and protected against changes, repeats and gaps.
//!
//! Nothing a stranger sends is looked at any further than the seal of the knock.

use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use ring::{aead, hkdf};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring as provider, verify_tls13_signature_with_raw_key, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{CertificateError, ClientConfig, ClientConnection, Connection, DigitallySignedStruct, DistinguishedName, ServerConfig, ServerConnection, SignatureScheme};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr, Shutdown, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How a knock starts. As the length of a plain packet this would be far too big, and no web
/// request starts like it, so the three can't be mixed up.
pub const MAGIC: &[u8; 4] = b"HRT1";
const NONCE: usize = 32;
/// time, device key, its signature, pass key, its signature
const INSIDE: usize = 8 + 32 + 64 + 32 + 64;
const KNOCK: usize = 4 + NONCE + INSIDE + 16;
/// Clocks may be this far apart (seconds). Copies of a knock are refused for as long.
const CLOCKS: u64 = 24 * 3600;
/// Time for the whole knock, and for the whole TLS handshake.
const PATIENCE: Duration = Duration::from_secs(6);

pub type Key = [u8; 32];
pub type Pass = [u8; 16];

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    SystemRandom::new().fill(&mut b).map_err(|_| io::Error::other("no randomness"))?;
    Ok(b)
}

fn bad(e: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

// ---------------------------------------------------------------- keys

/// The lasting key of a device or a server.
pub struct Identity {
    pair: Ed25519KeyPair,
    tls: Arc<CertifiedKey>,
}

impl Identity {
    /// The key in this file, made on first use. A file that can't be used is an error: it's never
    /// replaced, as that would silently turn this into someone else.
    pub fn load(path: &Path) -> io::Result<Identity> {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::read(path) {
            Ok(k) => return Self::from_pkcs8(&k),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let k = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| io::Error::other("no randomness"))?;
        // Written whole under another name first, so a crash can't leave half a key.
        let tmp = path.with_extension(format!("new{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp)?;
        f.write_all(k.as_ref())?;
        f.sync_all()?;
        // Another Hearth may have made one meanwhile: the first one counts.
        let linked = std::fs::hard_link(&tmp, path);
        let _ = std::fs::remove_file(&tmp);
        match linked {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
            _ => Self::from_pkcs8(&std::fs::read(path)?),
        }
    }

    fn from_pkcs8(k: &[u8]) -> io::Result<Identity> {
        let pair = Ed25519KeyPair::from_pkcs8(k).map_err(|_| bad("the key file is damaged"))?;
        let key = provider::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(k.to_vec())).map_err(|_| bad("the key file is damaged"))?;
        let public = CertificateDer::from(key.public_key().ok_or_else(|| bad("key"))?.to_vec());
        Ok(Identity { pair, tls: Arc::new(CertifiedKey::new(vec![public], key)) })
    }

    pub fn public(&self) -> Key {
        self.pair.public_key().as_ref().try_into().expect("Ed25519 keys have 32 bytes")
    }
}

pub fn new_pass() -> io::Result<Pass> {
    random()
}

fn pass_pair(pass: &Pass) -> Ed25519KeyPair {
    use sha2::{Digest, Sha256};
    let seed: [u8; 32] = Sha256::digest([&b"hearth pass 1"[..], pass].concat()).into();
    Ed25519KeyPair::from_seed_unchecked(&seed).expect("seed length")
}

/// What a server remembers of a pass: enough to recognise it, not to use it.
pub fn pass_public(pass: &Pass) -> Key {
    pass_pair(pass).public_key().as_ref().try_into().expect("Ed25519 keys have 32 bytes")
}

// ---------------------------------------------------------------- the knock

/// Who's at the door: proven, not just claimed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub device: Key,
    /// The pass they hold (see `pass_public`).
    pub pass: Option<Key>,
}

fn knock_seal(server: &Key, nonce: &[u8]) -> aead::LessSafeKey {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, nonce).extract(server);
    let okm = prk.expand(&[b"hearth knock 1"], &aead::CHACHA20_POLY1305).expect("length");
    aead::LessSafeKey::new(aead::UnboundKey::from(okm))
}

/// Used once per key: every knock has its own.
fn zero_nonce() -> aead::Nonce {
    aead::Nonce::assume_unique_for_key([0; 12])
}

fn signed_part(who: &str, server: &Key, nonce: &[u8], time: &[u8], device: &[u8], pass: &[u8]) -> Vec<u8> {
    [b"hearth knock 1 ", who.as_bytes(), b" ", &server[..], nonce, time, device, pass].concat()
}

fn make_knock(id: &Identity, server: &Key, pass: Option<&Pass>, now: u64) -> io::Result<Vec<u8>> {
    let nonce: [u8; NONCE] = random()?;
    let time = now.to_be_bytes();
    let device = id.public();
    let pair = pass.map(pass_pair);
    let pass_key: Key = pass.map(pass_public).unwrap_or_default();
    let mut inside = Vec::with_capacity(INSIDE + 16);
    inside.extend_from_slice(&time);
    inside.extend_from_slice(&device);
    inside.extend_from_slice(id.pair.sign(&signed_part("device", server, &nonce, &time, &device, &pass_key)).as_ref());
    inside.extend_from_slice(&pass_key);
    match &pair {
        Some(p) => inside.extend_from_slice(p.sign(&signed_part("pass", server, &nonce, &time, &device, &pass_key)).as_ref()),
        None => inside.extend_from_slice(&[0; 64]),
    }
    knock_seal(server, &nonce).seal_in_place_append_tag(zero_nonce(), aead::Aad::from(MAGIC), &mut inside).map_err(|_| bad("seal"))?;
    Ok([&MAGIC[..], &nonce, &inside].concat())
}

/// Look at a knock. None for anything that isn't exactly right, whatever is wrong with it.
fn open_knock(knock: &[u8], server: &Key, now: u64) -> Option<(Caller, [u8; NONCE])> {
    if knock.len() != KNOCK || !knock.starts_with(MAGIC) {
        return None;
    }
    let nonce: [u8; NONCE] = knock[4..4 + NONCE].try_into().ok()?;
    let mut sealed = knock[4 + NONCE..].to_vec();
    let inside = knock_seal(server, &nonce).open_in_place(zero_nonce(), aead::Aad::from(MAGIC), &mut sealed).ok()?;
    let (time, rest) = inside.split_at(8);
    let (device, rest) = rest.split_at(32);
    let (device_sig, rest) = rest.split_at(64);
    let (pass, pass_sig) = rest.split_at(32);
    if u64::from_be_bytes(time.try_into().ok()?).abs_diff(now) > CLOCKS {
        return None;
    }
    let proven = |key: &[u8], sig: &[u8], who: &str| UnparsedPublicKey::new(&ED25519, key).verify(&signed_part(who, server, &nonce, time, device, pass), sig).is_ok();
    if !proven(device, device_sig, "device") {
        return None;
    }
    let has_pass = pass.iter().any(|b| *b != 0);
    if has_pass && !proven(pass, pass_sig, "pass") {
        return None;
    }
    Some((Caller { device: device.try_into().ok()?, pass: if has_pass { pass.try_into().ok() } else { None } }, nonce))
}

// ---------------------------------------------------------------- strangers

/// Wrong tries from one address before it's shut out, the time they're counted over, and how long
/// it stays out.
const TRIES: u32 = 20;
const TRIES_OVER: Duration = Duration::from_secs(10 * 60);
const OUT_FOR: Duration = Duration::from_secs(15 * 60);
/// People still at the door at the same time, per address and altogether.
const AT_ONCE: u32 = 8;
const AT_ONCE_ALL: u32 = 200;
const ADDRESSES_KEPT: usize = 20_000;
/// Addresses that got in lately: a crowd of strangers doesn't keep them out.
const FRIENDS_KEPT: usize = 1000;
const FRIEND_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// Connections one device may have at the same time.
const PER_DEVICE: u32 = 12;

#[derive(Default, Clone, Copy)]
struct Tries {
    wrong: u32,
    since: Option<Instant>,
    out_until: Option<Instant>,
    here: u32,
}

/// Keeps count of who knocks, to slow strangers down and to notice copied knocks.
#[derive(Default)]
pub struct Guard {
    tries: Mutex<(HashMap<IpAddr, Tries>, u32)>,
    /// Knocks already used, and when.
    used: Mutex<HashMap<[u8; NONCE], u64>>,
    friends: Mutex<HashMap<IpAddr, Instant>>,
    /// How many connections each device has.
    inside: Mutex<HashMap<Key, u32>>,
}

/// One connection of a device that got in.
pub struct Seat {
    guard: Arc<Guard>,
    device: Key,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut g = self.guard.inside.lock().unwrap();
        if let Some(n) = g.get_mut(&self.device) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.device);
            }
        }
    }
}

/// One connection that's still at the door.
pub struct Ticket {
    guard: Arc<Guard>,
    from: IpAddr,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut g = self.guard.tries.lock().unwrap();
        g.1 = g.1.saturating_sub(1);
        if let Some(t) = g.0.get_mut(&self.from) {
            t.here = t.here.saturating_sub(1);
            if t.here == 0 && t.wrong == 0 && t.out_until.is_none() {
                g.0.remove(&self.from);
            }
        }
    }
}

/// One home usually has a whole range of IPv6 addresses: it counts as one.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

impl Guard {
    /// Let someone step up to the door, unless they've been wrong too often or it's too crowded.
    pub fn step_up(self: &Arc<Self>, ip: IpAddr) -> Option<Ticket> {
        let from = network_of(ip);
        let now = Instant::now();
        let friend = self.friends.lock().unwrap().get(&from).is_some_and(|t| now - *t < FRIEND_FOR);
        let mut g = self.tries.lock().unwrap();
        if g.0.len() >= ADDRESSES_KEPT {
            g.0.retain(|_, t| t.here > 0 || t.out_until.is_some_and(|u| u > now) || t.since.is_some_and(|s| now - s < TRIES_OVER));
            if g.0.len() >= ADDRESSES_KEPT {
                g.0.retain(|_, t| t.here > 0);
            }
        }
        if g.1 >= AT_ONCE_ALL && !friend {
            return None;
        }
        let t = g.0.entry(from).or_default();
        if t.out_until.is_some_and(|u| u > now) || t.here >= AT_ONCE {
            return None;
        }
        t.out_until = None;
        t.here += 1;
        g.1 += 1;
        drop(g);
        Some(Ticket { guard: self.clone(), from })
    }

    /// Note a wrong try.
    pub fn wrong(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut g = self.tries.lock().unwrap();
        let t = g.0.entry(network_of(ip)).or_default();
        if t.since.is_none_or(|s| now - s > TRIES_OVER) {
            (t.since, t.wrong) = (Some(now), 0);
        }
        t.wrong += 1;
        if t.wrong >= TRIES {
            *t = Tries { out_until: Some(now + OUT_FOR), here: t.here, ..Default::default() };
        }
    }

    pub fn right(&self, ip: IpAddr) {
        if let Some(t) = self.tries.lock().unwrap().0.get_mut(&network_of(ip)) {
            (t.wrong, t.since) = (0, None);
        }
        let now = Instant::now();
        let mut f = self.friends.lock().unwrap();
        if f.len() >= FRIENDS_KEPT {
            let oldest = f.iter().min_by_key(|(_, t)| **t).map(|(a, _)| *a);
            oldest.map(|a| f.remove(&a));
        }
        f.insert(network_of(ip), now);
    }

    /// A place for one more connection of this device, unless it has plenty.
    pub fn seat(self: &Arc<Self>, device: Key) -> Option<Seat> {
        let mut g = self.inside.lock().unwrap();
        let n = g.entry(device).or_default();
        if *n >= PER_DEVICE {
            return None;
        }
        *n += 1;
        Some(Seat { guard: self.clone(), device })
    }

    /// Whether this knock is new (and remember it).
    fn first_time(&self, nonce: [u8; NONCE], now: u64) -> bool {
        let mut used = self.used.lock().unwrap();
        if used.len() > 50_000 {
            used.retain(|_, t| now.saturating_sub(*t) <= CLOCKS * 2);
        }
        used.insert(nonce, now).is_none()
    }
}

// ---------------------------------------------------------------- TLS with one key on each side

/// Accepts exactly one key, whoever shows it having proven that it's theirs.
#[derive(Debug)]
struct OnlyThisKey {
    spki: Vec<u8>,
    provider: Arc<CryptoProvider>,
}

impl OnlyThisKey {
    fn new(key: &Key, provider: Arc<CryptoProvider>) -> Arc<Self> {
        // The fixed start of every Ed25519 public key in this format (RFC 8410).
        const START: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
        Arc::new(OnlyThisKey { spki: [&START[..], key].concat(), provider })
    }

    fn check(&self, shown: &CertificateDer<'_>, more: &[CertificateDer<'_>]) -> Result<(), rustls::Error> {
        if more.is_empty() && shown.as_ref() == self.spki {
            Ok(())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.check(cert, &[])?;
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(cert.as_ref()), dss, &self.provider.signature_verification_algorithms)
    }
}

fn old_tls() -> rustls::Error {
    rustls::Error::General("only TLS 1.3".into())
}

impl ServerCertVerifier for OnlyThisKey {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        self.check(cert, more).map(|_| ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(old_tls())
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for OnlyThisKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, cert: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        self.check(cert, more).map(|_| ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(old_tls())
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

fn tls(e: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

fn server_side(id: &Identity, device: &Key) -> io::Result<Connection> {
    let p = Arc::new(provider::default_provider());
    let mut c = ServerConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls)?
        .with_client_cert_verifier(OnlyThisKey::new(device, p))
        .with_cert_resolver(Arc::new(rustls::server::AlwaysResolvesServerRawPublicKeys::new(id.tls.clone())));
    // Every connection proves everything anew.
    c.send_tls13_tickets = 0;
    c.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    ServerConnection::new(Arc::new(c)).map(Connection::from).map_err(tls)
}

fn client_side(id: &Identity, server: &Key) -> io::Result<Connection> {
    let p = Arc::new(provider::default_provider());
    let mut c = ClientConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls)?
        .dangerous()
        .with_custom_certificate_verifier(OnlyThisKey::new(server, p))
        .with_client_cert_resolver(Arc::new(rustls::client::AlwaysResolvesClientRawPublicKeys::new(id.tls.clone())));
    c.resumption = rustls::client::Resumption::disabled();
    c.enable_sni = false;
    let name = ServerName::try_from("hearth").expect("a valid name");
    ClientConnection::new(Arc::new(c), name).map(Connection::from).map_err(tls)
}

/// A socket that gives up at a fixed moment, however slowly the other side keeps sending.
struct Until<'a>(&'a TcpStream, Instant);

impl Until<'_> {
    fn left(&self) -> io::Result<Duration> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(left) }
    }
}

impl Read for Until<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.left()?))?;
        (&mut &*self.0).read(b)
    }
}

impl Write for Until<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.left()?))?;
        (&mut &*self.0).write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn shake(mut c: Connection, sock: TcpStream) -> io::Result<(Reader, Writer)> {
    let mut s = Until(&sock, Instant::now() + PATIENCE);
    while c.is_handshaking() {
        if c.complete_io(&mut s)? == (0, 0) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    while c.wants_write() {
        c.write_tls(&mut s)?;
    }
    sock.set_read_timeout(None)?;
    sock.set_write_timeout(None)?;
    let line = Arc::new(Line { tls: Mutex::new(c), wire: Mutex::new(()), sock });
    Ok((Reader { line: line.clone(), raw: vec![0; 64 * 1024], ready: Vec::new(), at: 0 }, Writer(line)))
}

/// Knock and get in (the app's side).
pub fn enter(sock: TcpStream, id: &Identity, server: &Key, pass: Option<&Pass>) -> io::Result<(Reader, Writer)> {
    let mut s = Until(&sock, Instant::now() + PATIENCE);
    s.write_all(&make_knock(id, server, pass, crate::proto::now_secs())?)?;
    shake(client_side(id, server)?, sock)
}

/// Hear someone out at the door (the server's side). `known` says whether to answer this caller.
pub fn answer(sock: TcpStream, id: &Identity, guard: &Guard, known: impl Fn(&Caller) -> bool) -> io::Result<(Caller, Reader, Writer)> {
    let mut knock = [0u8; KNOCK];
    Until(&sock, Instant::now() + PATIENCE).read_exact(&mut knock)?;
    let now = crate::proto::now_secs();
    let (caller, nonce) = open_knock(&knock, &id.public(), now).ok_or_else(|| bad("not a knock"))?;
    if !known(&caller) || !guard.first_time(nonce, now) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (r, w) = shake(server_side(id, &caller.device)?, sock)?;
    Ok((caller, r, w))
}

// ---------------------------------------------------------------- the open connection

struct Line {
    tls: Mutex<Connection>,
    /// Held while sealing and sending, so packets leave in the order they were sealed.
    /// Always taken before `tls`.
    wire: Mutex<()>,
    sock: TcpStream,
}

pub struct Reader {
    line: Arc<Line>,
    raw: Vec<u8>,
    ready: Vec<u8>,
    at: usize,
}

impl Reader {
    /// Move what's been decrypted to `ready`. False: the other side said goodbye.
    fn collect(tls: &mut Connection, ready: &mut Vec<u8>) -> io::Result<bool> {
        let mut b = [0u8; 16 * 1024];
        loop {
            match tls.reader().read(&mut b) {
                Ok(0) => return Ok(false),
                Ok(n) => ready.extend_from_slice(&b[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) => return Err(e),
            }
        }
    }
}

impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.ready.len() {
            self.ready.clear();
            self.at = 0;
            // What came along with the handshake.
            let more = Self::collect(&mut self.line.tls.lock().unwrap(), &mut self.ready)?;
            if !self.ready.is_empty() {
                break;
            }
            if !more {
                return Ok(0);
            }
            let n = (&mut &self.line.sock).read(&mut self.raw)?;
            if n == 0 {
                return Ok(0);
            }
            let mut tls = self.line.tls.lock().unwrap();
            let mut left = &self.raw[..n];
            while !left.is_empty() {
                let taken = tls.read_tls(&mut left)?;
                if let Err(e) = tls.process_new_packets() {
                    // Changed, repeated or missing data: nothing more is taken from this line.
                    let _ = self.line.sock.shutdown(Shutdown::Both);
                    return Err(io::Error::new(io::ErrorKind::InvalidData, e));
                }
                if !Self::collect(&mut tls, &mut self.ready)? || taken == 0 {
                    break;
                }
            }
        }
        let n = out.len().min(self.ready.len() - self.at);
        out[..n].copy_from_slice(&self.ready[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

pub struct Writer(Arc<Line>);

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for piece in data.chunks(32 * 1024) {
            let _order = self.0.wire.lock().unwrap();
            let mut sealed = Vec::with_capacity(piece.len() + 256);
            {
                let mut tls = self.0.tls.lock().unwrap();
                tls.writer().write_all(piece)?;
                while tls.wants_write() {
                    tls.write_tls(&mut sealed)?;
                }
            }
            (&mut &self.0.sock).write_all(&sealed)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn someone() -> Identity {
        Identity::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap().as_ref()).unwrap()
    }

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    /// Run both sides of the door against each other.
    fn meet(server: Identity, known: Vec<Key>, client: impl FnOnce(TcpStream)) -> io::Result<(Caller, Reader, Writer)> {
        let (a, b) = pair();
        let t = std::thread::spawn(move || answer(b, &server, &Guard::default(), |c| known.contains(&c.device)));
        client(a);
        t.join().unwrap()
    }

    #[test]
    fn knocks_only_open_for_the_right_server_and_unchanged() {
        let (server, device) = (someone(), someone());
        let pass = new_pass().unwrap();
        let k = make_knock(&device, &server.public(), Some(&pass), 1000).unwrap();
        assert_eq!(k.len(), KNOCK);
        let (c, _) = open_knock(&k, &server.public(), 1000).unwrap();
        assert_eq!(c, Caller { device: device.public(), pass: Some(pass_public(&pass)) });
        assert!(open_knock(&k, &someone().public(), 1000).is_none(), "another server");
        assert!(open_knock(&k, &server.public(), 1000 + CLOCKS + 1).is_none(), "too old");
        for i in 0..k.len() {
            let mut x = k.clone();
            x[i] ^= 1;
            assert!(open_knock(&x, &server.public(), 1000).is_none(), "byte {i} changed");
            assert!(open_knock(&k[..i], &server.public(), 1000).is_none(), "cut to {i}");
        }
        let plain = make_knock(&device, &server.public(), None, 1000).unwrap();
        assert_eq!(open_knock(&plain, &server.public(), 1000).unwrap().0.pass, None);
    }

    /// Someone who has the server's key can seal a knock, but not claim a device or pass that isn't theirs.
    #[test]
    fn nobody_can_claim_a_key_or_pass_they_dont_have() {
        let (server, me, friend) = (someone(), someone(), someone());
        let forge = |device: Key, pass: Key| {
            let (nonce, time) = ([7u8; NONCE], 1000u64.to_be_bytes());
            let mut inside = Vec::new();
            inside.extend_from_slice(&time);
            inside.extend_from_slice(&device);
            inside.extend_from_slice(me.pair.sign(&signed_part("device", &server.public(), &nonce, &time, &device, &pass)).as_ref());
            inside.extend_from_slice(&pass);
            inside.extend_from_slice(me.pair.sign(&signed_part("pass", &server.public(), &nonce, &time, &device, &pass)).as_ref());
            knock_seal(&server.public(), &nonce).seal_in_place_append_tag(zero_nonce(), aead::Aad::from(MAGIC), &mut inside).unwrap();
            open_knock(&[&MAGIC[..], &nonce, &inside].concat(), &server.public(), 1000)
        };
        assert!(forge(me.public(), [0; 32]).is_some(), "the forging itself works");
        assert!(forge(friend.public(), [0; 32]).is_none());
        assert!(forge(me.public(), pass_public(&new_pass().unwrap())).is_none());
    }

    #[test]
    fn guests_get_in_and_data_arrives_whole_both_ways() {
        let (server, device) = (someone(), someone());
        let (sk, dk) = (server.public(), device.public());
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (b1, b2) = (big.clone(), big.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let (caller, mut r, mut w) = meet(server, vec![dk], move |a| {
            let (mut r, mut w) = enter(a, &device, &sk, None).unwrap();
            // Both directions at the same time.
            std::thread::spawn(move || w.write_all(&b1).unwrap());
            std::thread::spawn(move || {
                let mut got = vec![0; b2.len()];
                r.read_exact(&mut got).unwrap();
                tx.send(got == b2).unwrap();
            });
        })
        .unwrap();
        assert_eq!(caller.device, dk);
        let b3 = big.clone();
        let t = std::thread::spawn(move || w.write_all(&b3).unwrap());
        let mut got = vec![0; big.len()];
        r.read_exact(&mut got).unwrap();
        assert!(got == big);
        t.join().unwrap();
        assert!(rx.recv().unwrap());
    }

    /// Much faster than any stream needs, and a small packet isn't held up.
    #[test]
    fn is_fast_enough_for_streams() {
        let (server, device) = (someone(), someone());
        let (sk, dk) = (server.public(), device.public());
        const MB: usize = 200;
        let (_, mut r, mut w) = meet(server, vec![dk], move |a| {
            let (mut r, mut w) = enter(a, &device, &sk, None).unwrap();
            std::thread::spawn(move || {
                let mb = vec![7u8; 1 << 20];
                (0..MB).for_each(|_| w.write_all(&mb).unwrap());
                let mut b = [0; 100];
                while r.read_exact(&mut b).is_ok() && w.write_all(&b).is_ok() {}
            });
        })
        .unwrap();
        let t = Instant::now();
        let mut b = vec![0; 1 << 20];
        (0..MB).for_each(|_| r.read_exact(&mut b).unwrap());
        let mbps = MB as f64 * 8.0 * 1.048576 / t.elapsed().as_secs_f64();
        let t = Instant::now();
        let mut small = [1; 100];
        (0..1000).for_each(|_| {
            w.write_all(&small).unwrap();
            r.read_exact(&mut small).unwrap();
        });
        let round = t.elapsed() / 1000;
        println!("{mbps:.0} Mbps, there and back in {round:?}");
        assert!(mbps > 500.0 && round < Duration::from_millis(5));
    }

    #[test]
    fn strangers_get_silence() {
        let server_key = |s: &Identity| s.public();
        // Not on the list, though they know the server's key.
        let s = someone();
        let k = server_key(&s);
        assert!(meet(s, vec![], move |a| assert!(enter(a, &someone(), &k, None).is_err())).is_err());
        // Web requests, TLS hellos, noise, a cut-off knock: not one byte comes back.
        let real_tls = {
            let mut c = client_side(&someone(), &[1; 32]).unwrap();
            let mut b = Vec::new();
            c.write_tls(&mut b).unwrap();
            b.resize(KNOCK + 50, 0);
            b
        };
        for junk in [b"GET /info HTTP/1.0\r\n\r\n".repeat(20), real_tls, vec![0; KNOCK], [&MAGIC[..], &[9; KNOCK]].concat(), MAGIC.to_vec()] {
            let s = someone();
            let r = meet(s, vec![], move |mut a| {
                a.write_all(&junk).unwrap();
                a.shutdown(Shutdown::Write).unwrap();
                let mut back = Vec::new();
                let _ = a.read_to_end(&mut back);
                assert!(back.is_empty());
            });
            assert!(r.is_err());
        }
    }

    #[test]
    fn a_false_server_is_noticed() {
        // It has everything but the real server's secret key: it answers with its own.
        let (real, device) = (someone().public(), someone());
        let dk = device.public();
        let (a, mut b) = pair();
        let t = std::thread::spawn(move || {
            let mut k = [0; KNOCK];
            b.read_exact(&mut k).unwrap();
            shake(server_side(&someone(), &dk).unwrap(), b).is_err()
        });
        assert!(enter(a, &device, &real, None).is_err());
        assert!(t.join().unwrap());
    }

    #[test]
    fn a_copied_knock_is_no_use() {
        let (server, device) = (someone(), someone());
        let (sk, dk) = (server.public(), device.public());
        let knock = make_knock(&device, &sk, None, crate::proto::now_secs()).unwrap();
        let guard = Guard::default();
        for round in 0..2 {
            let (mut a, b) = pair();
            let k = knock.clone();
            let t = std::thread::spawn(move || {
                a.write_all(&k).unwrap();
                // The copier has their own key only.
                shake(client_side(&someone(), &sk).unwrap(), a).map(|(mut r, _)| r.read(&mut [0; 10]).unwrap_or(0))
            });
            let r = answer(b, &server, &guard, |c| c.device == dk).map(|_| ()).unwrap_err();
            // First the wrong key is noticed, then the copy itself.
            assert_eq!(r.kind() == io::ErrorKind::PermissionDenied, round == 1);
            assert_eq!(t.join().unwrap().unwrap_or(0), 0);
        }
    }

    /// Someone in the middle who changes, repeats or drops data on an open connection.
    #[test]
    fn meddling_ends_the_connection() {
        for how in ["change", "repeat", "repeat at once", "drop"] {
            let (server, device) = (someone(), someone());
            let (sk, dk) = (server.public(), device.public());
            let (a, mut mid_a) = pair();
            let (mut mid_b, b) = pair();
            let t = std::thread::spawn(move || answer(b, &server, &Guard::default(), |c| c.device == dk));
            let (mut back_from, mut back_to) = (mid_b.try_clone().unwrap(), mid_a.try_clone().unwrap());
            std::thread::spawn(move || io::copy(&mut back_from, &mut back_to));
            let (go, wait) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let mut b = [0u8; 4096];
                loop {
                    let Ok(n) = mid_a.read(&mut b) else { return };
                    let open = wait.try_recv().is_ok();
                    if open {
                        match how {
                            "change" => b[n / 2] ^= 1,
                            "repeat" => mid_b.write_all(&b[..n]).unwrap(),
                            "repeat at once" => {
                                let _ = mid_b.write_all(&[&b[..n], &b[..n]].concat());
                                return;
                            }
                            _ => continue,
                        }
                    }
                    if n == 0 || mid_b.write_all(&b[..n]).is_err() {
                        return;
                    }
                }
            });
            let (_r, mut w) = enter(a, &device, &sk, None).unwrap();
            let (_, mut r, _w) = t.join().unwrap().unwrap();
            let mut got = [0; 5];
            w.write_all(b"first").unwrap();
            r.read_exact(&mut got).unwrap();
            assert_eq!(&got, b"first");
            go.send(()).unwrap();
            w.write_all(b"again").unwrap();
            if how.starts_with("repeat") {
                // The real one may still get through, if the copy isn't here yet.
                match r.read_exact(&mut got) {
                    Ok(()) => assert_eq!(&got, b"again"),
                    Err(e) => {
                        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{how}");
                        continue;
                    }
                }
            } else if how == "drop" {
                std::thread::sleep(Duration::from_millis(50));
                w.write_all(b"third").unwrap();
            }
            let e = r.read_exact(&mut got).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{how}");
        }
    }

    #[test]
    fn too_many_wrong_tries_shut_an_address_out() {
        let g = Arc::new(Guard::default());
        let (bad, good): (IpAddr, IpAddr) = ("203.0.113.5".parse().unwrap(), "203.0.113.6".parse().unwrap());
        for _ in 0..TRIES {
            assert!(g.step_up(bad).is_some());
            g.wrong(bad);
        }
        assert!(g.step_up(bad).is_none());
        assert!(g.step_up(good).is_some());
        // A home's many IPv6 addresses count as one, and so does an IPv4 address written as IPv6.
        for i in 0..TRIES {
            g.wrong(format!("2001:db8:1:2::{i:x}").parse().unwrap());
        }
        assert!(g.step_up("2001:db8:1:2:ffff::9".parse().unwrap()).is_none());
        assert!(g.step_up("::ffff:203.0.113.5".parse().unwrap()).is_none());
        // Getting it right clears the count.
        for _ in 0..TRIES * 3 {
            g.wrong(good);
            g.right(good);
        }
        assert!(g.step_up(good).is_some());
        // Crowding.
        let waiting: Vec<_> = (0..AT_ONCE).map(|_| g.step_up(good).unwrap()).collect();
        assert!(g.step_up(good).is_none());
        drop(waiting);
        assert!(g.step_up(good).is_some());
    }

    #[test]
    fn keys_are_kept_private_and_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hearth-door-{}", std::process::id()));
        let path = dir.join("a/key");
        let first = Identity::load(&path).unwrap().public();
        assert_eq!(Identity::load(&path).unwrap().public(), first);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&path, b"broken").unwrap();
        assert!(Identity::load(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_crowd_keeps_out_strangers_but_not_friends() {
        let g = Arc::new(Guard::default());
        let ip = |a: u8, b: u8| IpAddr::from([52, 1, a, b]);
        g.right(ip(9, 9));
        let crowd: Vec<_> = (0..250).filter_map(|i| g.step_up(ip(i, 1))).collect();
        assert_eq!(crowd.len(), AT_ONCE_ALL as usize);
        assert!(g.step_up(ip(8, 8)).is_none(), "a stranger");
        assert!(g.step_up(ip(9, 9)).is_some(), "someone who was in before");
    }

    #[test]
    fn a_device_gets_so_many_connections() {
        let g = Arc::new(Guard::default());
        let mut seats: Vec<_> = (0..PER_DEVICE).map(|_| g.seat([1; 32]).unwrap()).collect();
        assert!(g.seat([1; 32]).is_none() && g.seat([2; 32]).is_some());
        seats.pop();
        assert!(g.seat([1; 32]).is_some());
    }
}
