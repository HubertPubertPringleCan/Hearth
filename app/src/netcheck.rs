//! Finding out why a connection doesn't work, or whether it would: can this computer reach a
//! server, and can friends reach one hosted here without Tailscale? Asks only this computer, its
//! own router and the server in question. What can't be seen from inside a home (does the
//! provider let connections in?) is settled by a phone on mobile data, or a friend, opening a
//! link that only works during the test (`Outside`).

use crate::server::{is_public, Access, ServerStatus};
use crate::settings::Door;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Good,
    Note,
    Warn,
    Bad,
}

/// One finding, in plain words.
#[derive(Clone, Debug)]
pub struct Step {
    pub level: Level,
    pub title: String,
    pub detail: String,
    /// A command that would fix it.
    pub fix: Option<String>,
    /// The conclusion, after all the others.
    pub last: bool,
}

impl Step {
    fn new(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Step { level, title: title.into(), detail: detail.into(), fix: None, last: false }
    }

    fn last(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Step { last: true, ..Self::new(level, title, detail) }
    }
}

type Say<'a> = &'a (dyn Fn(Step) + Sync);

/// The findings as text to send to someone, without anybody's whole internet address.
pub fn as_text(steps: &[Step]) -> String {
    let mut t = format!("Hearth {} connection check\n", env!("CARGO_PKG_VERSION"));
    for s in steps {
        let mark = match s.level {
            Level::Good => "OK",
            Level::Note => "--",
            Level::Warn => "!!",
            Level::Bad => "NO",
        };
        t += &format!("{}[{mark}] {}", if s.last { "\n" } else { "" }, s.title);
        if !s.detail.is_empty() {
            t += &format!("\n     {}", s.detail);
        }
        t.push('\n');
    }
    t.split_inclusive(char::is_whitespace).map(hide_address).collect()
}

fn hide_address(word: &str) -> String {
    let core = word.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != ':' && c != '[' && c != ']').trim_end_matches(':');
    let ip = core.parse::<SocketAddr>().map(|a| a.ip()).or_else(|_| core.trim_matches(['[', ']']).parse::<IpAddr>());
    match ip {
        Ok(ip) if is_public(&ip) => {
            let hidden = match ip.to_canonical() {
                IpAddr::V4(v) => format!("{}.{}.x.x", v.octets()[0], v.octets()[1]),
                IpAddr::V6(v) => format!("{:x}:x:x", v.segments()[0]),
            };
            word.replace(core, &hidden)
        }
        _ => word.to_string(),
    }
}

// ------------------------------------------------------------------ joining

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Internet,
    Internet6,
    Home,
    Tailscale,
    Here,
}

fn place(ip: &IpAddr) -> Place {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        Place::Here
    } else if crate::tailnet::is_tailnet_ip(&ip) {
        Place::Tailscale
    } else if crate::tailnet::is_home_ip(&ip) {
        Place::Home
    } else if ip.is_ipv6() {
        Place::Internet6
    } else {
        Place::Internet
    }
}

impl Place {
    fn words(self) -> &'static str {
        match self {
            Place::Internet => "internet address",
            Place::Internet6 => "internet address, IPv6",
            Place::Home => "home network address",
            Place::Tailscale => "Tailscale address",
            Place::Here => "this computer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    Answer,
    Refused,
    Silence,
    NoWay,
    NotFound,
}

const WAIT: Duration = Duration::from_secs(5);

fn try_address(addr: &str) -> (Option<Place>, Got, Duration) {
    let t = Instant::now();
    let (host, port) = crate::mesh::split_host_port(addr);
    if crate::mesh::is_mesh_host(&host) {
        let got = if crate::mesh::dial(addr, WAIT).is_ok() { Got::Answer } else { Got::Silence };
        return (Some(Place::Tailscale), got, t.elapsed());
    }
    let Some(sa) = (host.as_str(), port).to_socket_addrs().ok().and_then(|mut a| a.next()) else {
        return (None, Got::NotFound, t.elapsed());
    };
    let got = match TcpStream::connect_timeout(&sa, WAIT) {
        Ok(_) => Got::Answer,
        Err(e) => match e.kind() {
            io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset => Got::Refused,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable | io::ErrorKind::AddrNotAvailable => Got::NoWay,
            _ => Got::Silence,
        },
    };
    (Some(place(&sa.ip())), got, t.elapsed())
}

/// The addresses and key in a server code, or a plain address with the key saved for it.
pub fn target(text: &str, saved: impl Fn(&str) -> Option<Door>) -> Option<(String, Option<Door>)> {
    let text = text.trim();
    if let Some(i) = crate::mesh::decode_invite(text) {
        let (addr, addrs) = (i.a, i.o.into_iter().take(12).collect());
        return Some((addr, i.s.map(|key| Door { key, pass: i.t, addrs })));
    }
    if text.is_empty() || text.contains(char::is_whitespace) || text.starts_with(crate::mesh::INVITE_PREFIX) {
        return None;
    }
    Some((text.to_string(), saved(text)))
}

/// Can this computer reach that server? A code stays unused.
pub fn check_join(addr: &str, door: Option<&Door>, say: Say) {
    let mut all = vec![addr.to_string()];
    all.extend(door.iter().flat_map(|d| d.addrs.iter().cloned()));
    let mut seen = std::collections::HashSet::new();
    all.retain(|a| seen.insert(a.clone()));

    let (tries, home, online) = std::thread::scope(|s| {
        let online = s.spawn(crate::tailnet::internet_reachable);
        // Our own internet address: servers in the same home look different from inside.
        let home = s.spawn(|| router_address().ok().map(|(ip, _)| ip));
        let tries: Vec<_> = all.iter().map(|a| (a, s.spawn(move || try_address(a)))).collect();
        let tries: Vec<_> = tries.into_iter().map(|(a, t)| (a.clone(), t.join().unwrap_or((None, Got::NotFound, WAIT)))).collect();
        (tries, home.join().unwrap_or(None), online.join().unwrap_or(false))
    });
    let anything = tries.iter().any(|(_, (_, g, _))| *g == Got::Answer);
    say(if online {
        Step::new(Level::Good, "This computer is online", "")
    } else if anything {
        Step::new(Level::Note, "This computer doesn't seem to be on the internet", "The server can be reached anyway.")
    } else {
        Step::new(Level::Bad, "This computer isn't on the internet", "Check its Wi-Fi or cable first.")
    });
    if let Some(vpn) = vpn_on() {
        say(Step::new(Level::Note, format!("A VPN is on ({vpn})"), "If nothing answers, try once without it: some VPNs block unusual ports."));
    }
    for (a, (p, got, took)) in &tries {
        let what = p.map_or("name", Place::words);
        say(match got {
            Got::Answer => Step::new(Level::Good, format!("{a} answers"), format!("{what}, after {} ms", took.as_millis().max(1))),
            Got::Refused => Step::new(Level::Warn, format!("{a} refused"), format!("{what}. A computer or router is there, but nothing listens on that port.")),
            Got::Silence => Step::new(Level::Warn, format!("{a} didn't answer"), format!("{what}. Nothing came back within {} seconds.", WAIT.as_secs())),
            Got::NoWay => Step::new(Level::Note, format!("{a} can't be reached from this network"), what),
            Got::NotFound => Step::new(Level::Warn, format!("{a} doesn't exist"), "That name isn't known. Check the spelling."),
        });
    }
    if anything {
        let open: Vec<String> = tries.iter().filter(|(_, (_, g, _))| *g == Got::Answer).map(|(a, _)| a.clone()).collect();
        say(who_is_it(&open, door));
        return;
    }
    let same_home = home.is_some_and(|h| tries.iter().any(|(a, _)| crate::mesh::split_host_port(a).0.parse::<IpAddr>().is_ok_and(|i| i == h)));
    let seen: Vec<_> = tries.iter().map(|(_, (p, g, _))| (*p, *g)).collect();
    say(join_verdict(&seen, same_home, online));
}

/// Something answers: is it the right server, and does it let this device in?
fn who_is_it(open: &[String], door: Option<&Door>) -> Step {
    let works = "You can join this server from this network.";
    match door {
        Some(d) => {
            let d = Door { addrs: open[1..].to_vec(), ..d.clone() };
            match crate::client::probe_door(&open[0], &d) {
                Ok(_) => Step::last(Level::Good, works, "It proved that it's the right server, and it lets this device in."),
                Err(e) if e.contains("couldn't prove") => {
                    Step::last(Level::Bad, "Something else answers there", "It couldn't prove that it's your friend's server, so nothing was sent to it. Ask them for a new code.")
                }
                Err(_) => Step::last(
                    Level::Warn,
                    "Your network is fine, but the server didn't let this device in",
                    "It hung up without a word. That happens when a code was already used or is too old, when the code only tells an address, when you were taken off the guest list, or when this computer's date is wrong. Ask for a new code.",
                ),
            }
        }
        None => match crate::client::probe(&open[0]) {
            Ok(m) => Step::last(Level::Good, works, m),
            Err(_) => Step::last(
                Level::Warn,
                "Your network is fine, but it didn't say that it's a Hearth server",
                "Servers open to the internet don't talk to anyone without a code. Ask the host for one and check that instead.",
            ),
        },
    }
}

fn join_verdict(tries: &[(Option<Place>, Got)], same_home: bool, online: bool) -> Step {
    let bad = |title: &str, detail: &str| Step::last(Level::Bad, title, detail);
    let internet: Vec<Got> = tries.iter().filter(|(p, _)| matches!(p, Some(Place::Internet | Place::Internet6))).map(|t| t.1).collect();
    let has = |p: Place| tries.iter().any(|t| t.0 == Some(p));
    if !online {
        return bad("This computer isn't online", "Get it back on the internet, then check again.");
    }
    if same_home {
        return bad(
            "That's your own home's address",
            "Many routers don't let you in through your own front door. From inside your home, use the server's home network address. Friends elsewhere may well get in: try the test from outside on the host's computer.",
        );
    }
    if !internet.is_empty() {
        if internet.contains(&Got::Refused) {
            return bad(
                "The host's home was reached, but the server wasn't",
                "Your network is fine. Either the server isn't running, or the host's router doesn't pass the port on to it. The host can find out which under Connection check > Host a server.",
            );
        }
        return bad(
            "Nothing came back from the host's home",
            "Either the port is closed there, or your network blocks it (school, work and hotel networks often do). To tell: check again over your phone's hotspot. If it works there, your network is the cause. If not, the host should run Connection check > Host a server.",
        );
    }
    if has(Place::Tailscale) {
        return bad(
            "This server is only on Tailscale",
            "The code or address has no internet address. Either turn Tailscale on at both ends, or ask the host to set the server to \"From anywhere, with a code\" and send you a new code.",
        );
    }
    if has(Place::Home) {
        return bad(
            "That address only works inside the host's home",
            "If you're there, check that the server is running and lets the home network in. If not, the host has to set it to \"From anywhere, with a code\" and send you a new code.",
        );
    }
    if has(Place::Here) {
        return bad("No server is running on this computer at that port", "Start it on the home screen, then check again.");
    }
    bad("That address doesn't exist", "Check that you copied all of it, or ask for a server code instead.")
}

// ------------------------------------------------------------------ hosting

/// The router's address on the internet, and how it was asked.
fn router_address() -> Result<(IpAddr, Way), String> {
    let quick = crate::natpmp::router().ok_or_else(|| "no router found".to_string()).and_then(|r| Ok((r, crate::natpmp::address(r)?)));
    let no = match quick {
        Ok((r, ip)) => return Ok((ip.into(), Way::NatPmp(r))),
        Err(e) => e,
    };
    // Tests have a pretend router; the real one stays out of it.
    if std::env::var_os("HEARTH_ROUTER").is_some() {
        return Err(no);
    }
    let gw = find_upnp().map_err(|e| format!("NAT-PMP: {no}; UPnP: {e}"))?;
    let ip = gw.get_external_ip().map_err(|e| format!("NAT-PMP: {no}; UPnP: {e}"))?;
    Ok((ip, Way::Upnp))
}

fn find_upnp() -> Result<igd_next::Gateway, String> {
    let mut quick = igd_next::SearchOptions::default();
    quick.timeout = Some(Duration::from_secs(4));
    igd_next::search_gateway(quick).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    NatPmp(SocketAddr),
    Upnp,
}

impl Way {
    fn name(self) -> &'static str {
        match self {
            Way::NatPmp(_) => "NAT-PMP",
            Way::Upnp => "UPnP",
        }
    }
}

/// Longer than a test lasts, so the port closes by itself if Hearth is gone by then.
const TEST_LEASE: u32 = 7 * 60;

/// A port opened for a test. Closes when dropped.
struct TestPort {
    way: Way,
    port: u16,
    ip: IpAddr,
    outside: u16,
}

impl TestPort {
    fn open(port: u16, way: Way) -> Result<TestPort, String> {
        match way {
            Way::NatPmp(r) => {
                let o = crate::natpmp::open(r, port, port, TEST_LEASE)?;
                Ok(TestPort { way, port, ip: o.ip.into(), outside: o.port })
            }
            Way::Upnp => {
                let gw = find_upnp()?;
                let local: IpAddr = crate::server::lan_ip().parse().map_err(|_| "no local address".to_string())?;
                gw.add_port(igd_next::PortMappingProtocol::TCP, port, SocketAddr::new(local, port), TEST_LEASE, "Hearth connection check").map_err(|e| e.to_string())?;
                let ip = gw.get_external_ip().map_err(|e| e.to_string())?;
                Ok(TestPort { way, port, ip, outside: port })
            }
        }
    }
}

impl Drop for TestPort {
    fn drop(&mut self) {
        let closed = match self.way {
            Way::NatPmp(r) => crate::natpmp::close(r, self.port),
            Way::Upnp => find_upnp().and_then(|gw| gw.remove_port(igd_next::PortMappingProtocol::TCP, self.outside).map_err(|e| e.to_string())),
        };
        if let Err(e) = closed {
            crate::settings::log_line(&format!("connection check: the router didn't close port {} ({e}); it does by itself within {} minutes", self.outside, TEST_LEASE / 60));
        }
    }
}

/// A VPN's connection on this computer (Tailscale doesn't count).
fn vpn_on() -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir("/sys/class/net").ok()?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    names.sort();
    names.into_iter().find(|n| ["wg", "tun", "mullvad", "proton", "nord"].iter().any(|p| n.starts_with(p)))
}

/// `7777`, `1025-65535`: does a firewall's list of open ports (`firewall-cmd --list-ports`) have it?
fn port_listed(list: &str, port: u16) -> bool {
    list.split_whitespace().filter_map(|p| p.strip_suffix("/tcp")).any(|p| {
        let (a, b) = p.split_once('-').unwrap_or((p, p));
        matches!((a.parse::<u16>(), b.parse::<u16>()), (Ok(a), Ok(b)) if (a..=b).contains(&port))
    })
}

/// What this computer's own firewall does with the port, when that can be seen.
fn firewall(port: u16) -> Option<Step> {
    let ask = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        crate::mesh::run_host("firewall-cmd", &args, Duration::from_secs(5)).ok().filter(|r| r.0).map(|r| r.1.trim().to_string())
    };
    if ask(&["--state"]).is_some() {
        let zone = crate::server::lan_interface()
            .and_then(|i| ask(&[&format!("--get-zone-of-interface={i}")]))
            .or_else(|| ask(&["--get-default-zone"]))
            .filter(|z| !z.is_empty() && z.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)))?;
        if zone == "trusted" || port_listed(&ask(&[&format!("--zone={zone}"), "--list-ports"])?, port) {
            return Some(Step::new(Level::Good, format!("This computer's firewall lets port {port} in"), ""));
        }
        let mut s = Step::new(Level::Bad, format!("This computer's firewall blocks port {port}"), "Run this in a terminal to allow it:");
        s.fix = Some(format!("sudo firewall-cmd --permanent --zone={zone} --add-port={port}/tcp && sudo firewall-cmd --reload"));
        return Some(s);
    }
    if std::fs::read_to_string("/etc/ufw/ufw.conf").is_ok_and(|t| t.lines().any(|l| l.trim().eq_ignore_ascii_case("ENABLED=yes"))) {
        let mut s = Step::new(Level::Warn, "This computer has a firewall (ufw)", format!("Hearth can't see its rules. If port {port} isn't allowed yet, run this in a terminal:"));
        s.fix = Some(format!("sudo ufw allow {port}/tcp"));
        return Some(s);
    }
    None
}

pub fn free_port(port: u16) -> bool {
    listen(port).is_ok()
}

fn listen(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("::", port)).or_else(|e| if e.kind() == io::ErrorKind::AddrInUse { Err(e) } else { TcpListener::bind(("0.0.0.0", port)) })
}

fn random_port() -> u16 {
    std::iter::repeat_with(|| {
        let mut b = [0; 2];
        let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
        20_000 + u16::from_be_bytes(b) % 12_000
    })
    .find(|p| free_port(*p))
    .expect("a free port")
}

/// Could friends reach a server on this computer without Tailscale? `server`: the one running on
/// `port`, if any. A port is opened on the router for a moment, with nothing behind it.
pub fn check_host(port: u16, server: Option<&ServerStatus>, say: Say) {
    let mut trouble = false;
    match server {
        Some(s) if s.access == Access::Internet => say(Step::new(Level::Good, format!("\"{}\" is running and lets people in with a code", s.name), "")),
        Some(s) => say(Step::new(
            Level::Note,
            format!("\"{}\" is running, but only for: {}", s.name, s.access.label()),
            "To let friends in without Tailscale, set \"Who can join\" to \"From anywhere, with a code\" in its settings.",
        )),
        None if free_port(port) => say(Step::new(Level::Note, format!("No server is running on port {port}"), "That's fine for this check.")),
        None => {
            trouble = true;
            say(Step::new(Level::Warn, format!("Another program uses port {port}"), "A Hearth server needs a port of its own. Choose another one."));
        }
    }
    let (fw, asked) = std::thread::scope(|s| {
        let fw = s.spawn(|| firewall(port));
        let asked = router_address();
        (fw.join().unwrap_or(None), asked)
    });
    if let Some(f) = fw {
        trouble |= f.level == Level::Bad;
        say(f);
    }
    if let Some(vpn) = vpn_on() {
        trouble = true;
        say(Step::new(Level::Warn, format!("A VPN is on ({vpn})"), "Friends come in through your home's address, but the answers may leave through the VPN and get lost. Turn it off while hosting, or let Hearth go around it."));
    }
    let lan = crate::server::lan_ip();
    let by_hand = format!("On your router's page, forward TCP port {port} to {lan} (this computer), and keep that address reserved for it.");
    let (ip, way) = match asked {
        Ok(a) => a,
        Err(e) => {
            crate::settings::log_line(&format!("connection check: {e}"));
            say(Step::new(Level::Warn, "Your router doesn't open ports for programs", "It didn't answer to NAT-PMP or UPnP. Maybe that can be turned on in its settings."));
            say(Step::last(Level::Warn, "You can probably host, but the port has to be opened by hand", format!("{by_hand} Then test it from outside. Your home's internet address is shown on the router's page too.")));
            return;
        }
    };
    if !is_public(&ip) {
        let shared = crate::tailnet::is_tailnet_ip(&ip);
        say(Step::new(
            Level::Bad,
            if shared { "Your provider shares one internet address among many homes" } else { "Another router is in front of yours" },
            if shared { format!("Your router's address, {ip}, can't be reached from outside.") } else { format!("Your router's address, {ip}, is itself a home network address.") },
        ));
        say(if shared {
            Step::last(Level::Bad, "Friends can't reach this home without Tailscale", "Ask your provider for a public IPv4 address of your own (some give one for free). Otherwise keep using Tailscale, or let a friend host whose check comes out better. Joining other servers works all the same.")
        } else {
            Step::last(Level::Warn, "Hosting needs a change to your routers", format!("Usually the provider's box is also a router. Set it to \"bridge mode\", or forward TCP port {port} on both: from the first to the second, and from the second to {lan}."))
        });
        return;
    }
    say(Step::new(Level::Good, "Your home has its own internet address", ip.to_string()));
    // A running server that opened its port already proves it.
    let opened = if server.is_some_and(|s| s.upnp == "forwarded") { Ok(()) } else { TestPort::open(random_port(), way).map(drop) };
    match opened {
        Ok(()) => say(Step::new(Level::Good, "Your router opens ports for Hearth", format!("It understands {}, so there's nothing to set up on it.", way.name()))),
        Err(e) => {
            crate::settings::log_line(&format!("connection check: {e}"));
            say(Step::new(Level::Warn, "Your router didn't want to open a port", format!("{e}.")));
            say(Step::last(Level::Warn, "You can probably host, but the port has to be opened by hand", format!("{by_hand} Then test it from outside.")));
            return;
        }
    }
    say(if trouble {
        Step::last(Level::Warn, "Almost: something on this computer is in the way", "See the points marked above. After that, test it from outside.")
    } else {
        Step::last(Level::Good, "Friends should be able to reach this computer", "One thing can't be seen from in here: whether your provider lets connections in. Test it from outside to be sure.")
    });
}

// ------------------------------------------------------------------ from outside

/// How long a test waits for the phone.
const TEST_TIME: Duration = Duration::from_secs(5 * 60);

/// Where a visitor of the test link came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum From {
    Outside,
    Home,
    /// Some routers put their own address on everything they pass on.
    Router,
}

pub fn came_from(peer: IpAddr, home: Option<IpAddr>, router: Option<IpAddr>) -> From {
    let peer = peer.to_canonical();
    if router == Some(peer) {
        From::Router
    } else if home == Some(peer) || !is_public(&peer) {
        From::Home
    } else {
        From::Outside
    }
}

/// Left in a running server's folder while a test goes on: it then answers this one link itself,
/// so that the real port gets tested.
#[derive(Serialize, Deserialize)]
struct Ticket {
    word: String,
    until: u64,
    home: Option<IpAddr>,
    router: Option<IpAddr>,
}

fn ticket_file(dir: &Path) -> PathBuf {
    dir.join("check.json")
}

fn seen_file(dir: &Path) -> PathBuf {
    dir.join("check-seen.json")
}

/// For the server: whether `s`, a stranger, opened the link of a test that's going on. They get
/// a page then; nobody else gets a word, as always.
pub fn answer_test(dir: &Path, s: &TcpStream) -> bool {
    let Some(t) = std::fs::read(ticket_file(dir)).ok().and_then(|b| serde_json::from_slice::<Ticket>(&b).ok()) else { return false };
    if crate::proto::now_secs() > t.until {
        return false;
    }
    let link = format!("GET /check/{} ", t.word);
    let mut head = vec![0; link.len()];
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    for _ in 0..50 {
        match s.peek(&mut head) {
            // Everything else shows within the first few bytes.
            Ok(n) if n == 0 || !link.as_bytes().starts_with(&head[..n]) => return false,
            Ok(n) if n == head.len() => {
                let Ok(peer) = s.peer_addr() else { return false };
                let from = came_from(peer.ip(), t.home, t.router);
                if greet(s, &t.word, from).is_ok() {
                    let _ = std::fs::write(seen_file(dir), serde_json::to_vec(&from).unwrap_or_default());
                }
                return true;
            }
            Ok(_) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
    false
}

/// Read the request, and show the page if it's for the test link. Otherwise say nothing.
fn greet(mut s: &TcpStream, word: &str, from: From) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let (mut head, mut b, until) = (Vec::new(), [0; 1024], Instant::now() + Duration::from_secs(5));
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut b)?;
        head.extend_from_slice(&b[..n]);
        if n == 0 || head.len() > 8192 || Instant::now() > until {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !head.starts_with(format!("GET /check/{word} ").as_bytes()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (sign, color, title, text) = match from {
        From::Outside => ("&#10004;", "#3ecf6e", "It works", "You reached the computer running Hearth from the internet. You can close this page."),
        From::Home => ("!", "#e8a33d", "You're still at home", "This device came in over the home network. Turn Wi-Fi off, and any VPN, then load this page again."),
        From::Router => ("&#10004;", "#3ecf6e", "You got through", "If Wi-Fi was off on this device, it works. If not, turn it off and load this page again."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Hearth</title>\
         <body style=\"margin:0;min-height:100vh;display:grid;place-content:center;text-align:center;font:18px system-ui;background:#1e1f24;color:#eee;padding:0 24px\">\
         <div style=\"font-size:72px;color:{color}\">{sign}</div><h1 style=\"margin:8px\">{title}</h1><p style=\"max-width:24em\">{text}</p>"
    );
    write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}", page.len())?;
    s.shutdown(std::net::Shutdown::Write)?;
    // Let the page arrive before hanging up.
    let _ = s.read(&mut b);
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct OutsideView {
    /// The link to open on the phone, once it can be opened.
    pub link: Option<String>,
    pub notes: Vec<String>,
    pub seen: Option<From>,
    pub ends: Option<Instant>,
    /// Over, with what went wrong if something did.
    pub over: Option<Result<(), String>>,
    /// The router doesn't tell the home's internet address: it has to be typed.
    pub needs_address: bool,
}

/// A test from outside, running in the background until someone gets through, it's stopped, it's
/// dropped or five minutes are over.
pub struct Outside {
    pub view: Arc<Mutex<OutsideView>>,
    stop: Arc<AtomicBool>,
    done: Option<std::thread::JoinHandle<()>>,
}

impl Outside {
    /// `server`: the one running on `port`, with its folder. `typed`: the home's internet
    /// address, for routers that don't tell. `news` is called when something changed.
    pub fn start(port: u16, server: Option<(ServerStatus, PathBuf)>, typed: Option<String>, news: impl Fn() + Send + 'static) -> Outside {
        let (view, stop) = (Arc::new(Mutex::new(OutsideView::default())), Arc::new(AtomicBool::new(false)));
        let (v, st) = (view.clone(), stop.clone());
        let done = std::thread::spawn(move || {
            let r = run_outside(port, server, typed, &v, &st, &news);
            let mut v = v.lock().unwrap();
            v.over = Some(r);
            v.ends = None;
            drop(v);
            news();
        });
        Outside { view, stop, done: Some(done) }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Stop, and wait until the port is closed again (for when Hearth quits).
    pub fn finish(mut self) {
        self.stop();
        if let Some(t) = self.done.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The files of a test in a server's folder, gone when it's over.
struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(ticket_file(&self.0));
        let _ = std::fs::remove_file(seen_file(&self.0));
    }
}

fn run_outside(port: u16, server: Option<(ServerStatus, PathBuf)>, typed: Option<String>, view: &Mutex<OutsideView>, stop: &AtomicBool, news: &dyn Fn()) -> Result<(), String> {
    let note = |t: String| {
        view.lock().unwrap().notes.push(t);
        news();
    };
    let typed = match typed.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(t.trim_matches(['[', ']']).parse::<IpAddr>().ok().filter(is_public).ok_or("That isn't an internet address. It looks like 203.0.113.7, on your router's page.")?),
        None => None,
    };
    let asked = router_address();
    // The server itself answers when it's open to the internet; otherwise a listener does.
    let own = server.filter(|(s, _)| s.access == Access::Internet && s.checks);
    let (listener, port) = match &own {
        Some(_) => (None, port),
        None => match listen(port) {
            Ok(l) => (Some(l), port),
            Err(_) => {
                let other = random_port();
                note(format!("Port {port} is in use, so this test uses port {other}. If your router is set up by hand, stop the program on port {port} first and test again."));
                (Some(listen(other).map_err(|e| format!("Couldn't listen on port {other}: {e}"))?), other)
            }
        },
    };
    let mut outside = port;
    let mut home = typed.or(asked.as_ref().ok().map(|a| a.0).filter(is_public));
    let mut opened = None;
    match (&own, &asked) {
        // The server looks after its own port, and that's what has to work.
        (Some((s, _)), _) if s.upnp == "forwarded" => outside = s.public_port.unwrap_or(port),
        (Some(_), _) => note(format!("The server didn't open the port on your router itself. This only works if you forwarded TCP port {port} to {} by hand.", crate::server::lan_ip())),
        (_, Ok((_, way))) => match TestPort::open(port, *way) {
            Ok(t) => {
                outside = t.outside;
                home = home.or(Some(t.ip).filter(is_public));
                opened = Some(t);
            }
            Err(e) => note(format!("Your router didn't open the port ({e}). This only works if you forwarded TCP port {port} to {} by hand.", crate::server::lan_ip())),
        },
        (_, Err(_)) => note(format!("Your router doesn't open ports by itself. This only works if you forwarded TCP port {port} to {} by hand.", crate::server::lan_ip())),
    }
    let Some(home) = home else {
        view.lock().unwrap().needs_address = true;
        return Err(match asked {
            Ok((ip, _)) => format!("Your router's address, {ip}, can't be reached from the internet, so there's no link to open. If another router is in front, type the address that one has."),
            Err(_) => "Your router doesn't tell your home's internet address. Type it (it's on the router's page), then start again.".into(),
        });
    };
    let word = word();
    let router = crate::natpmp::router().map(|r| r.ip());
    let files = match &own {
        Some((_, dir)) => {
            let t = Ticket { word: word.clone(), until: crate::proto::now_secs() + TEST_TIME.as_secs(), home: Some(home), router };
            let files = Files(dir.clone());
            let _ = std::fs::remove_file(seen_file(dir));
            crate::server::write_private(&ticket_file(dir), &t);
            if !ticket_file(dir).exists() {
                return Err("Couldn't tell the server about the test.".into());
            }
            Some(files)
        }
        None => None,
    };
    let ends = Instant::now() + TEST_TIME;
    {
        let mut v = view.lock().unwrap();
        v.link = Some(format!("http://{}/check/{word}", SocketAddr::new(home, outside)));
        v.ends = Some(ends);
    }
    news();
    if let Some(l) = &listener {
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let busy = Arc::new(());
    while !stop.load(Ordering::Relaxed) && Instant::now() < ends {
        while let Some((s, peer)) = listener.as_ref().and_then(|l| l.accept().ok()) {
            if Arc::strong_count(&busy) > 30 {
                continue;
            }
            let (tx, word, busy, from) = (tx.clone(), word.clone(), busy.clone(), came_from(peer.ip(), Some(home), router));
            std::thread::spawn(move || {
                let _busy = busy;
                if s.set_nonblocking(false).is_ok() && greet(&s, &word, from).is_ok() {
                    let _ = tx.send(from);
                }
            });
        }
        let from = rx.try_recv().ok().or_else(|| {
            let f = seen_file(&files.as_ref()?.0);
            let from = serde_json::from_slice(&std::fs::read(&f).ok()?).ok()?;
            let _ = std::fs::remove_file(f);
            Some(from)
        });
        if let Some(from) = from {
            let mut v = view.lock().unwrap();
            if v.seen != Some(From::Outside) {
                v.seen = Some(from);
            }
            drop(v);
            news();
            if from == From::Outside {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop((files, opened));
    Ok(())
}

/// Short enough to type, too many to guess in five minutes.
fn word() -> String {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut b = [0u8; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("random numbers");
    b.iter().map(|x| LETTERS[(x % 32) as usize] as char).collect()
}

// ------------------------------------------------------------------ in a terminal

fn print(s: Step) {
    let mark = match s.level {
        Level::Good => "✔",
        Level::Note => "·",
        Level::Warn => "!",
        Level::Bad => "✖",
    };
    println!("{}{mark} {}", if s.last { "\n" } else { "" }, s.title);
    if !s.detail.is_empty() {
        println!("  {}", s.detail);
    }
    if let Some(f) = s.fix {
        println!("  {f}");
    }
}

/// `hearth --check-join CODE`
pub fn join_in_terminal(text: &str) {
    let doors = crate::settings::Settings::load().doors;
    match target(text, |a| doors.get(a).cloned()) {
        Some((addr, door)) => check_join(&addr, door.as_ref(), &print),
        None => println!("That isn't a server code or address."),
    }
}

/// `hearth --check-host [--port N] [--data DIR] [--outside] [--address IP]`
pub fn host_in_terminal(port: u16, dir: &Path, outside: bool, typed: Option<String>) -> bool {
    let cfg = crate::server::ServerConfig { data_dir: dir.to_path_buf(), port, ..Default::default() };
    let server = crate::hosting::status(&cfg).filter(|s| s.port == port);
    check_host(port, server.as_ref(), &print);
    if !outside {
        println!("\nAdd --outside to test it with a phone on mobile data.");
        return true;
    }
    println!("\nOpening the way for a test…");
    let (tx, rx) = std::sync::mpsc::channel();
    let test = Outside::start(port, server.map(|s| (s, dir.to_path_buf())), typed, move || {
        let _ = tx.send(());
    });
    let (mut notes, mut told, mut home) = (0, false, false);
    for _ in rx {
        let v = test.view.lock().unwrap().clone();
        for n in &v.notes[notes..] {
            println!("! {n}");
        }
        notes = v.notes.len();
        if let (Some(l), false) = (&v.link, told) {
            told = true;
            println!("On a phone with Wi-Fi and VPN off, open this within 5 minutes:\n\n  {l}\n\nWaiting…");
        }
        if matches!(v.seen, Some(From::Home | From::Router)) && !home {
            home = true;
            println!("! Someone opened it from your home network. Turn Wi-Fi off on the phone and load it again.");
        }
        if let Some(r) = v.over {
            match (r, v.seen) {
                (Err(e), _) => println!("✖ {e}{}", if v.needs_address { "\n  (--address IP)" } else { "" }),
                (_, Some(From::Outside)) => println!("✔ It works: friends can reach this computer without Tailscale."),
                _ => println!("✖ Nobody got through from outside. The port is closed somewhere on the way: at your router or at your provider."),
            }
            return v.seen == Some(From::Outside);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_in_the_way() {
        use Got::*;
        use Place::*;
        let v = |t: &[(Place, Got)], home, online| join_verdict(&t.iter().map(|(p, g)| (Some(*p), *g)).collect::<Vec<_>>(), home, online).title;
        assert!(v(&[(Internet, Refused), (Home, Silence)], false, true).contains("server wasn't"));
        assert!(v(&[(Internet, Silence), (Tailscale, Silence)], false, true).contains("Nothing came back"));
        assert!(v(&[(Internet, Refused)], true, true).contains("own home"));
        assert!(v(&[(Internet, Silence)], false, false).contains("isn't online"));
        assert!(v(&[(Tailscale, Silence), (Home, NoWay)], false, true).contains("only on Tailscale"));
        assert!(v(&[(Home, Silence)], false, true).contains("inside the host's home"));
        assert!(v(&[(Here, Refused)], false, true).contains("this computer"));
        assert!(join_verdict(&[(None, NotFound)], false, true).title.contains("doesn't exist"));
    }

    #[test]
    fn reads_the_firewalls_list() {
        let list = "80/tcp 1025-65535/udp 7777/tcp 8000-8010/tcp";
        for (port, open) in [(80, true), (7777, true), (8005, true), (8010, true), (8011, false), (5000, false)] {
            assert_eq!(port_listed(list, port), open, "{port}");
        }
        assert!(!port_listed("", 80));
    }

    #[test]
    fn results_leave_internet_addresses_out() {
        let steps = [
            Step::new(Level::Good, "104.34.1.2:7777 answers", "after 5 ms"),
            Step::new(Level::Good, "[2600:1700:abcd::1]:7777 refused", "Your router's address, 104.34.1.2, and 192.168.0.5."),
            Step::last(Level::Bad, "Your home has 104.34.1.2", "(2600:1700:abcd::1)"),
        ];
        let t = as_text(&steps);
        assert!(!t.contains(".1.2") && !t.contains("abcd"), "{t}");
        assert!(t.contains("104.34.x.x:7777 answers") || t.contains("104.34.x.x answers"), "{t}");
        assert!(t.contains("192.168.0.5") && t.contains("5 ms"));
    }

    #[test]
    fn knows_where_a_phone_came_from() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let from = |p: &str| came_from(ip(p), Some(ip("104.34.1.2")), Some(ip("192.168.0.1")));
        assert_eq!(from("172.56.1.1"), From::Outside);
        assert_eq!(from("::ffff:172.56.1.1"), From::Outside);
        assert_eq!(from("192.168.0.7"), From::Home);
        assert_eq!(from("104.34.1.2"), From::Home);
        assert_eq!(from("192.168.0.1"), From::Router);
    }

    #[test]
    fn takes_codes_and_addresses() {
        let none = |_: &str| None;
        let code = crate::mesh::encode_invite(&crate::mesh::Invite { n: "S".into(), a: "104.34.1.2:7777".into(), s: Some("ab".into()), o: vec!["192.168.0.5:7777".into()], ..Default::default() });
        let (a, d) = target(&format!(" {code} "), none).unwrap();
        assert_eq!((a.as_str(), d.unwrap().addrs.len()), ("104.34.1.2:7777", 1));
        assert!(target("example.org:7777", none).unwrap().1.is_none());
        assert!(target("example.org", |_| Some(Door { key: "k".into(), pass: None, addrs: vec![] })).unwrap().1.is_some());
        for bad in ["", "  ", "hearth1:abc", "two words"] {
            assert!(target(bad, none).is_none(), "{bad}");
        }
    }

    /// Only the link's visitors get an answer, whatever else is tried.
    #[test]
    fn only_the_link_gets_an_answer() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let dir = std::env::temp_dir().join(format!("hearth-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ask = |text: &str| {
            let mut c = TcpStream::connect(at).unwrap();
            c.write_all(text.as_bytes()).unwrap();
            let (s, _) = l.accept().unwrap();
            let yes = answer_test(&dir, &s);
            drop(s);
            let mut got = String::new();
            let _ = c.read_to_string(&mut got);
            assert_eq!(yes, got.contains("still at home"), "{text}");
            yes
        };
        let link = "GET /check/abcd2345 HTTP/1.1\r\nHost: x\r\n\r\n";
        assert!(!ask(link), "no test is going on");
        let ticket = |until| Ticket { word: "abcd2345".into(), until, home: None, router: None };
        crate::server::write_private(&ticket_file(&dir), &ticket(crate::proto::now_secs() + 60));
        assert!(ask(link));
        assert!(seen_file(&dir).exists());
        for other in ["GET /check/abcd2346 HTTP/1.1\r\n\r\n", "GET /check/ HTTP/1.1\r\n\r\n", "GET / HTTP/1.1\r\n\r\n", "GET /check/abcd2345x HTTP/1.1\r\n\r\n", "HRT1 and so on"] {
            assert!(!ask(other), "{other}");
        }
        crate::server::write_private(&ticket_file(&dir), &ticket(crate::proto::now_secs() - 1));
        assert!(!ask(link), "the test is over");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
