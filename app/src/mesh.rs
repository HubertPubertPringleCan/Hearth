//! The Hearth network: Tailscale built into Hearth. Hearth runs its own private copy of
//! Tailscale (WireGuard encryption) as an ordinary program: no Tailscale app, no system
//! service, no admin rights, and it isn't disturbed by VPNs like Mullvad, because it doesn't
//! touch the computer's network settings at all.
//!
//! - The host signs in once. Their hosted servers are offered on the Hearth network.
//! - The host makes an invite code. It carries the server's private address and, when the host
//!   has set it up once, a single-use key that lets the friend's Hearth join the network on
//!   its own: the friend never signs in anywhere.
//! - Hearth talks to other computers on the network through this copy's private proxy.
//! - Every friend's network that was joined gets a copy of its own (`Net`), so all of them are on
//!   at once: going from one friend's server to another's needs no switching.

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The private proxy Hearth's own Tailscale offers on this computer.
pub const SOCKS_PORT: u16 = 41077;
pub const INVITE_PREFIX: &str = "hearth1:";

/// Where Hearth keeps its own Tailscale (the same folder inside and outside a sandbox).
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("HEARTH_NET_DIR") {
        return PathBuf::from(d);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".local/share/hearth/net")
}

/// One of the private networks this computer is on. 0 is your own (the one you sign in to for
/// hosting); the others are friends' networks joined with their codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Net(pub u16);

pub const OWN: Net = Net(0);
/// Proxies of joined networks listen from this port on.
const JOINED_PORTS: u16 = 41100;
const MAX_JOINED: u16 = 30;

impl Net {
    fn dir(&self) -> PathBuf {
        match self.0 {
            0 => dir(),
            n => dir().join("joined").join(n.to_string()),
        }
    }

    fn socket(&self) -> PathBuf {
        self.dir().join("ts.sock")
    }

    fn proxy_port(&self) -> u16 {
        // HEARTH_NET_PROXY: test hook, so checks don't meet the real network's proxy.
        let base = std::env::var("HEARTH_NET_PROXY").ok().and_then(|v| v.parse::<u16>().ok());
        match (self.0, base) {
            (0, b) => b.unwrap_or(SOCKS_PORT),
            (n, Some(b)) => b + n,
            (n, None) => JOINED_PORTS + n,
        }
    }

    fn set_up(&self) -> bool {
        self.dir().join("state").exists()
    }
}

/// Every network that has been set up on this computer, your own first.
pub fn nets() -> Vec<Net> {
    let mut out: Vec<Net> = std::iter::once(OWN).filter(|n| n.set_up()).collect();
    let mut joined: Vec<u16> = std::fs::read_dir(dir().join("joined"))
        .map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).filter(|n| (1..=MAX_JOINED).contains(n)).collect())
        .unwrap_or_default();
    joined.sort();
    out.extend(joined.into_iter().map(Net).filter(|n| n.set_up()));
    out
}

/// Start the networks that were set up before (after a restart of the computer).
pub fn start_all() {
    let all: Vec<_> = nets().into_iter().map(|n| std::thread::spawn(move || n.ensure_running())).collect();
    for t in all {
        if let Ok(Err(e)) = t.join() {
            crate::settings::log_line(&format!("a Hearth network didn't start: {e}"));
        }
    }
}

/// The extra port a server listens on (on this computer only) for people arriving through
/// the Hearth network. They are always treated as guests, never as the host.
pub fn mesh_port(port: u16) -> u16 {
    let p = port as u32 + 10000;
    if p <= 65535 {
        p as u16
    } else {
        port - 10000
    }
}

fn in_sandbox() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

fn host_cmd(program: &str, args: &[String]) -> Command {
    let mut c = if in_sandbox() {
        let mut c = Command::new("flatpak-spawn");
        c.arg("--host").arg(program);
        c
    } else {
        Command::new(program)
    };
    c.args(args);
    c
}

pub fn run_host(program: &str, args: &[String], timeout: Duration) -> Result<(bool, String), String> {
    let mut child = host_cmd(program, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run {program}: {e}"))?;
    let start = Instant::now();
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))))
}

fn sh(script: &str, timeout: Duration) -> Result<(bool, String), String> {
    run_host("sh", &["-c".into(), script.into()], timeout)
}

/// Make a folder, on the host system (a sandbox may only be allowed to read this one).
fn host_mkdir(p: &std::path::Path) -> Result<(), String> {
    let (ok, out) = sh(&format!("mkdir -p {}", quote(p)), Duration::from_secs(5))?;
    if ok {
        Ok(())
    } else {
        Err(format!("Couldn't create {}: {}", p.display(), out.trim()))
    }
}

/// Write a private file (only you can read it), on the host system.
fn host_write_private(p: &std::path::Path, data: &[u8]) -> Result<(), String> {
    let mut child = host_cmd("sh", &["-c".into(), format!("umask 077; cat > {}", quote(p))])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child.stdin.take().unwrap().write_all(data).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("Couldn't write {}: {}", p.display(), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Throw away a used key file, on the host system.
fn host_discard(p: &std::path::Path) {
    let _ = sh(&format!(": > {q}; unlink {q}", q = quote(p)), Duration::from_secs(5));
}

fn host_read(p: &std::path::Path) -> String {
    sh(&format!("cat {} 2>/dev/null", quote(p)), Duration::from_secs(5)).map(|(_, t)| t).unwrap_or_default()
}

fn quote(p: &std::path::Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

// ---------------------------------------------------------------- the Tailscale programs

/// Paths of tailscaled and tailscale: Hearth's own download first, then the system's.
fn binaries() -> Option<(String, String)> {
    let own = dir().join("bin");
    let (d, c) = (own.join("tailscaled"), own.join("tailscale"));
    let script = format!(
        "if [ -x {d} ] && [ -x {c} ]; then echo {d}; echo {c}; exit 0; fi; \
         D=$(command -v tailscaled || ls /usr/sbin/tailscaled 2>/dev/null); C=$(command -v tailscale); \
         [ -n \"$D\" ] && [ -n \"$C\" ] && echo \"$D\" && echo \"$C\"",
        d = quote(&d),
        c = quote(&c)
    );
    let (_, out) = sh(&script, Duration::from_secs(5)).ok()?;
    let mut lines = out.lines().map(|l| l.trim().to_string()).filter(|l| l.starts_with('/'));
    Some((lines.next()?, lines.next()?))
}

pub fn installed() -> bool {
    binaries().is_some()
}

/// Download Tailscale's official programs into Hearth's folder, checking their fingerprint.
pub fn install(progress: &Arc<Mutex<Option<String>>>) -> Result<(), String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "arm",
        "x86" => "386",
        a => return Err(format!("No Tailscale download for this kind of computer ({a}).")),
    };
    *progress.lock().unwrap() = Some("Downloading the secure network part (about 30 MB, once)…".into());
    let d = dir();
    host_mkdir(&d.join("bin"))?;
    let (_, list) = run_host(
        "curl",
        &["-fsSL".into(), "--max-time".into(), "20".into(), "https://pkgs.tailscale.com/stable/?mode=json".into()],
        Duration::from_secs(25),
    )?;
    let v: serde_json::Value = serde_json::from_str(&list).map_err(|_| "Couldn't reach Tailscale's download site.".to_string())?;
    let file = v["Tarballs"][arch].as_str().ok_or("Tailscale has no download for this computer.")?.to_string();
    if !file.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("Unexpected download name.".into());
    }
    let url = format!("https://pkgs.tailscale.com/stable/{file}");
    let tgz = d.join("tailscale.tgz");
    let script = format!(
        "set -e; cd {dir}; curl -fsSL --max-time 300 -o {tgz} {url}; \
         want=$(curl -fsSL --max-time 20 {url}.sha256 | cut -c1-64); \
         have=$(sha256sum {tgz} | cut -c1-64); \
         [ \"$want\" = \"$have\" ] || {{ echo 'fingerprint mismatch'; rm -f {tgz}; exit 3; }}; \
         rm -rf unpack; mkdir unpack; tar -xzf {tgz} -C unpack; \
         cp unpack/*/tailscaled unpack/*/tailscale bin/; chmod 755 bin/tailscaled bin/tailscale; rm -rf unpack {tgz}",
        dir = quote(&d),
        tgz = quote(&tgz),
    );
    let (ok, out) = sh(&script, Duration::from_secs(320))?;
    if !ok {
        return Err(format!("The download didn't finish: {}", out.trim().chars().take(200).collect::<String>()));
    }
    Ok(())
}

fn cli(args: &[&str], timeout: Duration) -> Result<(bool, String), String> {
    OWN.cli(args, timeout)
}

/// Start Hearth's own Tailscale in the background (it keeps running after the window closes,
/// so your servers stay reachable).
pub fn ensure_running() -> Result<(), String> {
    OWN.ensure_running()
}

impl Net {
fn cli(&self, args: &[&str], timeout: Duration) -> Result<(bool, String), String> {
    let (_, c) = binaries().ok_or("The secure network part isn't installed yet.")?;
    let mut a = vec![format!("--socket={}", self.socket().display())];
    a.extend(args.iter().map(|s| s.to_string()));
    run_host(&c, &a, timeout)
}

fn daemon_answers(&self) -> bool {
    // No connection point means it isn't running (asking would wait several seconds).
    if !self.socket().exists() {
        return false;
    }
    self.cli(&["status", "--json"], Duration::from_secs(4)).map_or(false, |(_, t)| t.contains("BackendState"))
}

fn ensure_running(&self) -> Result<(), String> {
    if self.daemon_answers() {
        return Ok(());
    }
    let (d, _) = binaries().ok_or("The secure network part isn't installed yet.")?;
    let base = self.dir();
    let port = self.proxy_port();
    host_mkdir(&base.join("state"))?;
    let script = format!(
        "nohup setsid {d} --tun=userspace-networking --statedir={state} --socket={sock} --port=0 --socks5-server=127.0.0.1:{port} > {log} 2>&1 < /dev/null &",
        d = quote(std::path::Path::new(&d)),
        state = quote(&base.join("state")),
        sock = quote(&self.socket()),
        log = quote(&base.join("tailscaled.log")),
    );
    sh(&script, Duration::from_secs(5))?;
    for _ in 0..50 {
        if self.daemon_answers() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let log = host_read(&base.join("tailscaled.log"));
    Err(format!(
        "The secure network didn't start. {}",
        log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect::<String>()
    ))
}
}

// ---------------------------------------------------------------- status

#[derive(Clone, Debug, Default)]
pub struct MeshPeer {
    pub name: String,
    pub ip: Option<String>,
    pub online: bool,
    /// Some(true) when talking directly, Some(false) when going through a relay.
    pub direct: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct MeshStatus {
    pub installed: bool,
    pub running: bool,
    /// Running, NeedsLogin, Starting, Stopped…
    pub state: String,
    pub ip: Option<String>,
    pub name: Option<String>,
    pub network: Option<String>,
    pub auth_url: Option<String>,
    pub peers: Vec<MeshPeer>,
}

impl MeshStatus {
    pub fn connected(&self) -> bool {
        self.running && self.state == "Running" && self.ip.is_some()
    }
}

pub fn status() -> MeshStatus {
    OWN.status()
}

impl Net {
pub fn status(&self) -> MeshStatus {
    let installed = installed();
    if !installed {
        return MeshStatus::default();
    }
    if !self.socket().exists() {
        return MeshStatus { installed, ..Default::default() };
    }
    let Ok((_, text)) = self.cli(&["status", "--json"], Duration::from_secs(4)) else {
        return MeshStatus { installed, ..Default::default() };
    };
    let Some(start) = text.find('{') else {
        return MeshStatus { installed, ..Default::default() };
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text[start..]) else {
        return MeshStatus { installed, ..Default::default() };
    };
    let v4 = |n: &serde_json::Value| {
        n["TailscaleIPs"].as_array().and_then(|a| a.iter().filter_map(|x| x.as_str()).find(|s| s.contains('.')).map(|s| s.to_string()))
    };
    let mut peers: Vec<MeshPeer> = v["Peer"]
        .as_object()
        .map(|o| {
            o.values()
                .map(|p| MeshPeer {
                    name: p["HostName"].as_str().unwrap_or("").to_string(),
                    ip: v4(p),
                    online: p["Online"].as_bool().unwrap_or(false),
                    direct: if !p["CurAddr"].as_str().unwrap_or("").is_empty() {
                        Some(true)
                    } else if !p["Relay"].as_str().unwrap_or("").is_empty() && p["Online"].as_bool().unwrap_or(false) {
                        Some(false)
                    } else {
                        None
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    peers.sort_by(|a, b| b.online.cmp(&a.online).then(a.name.cmp(&b.name)));
    MeshStatus {
        installed,
        running: true,
        state: v["BackendState"].as_str().unwrap_or("").to_string(),
        ip: v4(&v["Self"]),
        name: v["Self"]["DNSName"].as_str().map(|s| s.trim_end_matches('.').to_string()).filter(|s| !s.is_empty()),
        network: v["CurrentTailnet"]["Name"].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty()),
        auth_url: v["AuthURL"].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty()),
        peers,
    }
}
}

// ---------------------------------------------------------------- signing in and joining

fn hostname(device: &str) -> String {
    let mut h: String = device
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(40)
        .collect();
    if h.is_empty() {
        h = "computer".into();
    }
    format!("hearth-{h}")
}

/// Set to stop waiting for a sign-in that's under way.
static CANCEL_SIGN_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub const SIGN_IN_CANCELLED: &str = "Sign-in cancelled.";

pub fn cancel_sign_in() {
    CANCEL_SIGN_IN.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The first web address in a piece of text (the sign-in page, in progress messages).
pub fn first_url(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with("https://")).map(|s| s.trim_end_matches(['.', ',']).to_string())
}

pub fn open_in_browser(url: &str) {
    let _ = Command::new("xdg-open").arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Turn the Hearth network on: download its part if needed, start it, and (when it has never
/// been signed in) open the sign-in page. Only hosts need to sign in; friends join with codes.
pub fn turn_on(device: &str, sign_in: bool, progress: Arc<Mutex<Option<String>>>) -> Result<String, String> {
    if !installed() {
        install(&progress)?;
    }
    *progress.lock().unwrap() = Some("Starting the Hearth network…".into());
    ensure_running()?;
    let st = status();
    if st.connected() {
        return Ok("The Hearth network is on.".into());
    }
    if !sign_in && st.state == "NeedsLogin" {
        return Ok("Ready. Sign in to host servers for friends, or paste an invite code to join one.".into());
    }
    CANCEL_SIGN_IN.store(false, std::sync::atomic::Ordering::Relaxed);
    *progress.lock().unwrap() = Some("Opening the sign-in page in your browser…".into());
    let hn = format!("--hostname={}", hostname(device));
    let (_, c) = binaries().ok_or("not installed")?;
    let args = vec![format!("--socket={}", OWN.socket().display()), "up".into(), hn, "--timeout=300s".into()];
    let mut child = host_cmd(&c, &args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut readers = Vec::new();
    let streams: Vec<Box<dyn Read + Send>> = vec![Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for s in streams {
        let p = progress.clone();
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(s).lines().map_while(Result::ok) {
                if let Some(url) = first_url(&line) {
                    open_in_browser(&url);
                    *p.lock().unwrap() = Some(format!(
                        "Sign in on the page that opened in your browser (any Google, Microsoft, GitHub or Apple account). Page didn't open? {url}"
                    ));
                }
            }
        }));
    }
    let mut cancelled = false;
    while let Ok(None) = child.try_wait() {
        if CANCEL_SIGN_IN.load(std::sync::atomic::Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.wait();
    for r in readers {
        let _ = r.join();
    }
    if cancelled && !status().connected() {
        return Err(SIGN_IN_CANCELLED.into());
    }
    if OWN.wait_connected(5) {
        Ok("Signed in. Your servers are on the Hearth network: press Invite on a server to bring friends in.".into())
    } else {
        Err("Sign-in wasn't finished. Press Sign in to try again.".into())
    }
}

/// Join a friend's network with a key from their code: no sign-in needed. It gets a copy of its
/// own, next to the networks this computer is already on.
pub fn join_with_key(key: &str, device: &str, progress: &Arc<Mutex<Option<String>>>) -> Result<Net, String> {
    // A place left over from a join that didn't work out is used again.
    let net = (1..=MAX_JOINED).map(Net).find(|n| !n.set_up() || n.status().state == "NeedsLogin").ok_or("This computer is on too many networks already.")?;
    net.ensure_running()?;
    net.join(key, device, progress)?;
    let _ = net.offer_messages();
    Ok(net)
}

impl Net {
fn join(&self, key: &str, device: &str, progress: &Arc<Mutex<Option<String>>>) -> Result<(), String> {
    *progress.lock().unwrap() = Some("Joining your friend's Hearth network…".into());
    let keyfile = self.dir().join("invite.key");
    host_mkdir(&self.dir())?;
    host_write_private(&keyfile, key.trim().as_bytes())?;
    let akey = format!("--auth-key=file:{}", keyfile.display());
    let hn = format!("--hostname={}", hostname(device));
    let r = self.cli(&["up", &akey, &hn, "--timeout=60s"], Duration::from_secs(70));
    host_discard(&keyfile);
    let (ok, out) = r?;
    if ok || self.wait_connected(10) {
        Ok(())
    } else if out.to_lowercase().contains("invalid key") || out.contains("expired") || out.to_lowercase().contains("not valid") {
        Err("This invite was already used or has expired. Ask for a new one.".into())
    } else {
        Err(format!("Couldn't join the network: {}", out.trim().chars().take(200).collect::<String>()))
    }
}

/// Let people on this network reach this Hearth for private messages.
fn offer_messages(&self) -> Result<(), String> {
    let port = crate::dm::PORT;
    let (tcp, target) = (format!("--tcp={port}"), format!("tcp://127.0.0.1:{port}"));
    let (ok, out) = self.cli(&["serve", "--bg", "--yes", &tcp, &target], Duration::from_secs(15))?;
    if ok {
        Ok(())
    } else {
        Err(out.trim().chars().take(200).collect())
    }
}

fn wait_connected(&self, secs: u64) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        if self.status().connected() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}
}

/// Leave a friend's network for good.
pub fn leave(net: Net) -> Result<String, String> {
    if net == OWN {
        return sign_out();
    }
    let _ = net.cli(&["logout"], Duration::from_secs(20));
    Ok("Left the network.".into())
}

/// Networks where this Hearth has offered private messages since it started.
static OFFERED: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// How things stand on every network, and the addresses this computer has there. Makes sure
/// private messages can arrive on each.
pub fn look_around() -> (Vec<(Net, MeshStatus)>, Vec<String>) {
    let all: Vec<_> = nets().into_iter().map(|n| std::thread::spawn(move || (n, n.status()))).collect();
    let all: Vec<(Net, MeshStatus)> = all.into_iter().filter_map(|t| t.join().ok()).collect();
    let mut addrs = Vec::new();
    for (n, st) in all.iter().filter(|(_, s)| s.connected()) {
        let offered = OFFERED.lock().unwrap().contains(&n.0);
        if offered || n.offer_messages().is_ok() {
            if !offered {
                OFFERED.lock().unwrap().push(n.0);
            }
            addrs.extend(st.ip.as_ref().map(|ip| format!("{ip}:{}", crate::dm::PORT)));
        }
    }
    (all, addrs)
}

pub fn sign_out() -> Result<String, String> {
    let (ok, out) = cli(&["logout"], Duration::from_secs(20))?;
    if ok {
        Ok("Signed out of the Hearth network.".into())
    } else {
        Err(out.trim().chars().take(200).collect())
    }
}

/// Offer a hosted server on the Hearth network (its usual port, forwarded to the server's
/// guest-only port on this computer).
pub fn expose(port: u16) -> Result<(), String> {
    let tcp = format!("--tcp={port}");
    let target = format!("tcp://127.0.0.1:{}", mesh_port(port));
    let (ok, out) = cli(&["serve", "--bg", "--yes", &tcp, &target], Duration::from_secs(15))?;
    if ok {
        Ok(())
    } else {
        Err(out.trim().chars().take(200).collect())
    }
}

pub fn unexpose(port: u16) {
    let tcp = format!("--tcp={port}");
    let _ = cli(&["serve", &tcp, "off"], Duration::from_secs(10));
}

// ---------------------------------------------------------------- connecting through it

/// Whether Hearth's own network proxy is up on this computer.
pub fn proxy_up() -> bool {
    OWN.proxy_up()
}

impl Net {
    fn proxy_up(&self) -> bool {
        TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], self.proxy_port())), Duration::from_millis(150)).is_ok()
    }
}

/// Whether a server address can only be reached over the private network.
pub fn needs_network(addr: &str) -> bool {
    is_mesh_host(&split_host_port(addr).0)
}

pub fn is_mesh_host(host: &str) -> bool {
    host.ends_with(".ts.net")
        || host.starts_with("hearth-")
        || host.parse::<std::net::IpAddr>().map_or(false, |ip| crate::tailnet::is_tailnet_ip(&ip))
}

pub fn split_host_port(addr: &str) -> (String, u16) {
    let a = addr.trim();
    if let Ok(sa) = a.parse::<SocketAddr>() {
        return (sa.ip().to_string(), sa.port());
    }
    match a.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h.to_string(), p.parse().unwrap_or(crate::proto::DEFAULT_PORT)),
        _ => (a.trim_matches(['[', ']']).to_string(), crate::proto::DEFAULT_PORT),
    }
}

fn socks_connect(proxy: u16, host: &str, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    use std::io::{Error, ErrorKind};
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], proxy)), timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    s.write_all(&[5, 1, 0])?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r)?;
    if r != [5, 0] {
        return Err(Error::new(ErrorKind::Other, "the network proxy refused"));
    }
    let mut req = vec![5, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            req.push(1);
            req.extend_from_slice(&v4.octets());
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            req.push(4);
            req.extend_from_slice(&v6.octets());
        }
        Err(_) => {
            req.push(3);
            req.push(host.len().min(255) as u8);
            req.extend_from_slice(&host.as_bytes()[..host.len().min(255)]);
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req)?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head)?;
    if head[1] != 0 {
        let why = match head[1] {
            3 => "that computer's network isn't reachable",
            4 => "that computer isn't reachable",
            5 => "the connection was refused (is the server running?)",
            6 => "it took too long",
            _ => "the network couldn't connect",
        };
        return Err(Error::new(ErrorKind::Other, why));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l)?;
            l[0] as usize
        }
        _ => 0,
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest)?;
    s.set_read_timeout(None)?;
    s.set_write_timeout(None)?;
    Ok(s)
}

/// Open a connection to a Hearth server: through the Hearth network for private addresses,
/// directly for everything else.
pub fn dial(addr: &str, timeout: Duration) -> Result<TcpStream, String> {
    let (host, port) = split_host_port(addr);
    let mut ways: Vec<Option<Net>> =
        if is_mesh_host(&host) { nets().into_iter().chain([OWN]).filter(|n| n.proxy_up()).map(Some).collect() } else { Vec::new() };
    // This computer's own Tailscale app, when it has one, may be on yet another network.
    if !ways.is_empty() && std::path::Path::new("/sys/class/net/tailscale0").exists() {
        ways.push(None);
    }
    if !ways.is_empty() {
        return first_way(ways, &host, port, timeout).map_err(|e| {
            let why = match e.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                    "that computer didn't answer. Check that its Hearth network is on and that you're on the same network (use an invite code)".to_string()
                }
                _ => e.to_string(),
            };
            format!("Couldn't reach {host}:{port} through the Hearth network: {why}.")
        });
    }
    let with_port = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let sa = with_port
        .to_socket_addrs()
        .map_err(|e| format!("Can't find \"{host}\": {e}"))?
        .next()
        .ok_or_else(|| format!("Can't find \"{host}\""))?;
    TcpStream::connect_timeout(&sa, timeout).map_err(|e| {
        let why = crate::tailnet::explain_failure(addr).unwrap_or_else(|| "Check the address, and that the host is running.".into());
        format!("Couldn't reach {with_port}: {e}. {why}")
    })
}

fn one_way(way: Option<Net>, host: &str, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    let Some(net) = way else {
        let sa = (host, port).to_socket_addrs()?.next().ok_or(std::io::ErrorKind::NotFound)?;
        return TcpStream::connect_timeout(&sa, timeout);
    };
    socks_connect(net.proxy_port(), host, port, timeout)
}

/// Which network a computer was last found on.
static FOUND_ON: Mutex<Vec<(String, Option<Net>)>> = Mutex::new(Vec::new());

/// Connect over whichever network the computer is on: the one it was on last time, else all of
/// them at once, taking the first that gets through.
/// (`None` is this computer's own connection, without a Hearth network.)
fn first_way(mut ways: Vec<Option<Net>>, host: &str, port: u16, timeout: Duration) -> std::io::Result<TcpStream> {
    ways.dedup();
    let known = FOUND_ON.lock().unwrap().iter().find(|(h, _)| h == host).map(|(_, n)| *n);
    if let Some(n) = known.filter(|n| ways.contains(n)) {
        match one_way(n, host, port, timeout) {
            Ok(s) => return Ok(s),
            Err(e) if ways.len() == 1 => return Err(e),
            Err(_) => ways.retain(|w| *w != n),
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    for n in ways {
        let (tx, host) = (tx.clone(), host.to_string());
        std::thread::spawn(move || {
            let _ = tx.send((n, one_way(n, &host, port, timeout)));
        });
    }
    drop(tx);
    let mut why = None;
    for (n, r) in rx {
        match r {
            Ok(s) => {
                let mut f = FOUND_ON.lock().unwrap();
                f.retain(|(h, _)| h != host);
                f.push((host.to_string(), n));
                return Ok(s);
            }
            Err(e) => why = Some(e),
        }
    }
    Err(why.unwrap_or_else(|| std::io::ErrorKind::NotFound.into()))
}

// ---------------------------------------------------------------- invites

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Invite {
    /// Server name.
    pub n: String,
    /// The server's address on the Hearth network.
    pub a: String,
    /// Optional single-use key to join the network without signing in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k: Option<String>,
    /// Password of the server, when it has one and the host chose to include it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p: Option<String>,
    /// The server's public key: with it no private network is needed (see `door`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s: Option<String>,
    /// The one-time pass. A code without one only tells where the server is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<String>,
    /// More addresses to try.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub o: Vec<String>,
}

pub fn encode_invite(inv: &Invite) -> String {
    let json = serde_json::to_vec(inv).unwrap_or_default();
    format!("{INVITE_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json))
}

pub fn decode_invite(text: &str) -> Option<Invite> {
    let t = text.trim();
    let start = t.find(INVITE_PREFIX)?;
    let body: String = t[start + INVITE_PREFIX.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Ask Tailscale's web API something with the host's access token. The token goes to curl
/// through its input, never on the command line where other programs could see it.
fn api(token: &str, path: &str, post: Option<&str>) -> Result<serde_json::Value, String> {
    let token = token.trim();
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("That key has characters a Tailscale key never has. Copy it again.".into());
    }
    let mut config = format!(
        "url = \"https://api.tailscale.com/api/v2/{path}\"\nheader = \"Authorization: Bearer {token}\"\nsilent\nshow-error\nmax-time = 20\n"
    );
    if let Some(body) = post {
        let body = body.replace('\\', "\\\\").replace('"', "\\\"");
        config.push_str(&format!("request = \"POST\"\nheader = \"Content-Type: application/json\"\ndata = \"{body}\"\n"));
    }
    let mut child = host_cmd("curl", &["-K".into(), "-".into()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl isn't available ({e})"))?;
    child.stdin.take().unwrap().write_all(config.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| format!("Tailscale didn't answer as expected. {}", String::from_utf8_lossy(&out.stderr).trim()))?;
    if let Some(m) = v["message"].as_str() {
        return Err(format!("Tailscale said: {m}"));
    }
    Ok(v)
}

/// A single-use key for one friend, made with the host's Tailscale access token.
fn mint_key(token: &str) -> Result<String, String> {
    let body = r#"{"capabilities":{"devices":{"create":{"reusable":false,"ephemeral":false,"preauthorized":true}}},"expirySeconds":604800,"description":"Hearth invite"}"#;
    let v = api(token, "tailnet/-/keys", Some(body))?;
    v["key"].as_str().map(|s| s.to_string()).ok_or_else(|| "Tailscale didn't return a key.".into())
}

/// Whether a list of a network's devices (from the API) has the computer at `ip` in it.
fn lists_device(v: &serde_json::Value, ip: &str) -> bool {
    v["devices"].as_array().map_or(false, |a| {
        a.iter().any(|d| d["addresses"].as_array().map_or(false, |x| x.iter().any(|i| i.as_str() == Some(ip))))
    })
}

/// Check a key the host pasted for making invites, so a wrong one is noticed now and not when a
/// friend tries to join.
pub fn check_key(secret: &str) -> Result<String, String> {
    let s = secret.trim();
    if s.starts_with("tskey-client-") {
        return Err("That's an OAuth client secret. Make an access token or an auth key instead.".into());
    }
    if s.starts_with("tskey-api-") {
        let v = api(s, "tailnet/-/devices", None)?;
        let st = status();
        return match st.ip {
            Some(ip) if !lists_device(&v, &ip) => Err(format!(
                "That key is for a different Tailscale account. Make one with the account Hearth is signed in to{}.",
                st.network.map(|n| format!(" ({n})")).unwrap_or_default()
            )),
            _ => Ok("Key works. Each invite gets its own single-use key.".into()),
        };
    }
    if s.starts_with("tskey-") {
        return Ok("Key saved. Tailscale only checks this kind when a friend joins, so make sure Reusable was on.".into());
    }
    Err("That isn't a Tailscale key: they start with tskey-".into())
}

/// Make an invite code for a hosted server. `secret` is the host's one-time setup: a Tailscale
/// access token (a fresh single-use key per invite) or a reusable auth key (copied in).
pub fn make_invite(name: &str, port: u16, secret: &str, password: Option<String>) -> Result<String, String> {
    let st = status();
    let ip = st.ip.clone().ok_or("Turn on and sign in to the Hearth network first.")?;
    expose(port)?;
    let k = key_for(secret)?;
    Ok(encode_invite(&Invite { n: name.to_string(), a: format!("{ip}:{port}"), k, p: password, ..Default::default() }))
}

/// The key that goes into codes, from the host's one-time setup (see `make_invite`).
fn key_for(secret: &str) -> Result<Option<String>, String> {
    let s = secret.trim();
    Ok(if s.starts_with("tskey-api-") {
        Some(mint_key(s)?)
    } else if s.starts_with("tskey-") {
        Some(s.to_string())
    } else {
        None
    })
}

/// Add a network key to a friend code, when this computer can make one.
pub fn friend_key(secret: &str) -> Result<Option<String>, String> {
    if !status().connected() {
        return Ok(None);
    }
    key_for(secret)
}

/// Get onto a friend's network for private messages, unless they can be reached already.
pub fn meet_friend(code: &crate::dm::FriendCode, device: &str, progress: Arc<Mutex<Option<String>>>) -> Result<(), String> {
    let reach = || code.c.addrs.iter().filter(|a| needs_network(a)).any(|a| dial(a, Duration::from_secs(4)).is_ok());
    if code.c.addrs.is_empty() || reach() {
        return Ok(());
    }
    let Some(k) = &code.k else { return Ok(()) };
    if !installed() {
        install(&progress)?;
    }
    join_with_key(k, device, &progress).map(|_| ())
}

/// Everything needed to use an invite: set up the network part, join with the key, and wait
/// until the host's computer is reachable. Returns the address to join.
pub fn accept_invite(inv: &Invite, device: &str, progress: Arc<Mutex<Option<String>>>) -> Result<String, String> {
    if !installed() {
        install(&progress)?;
    }
    *progress.lock().unwrap() = Some("Starting the Hearth network…".into());
    if inv.k.is_none() || !nets().is_empty() {
        start_all();
    }
    let on_any = nets().iter().any(|n| n.status().connected());
    let reachable = |secs: u64| {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            if dial(&inv.a, Duration::from_secs(4)).is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(700));
        }
        false
    };
    if on_any && reachable(3) {
        return Ok(inv.a.clone());
    }
    match &inv.k {
        Some(k) => {
            join_with_key(k, device, &progress)?;
        }
        None if !on_any => {
            return Err(
                "This invite has no join key, so your Hearth needs to be on the host's network already. Ask the host to finish Hearth's one-time invite setup and send a new code."
                    .into(),
            )
        }
        None => {}
    }
    *progress.lock().unwrap() = Some("Connecting to the host's computer…".into());
    if reachable(30) {
        Ok(inv.a.clone())
    } else {
        Err("Joined the network, but the host's server didn't answer. Check that the server is running on the host's computer.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_that_need_the_network() {
        for a in ["100.101.102.103:7777", "hearth-pc:7777", "pc.tail1234.ts.net", "[fd7a:115c:a1e0::1]:7777"] {
            assert!(needs_network(a), "{a}");
        }
        for a in ["127.0.0.1:7777", "192.168.1.20:7777", "example.org:7777", "localhost"] {
            assert!(!needs_network(a), "{a}");
        }
    }

    #[test]
    fn finds_the_sign_in_page() {
        assert_eq!(first_url("Page didn't open? https://login.tailscale.com/a/abc123").as_deref(), Some("https://login.tailscale.com/a/abc123"));
        assert_eq!(first_url("Starting the Hearth network…"), None);
    }

    #[test]
    fn key_checks_that_need_no_internet() {
        assert!(check_key("hello").is_err());
        assert!(check_key("tskey-client-abc").is_err());
        assert!(check_key("tskey-auth-abc").is_ok());
        // Anything that could smuggle extra options to curl is refused before it runs.
        assert!(check_key("tskey-api-a\"\nurl = \"https://example.org").unwrap_err().contains("characters"));
        let v = serde_json::json!({"devices": [{"addresses": ["100.64.0.5", "fd7a:115c:a1e0::5"]}]});
        assert!(lists_device(&v, "100.64.0.5") && !lists_device(&v, "100.64.0.6"));
    }
}
