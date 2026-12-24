//! A running server, tried from outside: by guests, and by people who shouldn't get in.
//! These connect to this computer's home network address, which the server treats like any
//! address on the internet.

use crate::door::{self, Identity, Key, Pass};
use crate::proto::*;
use crate::server::{lan_ip, run_server, Access, ServerConfig};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Srv {
    dir: PathBuf,
    port: u16,
}

impl Drop for Srv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Srv {
    fn start(port: u16) -> Srv {
        let dir = std::env::temp_dir().join(format!("hearth-doortest-{}-{port}", std::process::id()));
        let cfg = ServerConfig { name: "Test".into(), port, data_dir: dir.clone(), access: Access::Internet, password: "pw".into(), ..Default::default() };
        std::thread::spawn(move || run_server(cfg).unwrap());
        for _ in 0..100 {
            // It answers once everything is read in.
            let mut b = String::new();
            let ask = TcpStream::connect(("127.0.0.1", port)).and_then(|mut c| c.write_all(b"GET /info HTTP/1.0\r\n\r\n").and_then(|_| c.read_to_string(&mut b)));
            if ask.is_ok() && b.contains("hearth") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Srv { dir, port }
    }

    fn code(&self, admin: bool) -> (Key, Pass) {
        let c = crate::hosting::code_for(&self.dir, admin, 1, "someone").unwrap();
        split(&c)
    }

    fn outside(&self) -> TcpStream {
        let s = TcpStream::connect((lan_ip(), self.port)).unwrap();
        assert!(!s.peer_addr().unwrap().ip().is_loopback(), "this test needs a network connection");
        s
    }

    fn device(&self, name: &str) -> Identity {
        Identity::load(&self.dir.join(format!("test-{name}"))).unwrap()
    }

    /// Everything that comes back after sending this.
    fn send_raw(&self, what: &[u8]) -> Vec<u8> {
        let mut s = self.outside();
        let _ = s.write_all(what);
        let _ = s.shutdown(Shutdown::Write);
        let mut b = Vec::new();
        let _ = s.read_to_end(&mut b);
        b
    }

    fn join(&self, id: &Identity, key: &Key, pass: Option<&Pass>, number: &str) -> Result<Guest, String> {
        let s = self.outside();
        let (r, w) = door::enter(s.try_clone().unwrap(), id, key, pass).map_err(|_| "silence".to_string())?;
        s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut g = Guest { r: Box::new(r), w: Box::new(w), sock: s, id: 0, admin: false, cams: Vec::new() };
        g.hello(number)?;
        Ok(g)
    }
}

fn split(code: &str) -> (Key, Pass) {
    let i = crate::mesh::decode_invite(code).unwrap();
    (door::unhex(&i.s.unwrap()).unwrap(), door::unhex(&i.t.unwrap()).unwrap())
}

fn hello(number: &str) -> C2S {
    C2S::Hello {
        profile: Profile { name: format!("n{number}"), ..Default::default() },
        password: String::new(),
        version: PROTOCOL_VERSION,
        account: number.into(),
        device: "pc".into(),
        contact: None,
        local_key: String::new(),
        helper: false,
    }
}

struct Guest {
    r: Box<dyn Read>,
    w: Box<dyn Write>,
    sock: TcpStream,
    id: u32,
    admin: bool,
    /// The last byte of each camera picture that came.
    cams: Vec<u8>,
}

impl Guest {
    fn raw(&mut self, kind: u8, body: &[u8]) {
        let _ = self.w.write_all(&encode_packet(kind, &[body]));
    }

    /// Camera pictures that came since last time (they may arrive after what was said later).
    fn cameras(&mut self) -> Vec<u8> {
        self.settle();
        std::thread::sleep(Duration::from_millis(40));
        self.settle();
        std::mem::take(&mut self.cams)
    }

    fn say(&mut self, m: &C2S) {
        let _ = self.w.write_all(&encode_json(m));
    }

    fn next(&mut self) -> Option<S2C> {
        loop {
            let (kind, b) = read_packet(&mut self.r).ok()?;
            if kind == KIND_JSON {
                return Some(serde_json::from_slice(&b).unwrap());
            }
            if kind == KIND_CAMERA {
                self.cams.extend(b.last());
            }
        }
    }

    fn until<T>(&mut self, f: impl Fn(S2C) -> Option<T>) -> Option<T> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) {
            if let Some(t) = f(self.next()?) {
                return Some(t);
            }
        }
        None
    }

    fn hello(&mut self, number: &str) -> Result<(), String> {
        self.say(&hello(number));
        let r = self.until(|m| match m {
            S2C::Welcome { you, is_admin, .. } => Some(Ok((you, is_admin))),
            S2C::Rejected { reason } => Some(Err(reason)),
            S2C::Waiting => Some(Err("waiting".into())),
            _ => None,
        });
        (self.id, self.admin) = r.unwrap_or(Err("cut off".into()))?;
        Ok(())
    }

    fn guests(&mut self) -> Guests {
        self.settle();
        self.say(&C2S::GetGuests);
        self.until(|m| if let S2C::Guests { guests } = m { Some(guests) } else { None }).unwrap()
    }

    /// Make sure everything said so far was handled, and return what came meanwhile.
    fn settle(&mut self) -> Vec<S2C> {
        let t = now_millis();
        self.say(&C2S::Ping { t });
        let mut v = Vec::new();
        while let Some(m) = self.next() {
            if matches!(m, S2C::Pong { t: x } if x == t) {
                break;
            }
            v.push(m);
        }
        v
    }

    fn put_out(&mut self) -> bool {
        self.until(|m| matches!(m, S2C::Rejected { .. }).then_some(())).is_some() && self.next().is_none()
    }
}

const ANN: &str = "1111222233334444";
const BEN: &str = "5555666677778888";
const EVE: &str = "9999000099990000";

#[test]
fn strangers_learn_nothing_and_are_shut_out() {
    let s = Srv::start(7871);
    let (key, _) = s.code(false);
    let plain_hello = encode_json(&hello(EVE));
    let web = b"GET /info HTTP/1.0\r\n\r\n".repeat(30);
    let ws = b"GET /ws HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: x\r\n\r\n".repeat(10);
    for junk in [&plain_hello[..], &web, &ws, b"HRT1", &[0; 9000], b""] {
        assert!(s.send_raw(junk).is_empty());
    }
    // Even with the server's key: a device that isn't listed, and a pass that never was.
    let eve = s.device("eve");
    assert_eq!(s.join(&eve, &key, None, EVE).err().unwrap(), "silence");
    assert_eq!(s.join(&eve, &key, Some(&[5; 16]), EVE).err().unwrap(), "silence");
    // Someone who says nothing is hung up on.
    let t = Instant::now();
    let mut quiet = s.outside();
    assert_eq!(quiet.read(&mut [0; 9]).unwrap_or(0), 0);
    assert!(t.elapsed() < Duration::from_secs(8));
    // Too many wrong tries: now even a good code doesn't open from there, for a while.
    for _ in 0..20 {
        s.send_raw(&[1; 300]);
    }
    let (key, pass) = s.code(false);
    assert_eq!(s.join(&s.device("late"), &key, Some(&pass), BEN).err().unwrap(), "silence");
    // This computer itself still gets answers.
    let mut own = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    own.write_all(b"GET /info HTTP/1.0\r\n\r\n").unwrap();
    let mut b = String::new();
    own.read_to_string(&mut b).unwrap();
    assert!(b.contains("hearth"));
}

#[test]
fn codes_devices_and_removal() {
    let s = Srv::start(7872);
    let (key, pass) = s.code(true);
    let (ann_pc, ben_pc, eve_pc) = (s.device("ann"), s.device("ben"), s.device("eve"));
    let mut ann = s.join(&ann_pc, &key, Some(&pass), ANN).unwrap();
    assert!(ann.admin);
    // The code is used up.
    assert_eq!(s.join(&eve_pc, &key, Some(&pass), EVE).err().unwrap(), "silence");

    // Ann invites Ben.
    ann.say(&C2S::MakeCode { admin: false, hours: 1, label: "Ben".into() });
    let code = ann.until(|m| if let S2C::Code { code, .. } = m { Some(code) } else { None }).unwrap();
    let (_, bens) = split(&code);
    let mut ben = s.join(&ben_pc, &key, Some(&bens), BEN).unwrap();
    assert!(!ben.admin);

    // Ben can't do an admin's things, and only sees himself on the list.
    ben.say(&C2S::MakeCode { admin: true, hours: 1, label: "x".into() });
    ben.say(&C2S::RemovePerson { account: ann.guests().people[0].account.clone() });
    ben.say(&C2S::SetDoor { approve: false, address: "evil.example".into() });
    ben.say(&C2S::HostCode { key: String::new(), admin: true, hours: 1, label: String::new() });
    assert!(!ben.settle().iter().any(|m| matches!(m, S2C::Code { .. })));
    let seen = ben.guests();
    assert_eq!((seen.people.len(), seen.people[0].me, seen.codes.len()), (1, true, 0));
    let list = ann.guests();
    assert_eq!((list.people.len(), list.codes.len(), list.address.as_str()), (2, 0, ""));
    let ben_id = list.people.iter().find(|p| !p.me).unwrap().account.clone();
    // Nor remove Ann's device, or make a device code for her.
    ben.say(&C2S::RemoveDevice { key: door::hex(&ann_pc.public()) });
    ben.say(&C2S::MakeDeviceCode { account: Some(list.people.iter().find(|p| p.me).unwrap().account.clone()) });
    assert!(!ben.settle().iter().any(|m| matches!(m, S2C::Code { .. })));

    // Eve knows Ben's and Ann's numbers, and has a code of her own: she still isn't them.
    let (_, eves) = s.code(false);
    assert!(s.join(&eve_pc, &key, Some(&eves), BEN).err().unwrap().contains("already in use"));
    assert!(s.join(&eve_pc, &key, Some(&eves), ANN).err().unwrap().contains("already in use"));
    // Nor without a key, over a private network.
    let mut plain = TcpStream::connect(("127.0.0.1", crate::mesh::mesh_port(s.port))).unwrap();
    let C2S::Hello { profile, version, account, device, contact, local_key, .. } = hello(ANN) else { unreachable!() };
    plain.write_all(&encode_json(&C2S::Hello { profile, password: "pw".into(), version, account, device, contact, local_key, helper: false })).unwrap();
    let (_, b) = read_packet(&mut plain).unwrap();
    assert!(String::from_utf8_lossy(&b).contains("only gets in from its own devices"));
    // Knowing the local secret is no use through that entrance either.
    let mut plain = TcpStream::connect(("127.0.0.1", crate::mesh::mesh_port(s.port))).unwrap();
    let local = std::fs::read_to_string(s.dir.join("local.key")).unwrap();
    plain.write_all(&encode_json(&C2S::HostCode { key: local, admin: true, hours: 1, label: String::new() })).unwrap();
    assert!(read_packet(&mut plain).is_err());

    // Ben adds his laptop with a device code; it works once, for his number only.
    ben.say(&C2S::MakeDeviceCode { account: None });
    let code = ben.until(|m| if let S2C::Code { code, .. } = m { Some(code) } else { None }).unwrap();
    let (_, dev) = split(&code);
    assert!(s.join(&eve_pc, &key, Some(&dev), EVE).is_err());
    let laptop = s.device("laptop");
    let mut lap = s.join(&laptop, &key, Some(&dev), BEN).unwrap();
    assert_eq!(s.join(&eve_pc, &key, Some(&dev), BEN).err().unwrap(), "silence");
    // The laptop is lost: Ben removes it from his other device.
    ben.say(&C2S::RemoveDevice { key: door::hex(&laptop.public()) });
    assert!(lap.put_out());
    assert_eq!(s.join(&laptop, &key, None, BEN).err().unwrap(), "silence");

    // Ann removes Ben: he's out at once, nothing he still sends arrives, and he can't come back.
    ann.settle();
    let channel = 1;
    ann.say(&C2S::RemovePerson { account: ben_id });
    assert!(ann.until(|m| matches!(m, S2C::MemberLeft { .. }).then_some(())).is_some());
    ben.say(&C2S::Send { channel, text: "still here".into(), emojis: vec![], sticker: None });
    assert!(ben.put_out());
    assert!(!ann.settle().iter().any(|m| matches!(m, S2C::Message { .. })));
    assert_eq!(s.join(&ben_pc, &key, None, BEN).err().unwrap(), "silence");
    // Ann notices nothing, and stays in.
    ann.say(&C2S::Send { channel, text: "bye".into(), emojis: vec![], sticker: None });
    assert!(ann.until(|m| matches!(m, S2C::Message { .. }).then_some(())).is_some());
    // The files with the list are private, and hold no usable pass.
    use std::os::unix::fs::PermissionsExt;
    for f in ["accounts.json", "guests.json", "server.key"] {
        assert_eq!(std::fs::metadata(s.dir.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
    }
    assert!(!std::fs::read_to_string(s.dir.join("guests.json")).unwrap().contains(&door::hex(&eves)));
    let _ = ann.sock.shutdown(Shutdown::Both);
}

#[test]
fn a_copied_number_isnt_the_host() {
    let s = Srv::start(7874);
    let hi = |port: u16, proof: &str| {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let C2S::Hello { profile, version, account, device, contact, .. } = hello(ANN) else { unreachable!() };
        c.write_all(&encode_json(&C2S::Hello { profile, password: "pw".into(), version, account, device, contact, local_key: proof.into(), helper: false })).unwrap();
        let mut g = Guest { r: Box::new(c.try_clone().unwrap()), w: Box::new(c.try_clone().unwrap()), sock: c, id: 0, admin: false, cams: Vec::new() };
        g.until(|m| if let S2C::Welcome { is_admin, .. } = m { Some(is_admin) } else { None }).unwrap()
    };
    let proof = std::fs::read_to_string(s.dir.join("local.key")).unwrap();
    assert!(hi(s.port, &proof));
    // The same number again, from this computer without the proof, and from the private network with it.
    assert!(!hi(s.port, ""));
    assert!(!hi(crate::mesh::mesh_port(s.port), &proof));
    // Nor may someone with just the number make a device code for that account, which would be host.
    let mut c = TcpStream::connect(("127.0.0.1", crate::mesh::mesh_port(s.port))).unwrap();
    let C2S::Hello { profile, version, account, device, contact, .. } = hello(ANN) else { unreachable!() };
    c.write_all(&encode_json(&C2S::Hello { profile, password: "pw".into(), version, account, device, contact, local_key: String::new(), helper: false })).unwrap();
    let mut eve = Guest { r: Box::new(c.try_clone().unwrap()), w: Box::new(c.try_clone().unwrap()), sock: c, id: 0, admin: false, cams: Vec::new() };
    eve.say(&C2S::MakeDeviceCode { account: None });
    assert!(!eve.settle().iter().any(|m| matches!(m, S2C::Code { .. })), "a device code for a bare number");
    // An ordinary code doesn't make its holder the host either; one made for admins does.
    let (key, p) = s.code(false);
    let pc = s.device("ann");
    assert!(s.join(&pc, &key, Some(&p), ANN).err().unwrap().contains("runs this server"));
    let (key, p) = s.code(true);
    assert!(s.join(&pc, &key, Some(&p), ANN).unwrap().admin);
    // The host at the computer itself still gets in, though the account has keys now.
    assert!(hi(s.port, &proof));
}

#[test]
fn waiting_for_an_admins_yes() {
    let s = Srv::start(7873);
    let (key, pass) = s.code(true);
    let mut ann = s.join(&s.device("ann"), &key, Some(&pass), ANN).unwrap();
    ann.say(&C2S::SetDoor { approve: true, address: "home.example.org".into() });
    let addrs = ann.until(|m| if let S2C::Addresses { addrs } = m { Some(addrs).filter(|a| a[0].starts_with("home")) } else { None }).unwrap();
    assert_eq!(addrs[0], format!("home.example.org:{}", s.port));
    for (yes, who, number) in [(true, "ben", BEN), (false, "eve", EVE)] {
        let (_, p) = s.code(false);
        let id = s.device(who);
        let sock = s.outside();
        let (r, w) = door::enter(sock.try_clone().unwrap(), &id, &key, Some(&p)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut g = Guest { r: Box::new(r), w: Box::new(w), sock, id: 0, admin: false, cams: Vec::new() };
        assert_eq!(g.hello(number).unwrap_err(), "waiting");
        // Nothing said while waiting counts, and nothing is told.
        g.say(&C2S::Send { channel: 1, text: "let me in".into(), emojis: vec![], sticker: None });
        let list = ann.guests();
        let d = list.people.iter().flat_map(|p| &p.devices).find(|d| d.waiting).unwrap().clone();
        assert_eq!((d.key.clone(), d.code.as_str()), (door::hex(&id.public()), "someone"));
        assert!(!ann.settle().iter().any(|m| matches!(m, S2C::Message { .. } | S2C::MemberJoined { .. })));
        // An admin who comes later hears of it too.
        let mut again = s.join(&s.device("ann"), &key, None, ANN).unwrap();
        assert!(again.settle().iter().any(|m| matches!(m, S2C::Notice { text } if text.contains("waiting"))));
        ann.say(&C2S::Approve { key: d.key, yes });
        let first = g.until(|m| match m {
            S2C::Waiting => None,
            m => Some(m),
        });
        if yes {
            assert!(matches!(first, Some(S2C::Welcome { is_admin: false, .. })));
        } else {
            assert!(matches!(first, Some(S2C::Rejected { .. })));
            assert_eq!(s.join(&id, &key, None, number).err().unwrap(), "silence");
        }
    }
}

#[test]
fn a_music_player_is_nobody_and_viewers_are_announced() {
    let s = Srv::start(7879);
    let (key, pass) = s.code(true);
    let pc = s.device("ann");
    let mut ann = s.join(&pc, &key, Some(&pass), ANN).unwrap();
    let (_, bens) = s.code(false);
    let mut ben = s.join(&s.device("ben"), &key, Some(&bens), BEN).unwrap();

    // It comes in with Ann's key, but isn't Ann: no rights, no account, and her profile stays.
    let line = s.outside();
    let (r, w) = door::enter(line.try_clone().unwrap(), &pc, &key, None).unwrap();
    line.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    let mut bot = Guest { r: Box::new(r), w: Box::new(w), sock: line, id: 0, admin: false, cams: Vec::new() };
    let C2S::Hello { version, .. } = hello(ANN) else { unreachable!() };
    bot.say(&C2S::Hello {
        profile: Profile { name: "Music".into(), ..Default::default() },
        password: String::new(),
        version,
        account: ANN.into(),
        device: crate::music::DEVICE.into(),
        contact: None,
        local_key: String::new(),
        helper: true,
    });
    let (me, admin, account) = bot
        .until(|m| if let S2C::Welcome { you, is_admin, members, .. } = m { Some((you, is_admin, members.iter().find(|m| m.id == you).unwrap().account.clone())) } else { None })
        .unwrap();
    assert!(!admin && account.is_empty());
    let list = ann.guests();
    assert!(list.people.iter().all(|p| p.profile.name != "Music" && p.devices.iter().all(|d| d.name != crate::music::DEVICE)), "{list:?}");
    // Ann changing her profile doesn't rename it, and it can't change hers.
    ann.say(&C2S::UpdateProfile { profile: Profile { name: "Annie".into(), ..Default::default() } });
    bot.say(&C2S::UpdateProfile { profile: Profile { name: "Evil".into(), ..Default::default() } });
    bot.say(&C2S::CreateChannel { name: "mine".into(), kind: ChannelKind::Text });
    // Each waits for the server to handle its own: only then has everything arrived at Ben.
    ann.settle();
    bot.settle();
    let seen = ben.settle();
    assert!(!seen.iter().any(|m| matches!(m, S2C::MemberUpdated { member } if member.id == me || member.profile.name == "Evil")));
    assert!(!seen.iter().any(|m| matches!(m, S2C::Channels { .. })));

    // Whoever streams hears of viewers coming and going, once each, and so do the other viewers.
    ann.say(&C2S::StartStream { info: StreamInfo { width: 64, height: 64, fps: 30, kbps: 500, encoder: "x".into(), audio: false } });
    ann.settle();
    ben.settle();
    let views = |v: Vec<S2C>| v.into_iter().filter_map(|m| if let S2C::Viewer { stream, user, joined } = m { Some((stream, user, joined)) } else { None }).collect::<Vec<_>>();
    ben.say(&C2S::Watch { user: ann.id });
    ben.say(&C2S::Watch { user: ann.id });
    ben.settle();
    assert_eq!(views(ann.settle()), [(ann.id, ben.id, true)]);
    bot.say(&C2S::Watch { user: ann.id });
    bot.settle();
    assert_eq!(views(ben.settle()), [(ann.id, me, true)]);
    drop(bot);
    assert_eq!(ben.until(|m| if let S2C::Viewer { stream, user, joined } = m { Some((stream, user, joined)) } else { None }), Some((ann.id, me, false)));
    assert_eq!(views(ben.settle()), []);
    ben.say(&C2S::Unwatch { user: ann.id });
    ben.say(&C2S::Unwatch { user: ann.id });
    ben.settle();
    assert_eq!(views(ann.settle()).last(), Some(&(ann.id, ben.id, false)));

    // Taking Ann off the list would take her player along: it's tied to her key.
    assert!(ann.guests().people.iter().any(|p| p.profile.name == "Annie"));
}

#[test]
fn cameras_reach_only_the_same_call_and_only_when_wanted() {
    let s = Srv::start(7893);
    let (key, pass) = s.code(true);
    let mut ann = s.join(&s.device("ann"), &key, Some(&pass), ANN).unwrap();
    let (_, bens) = s.code(false);
    let mut ben = s.join(&s.device("ben"), &key, Some(&bens), BEN).unwrap();
    ann.say(&C2S::CreateChannel { name: "Room".into(), kind: ChannelKind::Voice });
    let call = ann.until(|m| if let S2C::Channels { channels } = m { channels.iter().find(|c| c.name == "Room").map(|c| c.id) } else { None }).unwrap();
    let info = StreamInfo { width: 64, height: 64, fps: 30, kbps: 500, encoder: "x".into(), audio: false };
    let (a, b) = (ann.id, ben.id);
    let camera_of = |v: &[S2C], who: u32| v.iter().rev().find_map(|m| if let S2C::MemberUpdated { member } = m { (member.id == who).then_some(member.camera.is_some()) } else { None });
    // Not in a call: no camera.
    ann.say(&C2S::StartCamera { info: info.clone() });
    assert_eq!(camera_of(&ben.settle(), a), None);
    ann.say(&C2S::JoinCall { channel: call });
    ann.say(&C2S::StartCamera { info });
    ann.settle();
    assert_eq!(camera_of(&ben.settle(), a), Some(true));
    let send = |g: &mut Guest, key: u8, n: u8| g.raw(KIND_CAMERA, &[key, n]);
    send(&mut ann, 1, 1);
    send(&mut ann, 0, 2);
    ann.settle();
    // From outside the call, asking doesn't help.
    ben.say(&C2S::Cameras { users: vec![a] });
    assert_eq!(ben.cameras(), [0u8; 0]);
    ben.say(&C2S::JoinCall { channel: call });
    send(&mut ann, 0, 3);
    ann.settle();
    assert_eq!(ben.cameras(), [0u8; 0], "nobody asked");
    // Asked: from the last whole picture on.
    ben.say(&C2S::Cameras { users: vec![a, b] });
    assert_eq!(ben.cameras(), [1, 2, 3]);
    send(&mut ann, 0, 4);
    ann.settle();
    assert_eq!(ben.cameras(), [4]);
    ben.say(&C2S::Cameras { users: vec![] });
    ben.settle();
    send(&mut ann, 1, 5);
    ann.settle();
    assert_eq!(ben.cameras(), [0u8; 0]);
    // Leaving the call turns it off.
    ann.say(&C2S::LeaveCall);
    ann.settle();
    assert_eq!(camera_of(&ben.settle(), a), Some(false));
}
