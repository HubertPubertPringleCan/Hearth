//! Asking the home router to open a port, the NAT-PMP way (RFC 6886). Many routers without UPnP
//! understand it. Everything goes to the router itself and nobody else.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const PORT: u16 = 5351;
/// How long an open port is asked for. It closes by itself that long after the server is gone.
pub const LEASE: u32 = 20 * 60;

/// A port the router keeps open for us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    /// The router's address on the internet, and the port there (not always the one asked for).
    pub ip: Ipv4Addr,
    pub port: u16,
    pub secs: u32,
}

/// The router this computer reaches the internet through (not a VPN's).
pub fn router() -> Option<SocketAddr> {
    // Test hook: a pretend router.
    if let Ok(a) = std::env::var("HEARTH_ROUTER") {
        return a.parse().ok();
    }
    router_in(&std::fs::read_to_string("/proc/net/route").ok()?).map(|ip| SocketAddr::from((ip, PORT)))
}

/// The gateway of the best default route in `/proc/net/route`.
fn router_in(routes: &str) -> Option<Ipv4Addr> {
    let mut best: Option<(u32, Ipv4Addr)> = None;
    for line in routes.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 8 || ["wg", "tun", "tap", "tailscale", "mullvad", "proton", "nord"].iter().any(|p| f[0].starts_with(p)) {
            continue;
        }
        let num = |i: usize| u32::from_str_radix(f[i], 16).ok();
        let (Some(to), Some(via), Some(mask), Ok(metric)) = (num(1), num(2), num(7), f[6].parse::<u32>()) else { continue };
        // Kept in memory order: the first byte of the address is the lowest one.
        let via = Ipv4Addr::from(via.to_le_bytes());
        if to == 0 && mask == 0 && (via.is_private() || via.is_link_local()) && best.is_none_or(|(m, _)| metric < m) {
            best = Some((metric, via));
        }
    }
    best.map(|(_, ip)| ip)
}

fn why(code: u16) -> &'static str {
    match code {
        1 => "it speaks another version",
        2 => "it doesn't allow this (look for \"NAT-PMP\" in its settings)",
        3 => "it isn't connected to the internet",
        4 => "it has no room for more open ports",
        5 => "it can't open ports",
        _ => "it gave a reason Hearth doesn't know",
    }
}

/// One question and its answer. Lost packets are asked again a few times.
fn ask<const N: usize>(s: &UdpSocket, question: &[u8]) -> Result<[u8; N], String> {
    for wait in [250, 500, 1000] {
        s.send(question).map_err(|e| e.to_string())?;
        let until = Instant::now() + Duration::from_millis(wait);
        while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            s.set_read_timeout(Some(left)).map_err(|e| e.to_string())?;
            let mut b = [0u8; 64];
            match s.recv(&mut b) {
                Ok(n) if n >= 4 && b[0] == 0 && b[1] == question[1] | 0x80 => {
                    let code = u16::from_be_bytes([b[2], b[3]]);
                    if code != 0 {
                        return Err(format!("the router said no: {}", why(code)));
                    }
                    if n >= N {
                        return Ok(b[..N].try_into().expect("length"));
                    }
                }
                Ok(_) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
                Err(_) => return Err("the router doesn't offer it".into()),
            }
        }
    }
    Err("the router didn't answer".into())
}

/// Only takes answers from the router.
fn line_to(router: SocketAddr) -> Result<UdpSocket, String> {
    let s = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    s.connect(router).map_err(|e| e.to_string())?;
    Ok(s)
}

fn map(s: &UdpSocket, inside: u16, outside: u16, secs: u32) -> Result<(u16, u32), String> {
    const TCP: u8 = 2;
    let mut q = vec![0, TCP, 0, 0];
    q.extend_from_slice(&inside.to_be_bytes());
    q.extend_from_slice(&outside.to_be_bytes());
    q.extend_from_slice(&secs.to_be_bytes());
    let a: [u8; 16] = ask(s, &q)?;
    if a[8..10] != inside.to_be_bytes() {
        return Err("the router answered about another port".into());
    }
    Ok((u16::from_be_bytes([a[10], a[11]]), u32::from_be_bytes([a[12], a[13], a[14], a[15]])))
}

/// The router's address on the internet. Changes nothing.
pub fn address(router: SocketAddr) -> Result<Ipv4Addr, String> {
    ask_address(&line_to(router)?)
}

fn ask_address(s: &UdpSocket) -> Result<Ipv4Addr, String> {
    let a: [u8; 12] = ask(s, &[0, 0])?;
    let ip = Ipv4Addr::new(a[8], a[9], a[10], a[11]);
    if ip.is_unspecified() {
        return Err("the router isn't connected to the internet".into());
    }
    Ok(ip)
}

/// Open `port` towards this computer for `secs`, or keep it open. `outside` is the port to ask for there: the
/// one the router gave last time.
pub fn open(router: SocketAddr, port: u16, outside: u16, secs: u32) -> Result<Opened, String> {
    let s = line_to(router)?;
    let ip = ask_address(&s)?;
    let (outside, secs) = map(&s, port, outside, secs)?;
    if outside == 0 || secs == 0 {
        return Err("the router didn't open the port".into());
    }
    Ok(Opened { ip, port: outside, secs })
}

/// Close it again.
pub fn close(router: SocketAddr, port: u16) -> Result<(), String> {
    map(&line_to(router)?, port, 0, 0).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pretend router that gives these answers, one per question ([] is silence), and returns
    /// the questions.
    fn pretend(answers: Vec<Vec<u8>>) -> (SocketAddr, std::thread::JoinHandle<Vec<Vec<u8>>>) {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let at = s.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for a in answers {
                let mut b = [0; 64];
                let Ok((n, from)) = s.recv_from(&mut b) else { break };
                asked.push(b[..n].to_vec());
                if !a.is_empty() {
                    s.send_to(&a, from).unwrap();
                }
            }
            asked
        });
        (at, t)
    }

    const IP: [u8; 12] = [0, 128, 0, 0, 0, 0, 0, 9, 203, 0, 113, 7];

    fn mapped(inside: u16, outside: u16, secs: u32) -> Vec<u8> {
        [&[0, 130, 0, 0, 0, 0, 0, 9][..], &inside.to_be_bytes(), &outside.to_be_bytes(), &secs.to_be_bytes()].concat()
    }

    #[test]
    fn opens_and_closes_a_port() {
        // The first question gets lost, and the router picks another port.
        let (at, t) = pretend(vec![vec![], IP.to_vec(), mapped(7777, 40001, 600), mapped(7777, 0, 0)]);
        assert_eq!(open(at, 7777, 7777, LEASE).unwrap(), Opened { ip: Ipv4Addr::new(203, 0, 113, 7), port: 40001, secs: 600 });
        close(at, 7777).unwrap();
        let asked = t.join().unwrap();
        assert_eq!(asked[1], [0, 0]);
        assert_eq!(asked[2], [0, 2, 0, 0, 0x1e, 0x61, 0x1e, 0x61, 0, 0, 0x04, 0xb0]);
        assert_eq!(asked[3], [0, 2, 0, 0, 0x1e, 0x61, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_no_is_explained_and_odd_answers_are_ignored() {
        let (at, _) = pretend(vec![IP.to_vec(), vec![0, 130, 0, 2, 0, 0, 0, 9]]);
        assert!(open(at, 7777, 7777, LEASE).unwrap_err().contains("doesn't allow"));
        for odd in [vec![1], vec![9; 64], vec![0, 128, 0, 0], mapped(1, 1, 1)] {
            let (at, _) = pretend(vec![odd; 3]);
            assert!(open(at, 7777, 7777, LEASE).is_err());
        }
        let (at, _) = pretend(vec![IP.to_vec(), mapped(22, 22, 600)]);
        assert!(open(at, 7777, 7777, LEASE).unwrap_err().contains("another port"));
    }

    #[test]
    fn finds_the_router() {
        let head = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
        let wifi = "wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n";
        let cable = "enp13s0\t00000000\t0100A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\nenp13s0\t0000A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
        let vpn = "wg0\t00000000\t0100000A\t0003\t0\t0\t50\t00000000\t0\t0\t0\n";
        assert_eq!(router_in(&format!("{head}{wifi}{vpn}{cable}")), Some(Ipv4Addr::new(192, 168, 0, 1)));
        assert_eq!(router_in(&format!("{head}{vpn}")), None);
    }
}
