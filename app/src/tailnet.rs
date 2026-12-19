//! Private networking through Tailscale (WireGuard underneath). With it, a server needs no
//! open port on the internet: only devices on your private network (and people you share
//! this computer with) can reach it, and everything between them is encrypted. Works with
//! Tailscale's own coordination service or with Headscale, its open-source replacement.
//!
//! Everything here drives the `tailscale` command on this computer (and, for invite links,
//! Tailscale's web API with an access token the person creates once).

use serde::Deserialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Tailscale's address ranges: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
pub fn is_tailnet_ip(ip: &std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0xc0) == 64
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// Home-network (private) address ranges.
pub fn is_home_ip(ip: &std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        std::net::IpAddr::V6(v6) => {
            let s0 = v6.segments()[0];
            v6.is_loopback() || (s0 & 0xfe00) == 0xfc00 || (s0 & 0xffc0) == 0xfe80
        }
    }
}

fn in_sandbox() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// A program run on the host system when inside a sandbox.
fn host_cmd(program: &str, args: &[&str]) -> Command {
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

fn run_program(program: &str, args: &[&str], timeout: Duration) -> Result<(bool, String), String> {
    let mut child = host_cmd(program, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program} isn't available ({e})"))?;
    let start = std::time::Instant::now();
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
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

fn run(args: &[&str], timeout: Duration) -> Result<(bool, String), String> {
    run_program("tailscale", args, timeout).map_err(|_| "Tailscale isn't installed".to_string())
}

fn needs_permission(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("access denied") || t.contains("permission denied") || t.contains("checkprefs access denied") || t.contains("use 'sudo")
}

#[derive(Clone, Debug, Default)]
pub struct Peer {
    pub name: String,
    pub dns_name: String,
    pub os: String,
    pub online: bool,
    pub ip: Option<String>,
    /// Belongs to someone else (shared with you, or another person in your network).
    pub owner: String,
    pub mine: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TailnetStatus {
    pub installed: bool,
    /// The background service (tailscaled) answers.
    pub service_running: bool,
    /// Running, NeedsLogin, Stopped, NoState...
    pub state: String,
    pub ipv4: Option<String>,
    pub dns_name: Option<String>,
    pub auth_url: Option<String>,
    /// HTTPS certificates are switched on for the network (needed for a secure web address).
    pub https_ready: bool,
    pub devices_online: usize,
    pub devices: usize,
    /// The account / network this computer is signed in to.
    pub account: Option<String>,
    /// This computer's id (for invite links).
    pub device_id: Option<String>,
    pub peers: Vec<Peer>,
    pub error: Option<String>,
}

impl TailnetStatus {
    pub fn connected(&self) -> bool {
        self.state == "Running" && self.ipv4.is_some()
    }
    pub fn signed_out(&self) -> bool {
        self.state == "NeedsLogin" || self.state == "NoState"
    }
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(default, rename = "ID")]
    id: String,
    #[serde(default, rename = "HostName")]
    host_name: String,
    #[serde(default, rename = "DNSName")]
    dns_name: String,
    #[serde(default, rename = "OS")]
    os: String,
    #[serde(default, rename = "Online")]
    online: bool,
    #[serde(default, rename = "TailscaleIPs")]
    tailscale_ips: Vec<String>,
    #[serde(default, rename = "UserID")]
    user_id: u64,
}

#[derive(Deserialize)]
struct RawUser {
    #[serde(default, rename = "LoginName")]
    login_name: String,
    #[serde(default, rename = "DisplayName")]
    display_name: String,
}

#[derive(Deserialize)]
struct RawTailnet {
    #[serde(default, rename = "Name")]
    name: String,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(default, rename = "BackendState")]
    backend_state: String,
    #[serde(default, rename = "AuthURL")]
    auth_url: String,
    #[serde(rename = "Self")]
    me: Option<RawNode>,
    #[serde(default, rename = "Peer")]
    peer: Option<HashMap<String, RawNode>>,
    #[serde(default, rename = "User")]
    user: Option<HashMap<String, RawUser>>,
    #[serde(default, rename = "CertDomains")]
    cert_domains: Option<Vec<String>>,
    #[serde(default, rename = "CurrentTailnet")]
    current_tailnet: Option<RawTailnet>,
}

pub fn status() -> TailnetStatus {
    let (_, text) = match run(&["status", "--json"], Duration::from_secs(5)) {
        Ok(r) => r,
        Err(e) => return TailnetStatus { installed: false, error: Some(e), ..Default::default() },
    };
    let Some(start) = text.find('{') else {
        let lower = text.to_lowercase();
        return TailnetStatus {
            installed: !lower.contains("not found") && !lower.contains("no such file"),
            service_running: !lower.contains("failed to connect") && !lower.contains("is tailscaled running"),
            state: "Stopped".into(),
            error: Some(text.trim().chars().take(200).collect()),
            ..Default::default()
        };
    };
    let raw: RawStatus = match serde_json::from_str(&text[start..]) {
        Ok(r) => r,
        Err(e) => return TailnetStatus { installed: true, service_running: true, error: Some(e.to_string()), ..Default::default() },
    };
    let users = raw.user.unwrap_or_default();
    let me = raw.me;
    let my_user = me.as_ref().map(|m| m.user_id).unwrap_or(0);
    let mut peers: Vec<Peer> = raw
        .peer
        .unwrap_or_default()
        .into_values()
        .map(|p| {
            let owner = users
                .get(&p.user_id.to_string())
                .map(|u| if u.display_name.is_empty() { u.login_name.clone() } else { u.display_name.clone() })
                .unwrap_or_default();
            Peer {
                name: p.host_name,
                dns_name: p.dns_name.trim_end_matches('.').to_string(),
                os: p.os,
                online: p.online,
                ip: p.tailscale_ips.iter().find(|i| i.contains('.')).cloned(),
                owner,
                mine: p.user_id == my_user,
            }
        })
        .collect();
    peers.sort_by(|a, b| b.online.cmp(&a.online).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    TailnetStatus {
        installed: true,
        service_running: true,
        state: raw.backend_state,
        ipv4: me.as_ref().and_then(|m| m.tailscale_ips.iter().find(|i| i.contains('.')).cloned()),
        dns_name: me.as_ref().map(|m| m.dns_name.trim_end_matches('.').to_string()).filter(|s| !s.is_empty()),
        auth_url: Some(raw.auth_url).filter(|s| !s.is_empty()),
        https_ready: raw.cert_domains.map_or(false, |d| !d.is_empty()),
        devices_online: peers.iter().filter(|p| p.online).count(),
        devices: peers.len(),
        account: raw.current_tailnet.map(|t| t.name).filter(|s| !s.is_empty()),
        device_id: me.as_ref().map(|m| m.id.clone()).filter(|s| !s.is_empty()),
        peers,
        error: None,
    }
}

fn first_url(text: &str) -> Option<String> {
    text.split_whitespace().find(|w| w.starts_with("https://")).map(|s| s.trim_end_matches(['.', ',']).to_string())
}

pub fn open_in_browser(url: &str) {
    let _ = Command::new("xdg-open").arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Sign this computer in to a private network. Opens Tailscale's sign-in page in the browser
/// and keeps waiting in the background until the sign-in is finished. `login_server` is an
/// optional Headscale (open-source) coordination server; `new_account` adds another account.
pub fn sign_in(login_server: &str, new_account: bool, progress: Arc<Mutex<Option<String>>>) -> Result<String, String> {
    let user = std::env::var("USER").unwrap_or_default();
    let operator = format!("--operator={user}");
    let server = format!("--login-server={}", login_server.trim());
    let mut args: Vec<&str> = vec![if new_account { "login" } else { "up" }];
    if !new_account && !user.is_empty() {
        args.push(&operator);
    }
    if !login_server.trim().is_empty() {
        args.push(&server);
    }
    args.push("--timeout=300s");
    let mut child = host_cmd("tailscale", &args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Tailscale isn't installed".to_string())?;
    // The sign-in address appears in the command's output: open it as soon as it does.
    let mut all = String::new();
    let streams: Vec<Box<dyn std::io::Read + Send>> = vec![
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    let shared = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    for s in streams {
        let (shared, progress) = (shared.clone(), progress.clone());
        readers.push(std::thread::spawn(move || {
            for line in BufReader::new(s).lines().map_while(Result::ok) {
                if let Some(url) = first_url(&line) {
                    open_in_browser(&url);
                    *progress.lock().unwrap() = Some(format!("Finish signing in on the page that opened in your browser ({url})."));
                }
                shared.lock().unwrap().push_str(&line);
                shared.lock().unwrap().push('\n');
            }
        }));
    }
    let ok = child.wait().map(|s| s.success()).unwrap_or(false);
    for r in readers {
        let _ = r.join();
    }
    all.push_str(&shared.lock().unwrap());
    if ok || status().connected() {
        return Ok("Signed in. This computer is on your private network.".into());
    }
    if needs_permission(&all) {
        return Err("PERMISSION".into());
    }
    if all.to_lowercase().contains("timeout") || all.to_lowercase().contains("timed out") {
        return Err("Sign-in wasn't finished in time. Press Sign in to try again.".into());
    }
    Err(all.trim().chars().take(300).collect())
}

/// Let this person control Tailscale without typing a password each time (asks once).
pub fn grant_permission() -> Result<String, String> {
    let user = std::env::var("USER").unwrap_or_default();
    let operator = format!("--operator={user}");
    let (ok, text) = run_program("pkexec", &["tailscale", "set", &operator], Duration::from_secs(120))?;
    if ok {
        Ok("Done: Hearth can now sign in and change Tailscale settings for you.".into())
    } else {
        Err(format!("Permission wasn't granted. {}", text.trim().chars().take(200).collect::<String>()))
    }
}

/// Start Tailscale's background service and keep it starting with the computer.
pub fn start_service() -> Result<String, String> {
    let (ok, text) = run_program("pkexec", &["systemctl", "enable", "--now", "tailscaled"], Duration::from_secs(120))?;
    if ok {
        Ok("Tailscale's service is running.".into())
    } else {
        Err(format!("Couldn't start Tailscale's service. {}", text.trim().chars().take(200).collect::<String>()))
    }
}

fn simple(args: &[&str], done: &str) -> Result<String, String> {
    let (ok, text) = run(args, Duration::from_secs(20))?;
    if ok {
        Ok(done.into())
    } else if needs_permission(&text) {
        Err("PERMISSION".into())
    } else {
        Err(text.trim().chars().take(300).collect())
    }
}

pub fn sign_out() -> Result<String, String> {
    simple(&["logout"], "Signed out of the private network.")
}

pub fn turn_off() -> Result<String, String> {
    simple(&["down"], "Private network paused on this computer.")
}

pub fn turn_on() -> Result<String, String> {
    simple(&["up"], "Private network on.")
}

/// Accounts this computer has signed in to (id, label, current).
pub fn accounts() -> Vec<(String, String, bool)> {
    let Ok((_, text)) = run(&["switch", "--list"], Duration::from_secs(5)) else { return Vec::new() };
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if cols.len() < 2 {
                return None;
            }
            let current = l.trim_end().ends_with('*');
            Some((cols[0].to_string(), cols[1].to_string(), current))
        })
        .collect()
}

pub fn switch_account(id: &str) -> Result<String, String> {
    simple(&["switch", id], "Switched account.")
}

/// Create a link that shares this computer with a friend: they open it, sign in to their own
/// Tailscale and accept, and this computer appears on their private network. Uses Tailscale's
/// web API with an access token (made once at login.tailscale.com/admin/settings/keys).
pub fn create_share_link(token: &str, device_id: &str) -> Result<String, String> {
    let token = token.trim();
    if !token.starts_with("tskey-") {
        return Err("That doesn't look like a Tailscale access token (they start with tskey-).".into());
    }
    let url = format!("https://api.tailscale.com/api/v2/device/{device_id}/device-invites");
    // The token goes in through curl's standard input, never on a command line.
    let config = format!(
        "url = \"{url}\"\nrequest = \"POST\"\nheader = \"Authorization: Bearer {token}\"\nheader = \"Content-Type: application/json\"\ndata = \"[{{\\\"allowExitNode\\\":false}}]\"\nsilent\nshow-error\nmax-time = 20\n"
    );
    let mut child = host_cmd("curl", &["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl isn't available ({e})"))?;
    child.stdin.take().unwrap().write_all(config.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let body = String::from_utf8_lossy(&out.stdout).to_string();
    let v: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| format!("Tailscale didn't answer as expected. {}", String::from_utf8_lossy(&out.stderr).trim()))?;
    if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
        return Err(format!("Tailscale said: {msg}"));
    }
    v.as_array()
        .and_then(|a| a.first())
        .and_then(|i| i.get("inviteUrl"))
        .and_then(|u| u.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Tailscale didn't return an invite link.".into())
}

/// True when this computer can reach the internet: any of a few well-known public addresses
/// accepts a connection within 2 seconds (nothing is sent). Checked in parallel.
pub fn internet_reachable() -> bool {
    use std::net::{SocketAddr, TcpStream};
    let (tx, rx) = std::sync::mpsc::channel();
    for addr in ["1.1.1.1:443", "8.8.8.8:443", "9.9.9.9:443"] {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let ok = addr
                .parse::<SocketAddr>()
                .map(|a| TcpStream::connect_timeout(&a, std::time::Duration::from_secs(2)).is_ok())
                .unwrap_or(false);
            let _ = tx.send(ok);
        });
    }
    drop(tx);
    rx.iter().any(|ok| ok)
}

/// What the connection doctor found.
#[derive(Clone, Debug, Default)]
pub struct Diagnosis {
    /// Mullvad VPN is connected on this computer.
    pub mullvad_on: bool,
    /// Mullvad blocks the home network ("Local network sharing" off).
    pub mullvad_lan_blocked: bool,
    /// Traffic for private-network addresses goes into the VPN instead of Tailscale.
    pub tailnet_routed_into_vpn: bool,
    /// Tailscale can reach the internet's relays and other devices (None = not checked).
    pub tailscale_paths_ok: Option<bool>,
    /// Hearth's own fix (rules letting Tailscale past the VPN) is in place.
    pub fix_installed: bool,
    pub other_vpn: Option<String>,
}

impl Diagnosis {
    pub fn has_problem(&self) -> bool {
        self.mullvad_lan_blocked || self.tailnet_routed_into_vpn || self.tailscale_paths_ok == Some(false)
    }

    /// Plain explanations of each problem.
    pub fn problems(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.tailnet_routed_into_vpn {
            v.push("Mullvad VPN sends private-network traffic into its own tunnel, so it never reaches your friends' computers.".into());
        }
        if self.tailscale_paths_ok == Some(false) {
            v.push(
                "Tailscale can't reach its relays or other devices (it says \"running\", but nothing gets through). A VPN or firewall is blocking it."
                    .into(),
            );
        }
        if self.mullvad_lan_blocked {
            v.push("Mullvad blocks your home network (\"Local network sharing\" is off), so computers in your home can't reach each other.".into());
        }
        if let Some(o) = &self.other_vpn {
            v.push(format!("Another VPN ({o}) is on; if connections fail, it may be blocking them."));
        }
        v
    }
}

const FIX_TABLE: &str = "hearth-tailscale";

/// Check for the usual reasons private-network connections time out.
pub fn diagnose(deep: bool) -> Diagnosis {
    let mut d = Diagnosis::default();
    if let Ok((_, text)) = run_program("mullvad", &["status"], Duration::from_secs(4)) {
        d.mullvad_on = text.lines().next().map_or(false, |l| l.trim().starts_with("Connected") || l.contains("Connecting"));
        if d.mullvad_on {
            if let Ok((_, lan)) = run_program("mullvad", &["lan", "get"], Duration::from_secs(4)) {
                d.mullvad_lan_blocked = lan.to_lowercase().contains("block");
            }
        }
    }
    if let Ok((_, route)) = run_program("ip", &["route", "get", "100.100.100.100"], Duration::from_secs(3)) {
        let r = route.to_lowercase();
        d.tailnet_routed_into_vpn = !r.contains("tailscale0") && (r.contains("mullvad") || r.contains("wg") || r.contains("tun"));
        if d.tailnet_routed_into_vpn && !d.mullvad_on {
            d.other_vpn = route.split_whitespace().skip_while(|w| *w != "dev").nth(1).map(|s| s.to_string());
        }
    }
    if let Ok((_, rules)) = run_program("nft", &["list", "tables"], Duration::from_secs(3)) {
        d.fix_installed = rules.contains(FIX_TABLE);
    }
    if deep {
        if let Ok((_, text)) = run(&["netcheck"], Duration::from_secs(15)) {
            let t = text.to_lowercase();
            let udp_ok = t.contains("udp: true");
            let derp_ok = !t.contains("no response to latency probes") && t.contains("nearest derp");
            d.tailscale_paths_ok = Some(udp_ok || derp_ok);
        }
    }
    d
}

/// Let Tailscale and the home network work alongside Mullvad: allow the local network,
/// keep Tailscale's own traffic outside the VPN tunnel, and send private-network addresses to
/// Tailscale. Mullvad keeps protecting everything else. Asks for the password once.
pub fn fix_vpn_conflict() -> Result<String, String> {
    let mut done = Vec::new();
    if let Ok((ok, _)) = run_program("mullvad", &["lan", "set", "allow"], Duration::from_secs(8)) {
        if ok {
            done.push("allowed the home network in Mullvad");
        }
    }
    if let Ok((_, pid)) = run_program("pidof", &["tailscaled"], Duration::from_secs(3)) {
        for p in pid.split_whitespace() {
            if let Ok((ok, _)) = run_program("mullvad", &["split-tunnel", "add", p], Duration::from_secs(8)) {
                if ok {
                    done.push("kept Tailscale's own connection outside the VPN");
                }
            }
        }
    }
    // Rules (Mullvad's documented split-tunnel marks) so traffic to private-network
    // addresses, Tailscale's name lookups and its incoming traffic skip the VPN tunnel.
    let rules = format!(
        "table inet {FIX_TABLE}\n\
         delete table inet {FIX_TABLE}\n\
         table inet {FIX_TABLE} {{\n\
           chain out {{\n\
             type route hook output priority -100; policy accept;\n\
             ip daddr 100.64.0.0/10 ct mark set 0x00000f41 meta mark set 0x6d6f6c65;\n\
             ip6 daddr fd7a:115c:a1e0::/48 ct mark set 0x00000f41 meta mark set 0x6d6f6c65;\n\
           }}\n\
           chain inp {{\n\
             type filter hook input priority -100; policy accept;\n\
             iifname \"tailscale0\" ct mark set 0x00000f41 meta mark set 0x6d6f6c65;\n\
           }}\n\
         }}\n"
    );
    let dir = crate::settings::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("tailscale-alongside-vpn.nft");
    std::fs::write(&file, rules).map_err(|e| e.to_string())?;
    let path = file.to_string_lossy().to_string();
    let (ok, text) = run_program("pkexec", &["nft", "-f", &path], Duration::from_secs(120))?;
    if ok {
        done.push("sent private-network traffic to Tailscale");
    } else if done.is_empty() {
        return Err(format!("The fix wasn't applied: {}", text.trim().chars().take(200).collect::<String>()));
    }
    // Give Tailscale a moment to find its paths again.
    std::thread::sleep(Duration::from_secs(3));
    let after = diagnose(true);
    let mut msg = format!("Done: {}.", done.join(", "));
    if after.has_problem() {
        msg.push_str(" Some problems remain: ");
        msg.push_str(&after.problems().join(" "));
    } else {
        msg.push_str(" Connections should work now. (After restarting the computer, press Fix again if they stop.)");
    }
    Ok(msg)
}

/// Why a connection to `addr` might have failed, from what this computer can see.
pub fn explain_failure(addr: &str) -> Option<String> {
    let host = addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr).trim_matches(['[', ']']);
    let d = diagnose(false);
    if d.tailnet_routed_into_vpn || d.mullvad_lan_blocked {
        return Some(format!(
            "Likely cause: {} Open Private network and press \"Fix it\".",
            d.problems().join(" ")
        ));
    }
    let st = status();
    let ip: Option<std::net::IpAddr> = host.parse().ok();
    let on_tailnet = ip.map_or(false, |i| is_tailnet_ip(&i)) || host.ends_with(".ts.net");
    if on_tailnet {
        let peer = st.peers.iter().find(|p| p.ip.as_deref() == Some(host) || p.dns_name == host || p.dns_name.starts_with(&format!("{host}.")));
        return Some(match peer {
            None => "That computer isn't on your private network. Its Tailscale is probably signed in to a different account: share it with you (invite link) or sign both in to the same account.".into(),
            Some(p) if !p.online => format!("Tailscale shows \"{}\" as offline. Make sure Tailscale is on and signed in on that computer.", p.name),
            Some(_) => "That computer is on your private network, but its Hearth server didn't answer. Check that the server is running there, that you used the right port, and that the other computer has no VPN blocking Tailscale (open Private network there and look for \"Fix it\").".into(),
        });
    }
    if ip.map_or(false, |i| is_home_ip(&i)) {
        return Some(
            "Home-network addresses only work when both computers are on the same home network, and only if the server allows home Wi-Fi. \
             Servers are private-network only by default: use the server's private address (shown on its Home page) instead."
                .into(),
        );
    }
    None
}

/// A Hearth server found on a device of the private network.
#[derive(Clone, Debug)]
pub struct FoundServer {
    pub device: String,
    pub owner: String,
    pub mine: bool,
    pub addr: String,
    pub name: String,
    pub members: u64,
    pub password: bool,
}

/// Look for Hearth servers on the online devices of the private network (ports 7777-7786).
pub fn find_servers(peers: &[Peer]) -> Vec<FoundServer> {
    let found = Arc::new(Mutex::new(Vec::new()));
    let mut handles = Vec::new();
    for p in peers.iter().filter(|p| p.online) {
        let Some(ip) = p.ip.clone() else { continue };
        for port in crate::proto::DEFAULT_PORT..crate::proto::DEFAULT_PORT + 10 {
            let (found, p, ip) = (found.clone(), p.clone(), ip.clone());
            handles.push(std::thread::spawn(move || {
                let addr = format!("{ip}:{port}");
                let Ok(sa) = addr.parse::<std::net::SocketAddr>() else { return };
                let Ok(mut s) = std::net::TcpStream::connect_timeout(&sa, Duration::from_millis(700)) else { return };
                s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                if write!(s, "GET /info HTTP/1.0\r\nHost: {addr}\r\n\r\n").is_err() {
                    return;
                }
                let mut text = String::new();
                let _ = std::io::Read::read_to_string(&mut s, &mut text);
                let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
                let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else { return };
                if v["app"] != "hearth" {
                    return;
                }
                let host = if p.dns_name.is_empty() { ip.clone() } else { p.dns_name.clone() };
                found.lock().unwrap().push(FoundServer {
                    device: p.name.clone(),
                    owner: p.owner.clone(),
                    mine: p.mine,
                    addr: format!("{host}:{port}"),
                    name: v["name"].as_str().unwrap_or("Hearth").to_string(),
                    members: v["members"].as_u64().unwrap_or(0),
                    password: v["password"].as_bool().unwrap_or(false),
                });
            }));
        }
    }
    for h in handles {
        let _ = h.join();
    }
    let mut v = found.lock().unwrap().clone();
    v.sort_by(|a, b| a.device.cmp(&b.device).then(a.addr.cmp(&b.addr)));
    v
}

/// The HTTPS port Tailscale Serve offers for the n-th hosted server (it allows 443, 8443, 10000).
pub fn serve_port(index: usize) -> Option<u16> {
    [443u16, 8443, 10000].get(index).copied()
}

/// Give a server a secure https address on the private network (Tailscale Serve), so phones
/// get a full app: install to home screen, microphone, notifications.
pub fn serve_on(https_port: u16, local_port: u16) -> Result<String, String> {
    let https = format!("--https={https_port}");
    let target = format!("http://127.0.0.1:{local_port}");
    let (ok, text) = run(&["serve", "--bg", "--yes", &https, &target], Duration::from_secs(20))?;
    let st = status();
    if ok {
        let host = st.dns_name.unwrap_or_default();
        let port = if https_port == 443 { String::new() } else { format!(":{https_port}") };
        return Ok(format!("https://{host}{port}/"));
    }
    if let Some(url) = first_url(&text) {
        open_in_browser(&url);
        return Err(format!(
            "Secure addresses need HTTPS switched on for your private network. A page opened to switch it on ({url}); then press the button again."
        ));
    }
    if needs_permission(&text) {
        return Err("PERMISSION".into());
    }
    Err(text.trim().chars().take(300).collect())
}

pub fn serve_off(https_port: u16) {
    let https = format!("--https={https_port}");
    let _ = run(&["serve", &https, "off"], Duration::from_secs(10));
}

/// Is a secure address currently set up for this local port?
pub fn serve_url(local_port: u16) -> Option<String> {
    let (_, text) = run(&["serve", "status"], Duration::from_secs(5)).ok()?;
    let needle = format!("127.0.0.1:{local_port}");
    let mut current: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("https://") {
            current = l.split_whitespace().next().map(|s| s.to_string());
        }
        if l.contains(&needle) {
            if let Some(u) = &current {
                let u = u.trim_end_matches('/').to_string();
                return Some(format!("{u}/"));
            }
        }
    }
    None
}
