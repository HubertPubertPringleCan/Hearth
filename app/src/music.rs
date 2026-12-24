//! The music player: a member that joins a call like the test person and plays songs from YouTube
//! to everyone in it. It runs in the Hearth of whoever summoned it, which fetches each song (see
//! `grab`), keeps it only until it has been played, and sends it as the player's voice.
//!
//! Everybody in the call can use it. Their apps send it orders, and it tells them what's playing
//! and what's next, both passed on by the server as they are (`Relay`). So the server needs to
//! know nothing about music, and apps from before this simply hear a member playing music.

use crate::grab::Grab;
use crate::media::SoundStream;
use crate::opus;
use crate::proto::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::BufReader;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const NAME: &str = "Music";
/// What it calls its device. That's how apps recognise it.
pub const DEVICE: &str = "music player";
pub const MAX_QUEUE: usize = 100;
/// Leaves by itself after this long without anybody in its call.
const ALONE: Duration = Duration::from_secs(5 * 60);
/// Songs fetched ahead may take this much room on disk.
const AHEAD: u64 = 500 << 20;
const FRAME: Duration = Duration::from_millis(20);

// ---------------------------------------------------------------- what's asked for

/// A song as someone asked for it. Only YouTube, and only by a video's own number or by words: the
/// player runs on one person's computer and takes orders from others, so it never opens an address
/// they made up.
#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Video(String),
    Words(String),
}

impl Query {
    pub fn parse(text: &str) -> Result<Query, String> {
        let t = text.trim();
        // (Only plain letters, so both stay the same length.)
        let low = t.to_ascii_lowercase();
        let bare = low.trim_start_matches("https://").trim_start_matches("http://");
        let host = bare.split(['/', '?', '#']).next().unwrap_or("");
        let youtube = host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com");
        if youtube {
            // The part after the host, as typed: video numbers have capitals.
            let rest = &t[t.len() - (bare.len() - host.len())..];
            let id = |s: &str| {
                let id: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
                (id.len() == 11).then_some(id)
            };
            let after = |mark: &str| rest.find(mark).and_then(|i| id(&rest[i + mark.len()..]));
            let found = if host == "youtu.be" { after("/") } else { ["?v=", "&v=", "/shorts/", "/live/", "/embed/"].iter().find_map(|m| after(m)) };
            return found.map(Query::Video).ok_or_else(|| "That link isn't one video. Open the song on YouTube and copy its link.".into());
        }
        if low.contains("://") || low.starts_with("www.") {
            return Err("The music player only takes YouTube links, or the name of a song.".into());
        }
        let words: String = t.chars().filter(|c| !c.is_control()).take(150).collect();
        if words.trim().chars().count() < 2 {
            return Err("Paste a YouTube link or type the name of a song.".into());
        }
        Ok(Query::Words(words.trim().to_string()))
    }

    pub fn for_ytdlp(&self) -> String {
        match self {
            Query::Video(id) => format!("https://www.youtube.com/watch?v={id}"),
            Query::Words(w) => format!("ytsearch1:{w}"),
        }
    }

    /// What to show until its title is known.
    fn label(&self) -> String {
        match self {
            Query::Video(id) => format!("youtu.be/{id}"),
            Query::Words(w) => w.clone(),
        }
    }
}

/// What people can tell the player.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Order {
    Add { what: String },
    /// Play this one from the queue right away.
    Play { id: u64 },
    Remove { id: u64 },
    Skip,
    Pause { on: bool },
    /// For everybody, in percent.
    Volume { percent: u8 },
    /// Come to my call.
    Come,
    Leave,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Track {
    pub id: u64,
    pub title: String,
    /// 0 while it isn't known.
    pub seconds: f64,
    /// Who asked for it.
    pub by: String,
    /// It's here and can be played.
    pub ready: bool,
}

/// What the player tells everyone.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct State {
    pub now: Option<Track>,
    /// Seconds played of it.
    pub at: f64,
    pub paused: bool,
    pub volume: u8,
    pub queue: Vec<Track>,
    /// What it's busy with, and what went wrong last.
    pub busy: String,
    pub error: String,
}

#[derive(Serialize, Deserialize)]
enum Said {
    State(State),
    Order(Order),
}

/// How it looks on the wire: `{"music":{"Order":"Skip"}}`. (Private messages, which use the same
/// way, are base64 and never start like that.)
#[derive(Serialize, Deserialize)]
struct Note {
    music: Said,
}

const START: &str = "{\"music\"";

pub fn is_note(data: &str) -> bool {
    data.starts_with(START)
}

pub fn read_state(data: &str) -> Option<State> {
    match serde_json::from_str::<Note>(data).ok()?.music {
        Said::State(mut s) => {
            s.queue.truncate(MAX_QUEUE);
            s.volume = s.volume.min(100);
            Some(s)
        }
        Said::Order(_) => None,
    }
}

fn write(said: Said) -> String {
    serde_json::to_string(&Note { music: said }).unwrap_or_default()
}

pub fn order(to: u32, o: Order) -> C2S {
    C2S::Relay { to, data: write(Said::Order(o)) }
}

// ---------------------------------------------------------------- the queue

/// A fetched song. The file goes when nobody needs it any more.
struct Song(PathBuf);

impl Drop for Song {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Item {
    track: Track,
    query: Query,
    file: Option<Arc<Song>>,
    failed: Option<String>,
}

#[derive(Default)]
struct Deck {
    now: Option<Item>,
    /// Pieces of 20 ms played of it.
    played: u64,
    queue: VecDeque<Item>,
    paused: bool,
    volume: u8,
    busy: String,
    error: Option<(String, Instant)>,
    next_id: u64,
    /// Something to tell people.
    news: bool,
    leave: bool,
}

impl Deck {
    fn fail(&mut self, text: String) {
        self.error = Some((text, Instant::now()));
        self.news = true;
    }

    fn state(&self) -> State {
        State {
            now: self.now.as_ref().map(|i| i.track.clone()),
            at: self.played as f64 * FRAME.as_secs_f64(),
            paused: self.paused,
            volume: self.volume,
            queue: self.queue.iter().map(|i| i.track.clone()).collect(),
            busy: self.busy.clone(),
            error: self.error.as_ref().map(|e| e.0.clone()).unwrap_or_default(),
        }
    }

    fn obey(&mut self, o: Order, by: &str) {
        match o {
            Order::Add { what } => {
                self.error = None;
                match Query::parse(&what) {
                    _ if self.queue.len() >= MAX_QUEUE => self.fail(format!("The queue is full ({MAX_QUEUE} songs).")),
                    Err(e) => self.fail(e),
                    Ok(query) => {
                        self.next_id += 1;
                        let track = Track { id: self.next_id, title: query.label(), by: by.to_string(), ..Default::default() };
                        self.queue.push_back(Item { track, query, file: None, failed: None });
                    }
                }
            }
            Order::Play { id } => {
                if let Some(i) = self.queue.iter().position(|i| i.track.id == id) {
                    let item = self.queue.remove(i).unwrap();
                    self.queue.push_front(item);
                    self.now = None;
                    self.paused = false;
                }
            }
            Order::Remove { id } => self.queue.retain(|i| i.track.id != id),
            Order::Skip => {
                // Before the first song is here, that's the one meant.
                if self.now.take().is_none() {
                    self.queue.pop_front();
                }
                self.paused = false;
            }
            Order::Pause { on } => self.paused = on,
            Order::Volume { percent } => self.volume = percent.min(100),
            Order::Leave => self.leave = true,
            Order::Come => {}
        }
        self.news = true;
    }

    /// Start the next song when none is playing and the next one is here.
    fn settle(&mut self) {
        if self.error.as_ref().is_some_and(|e| e.1.elapsed() > Duration::from_secs(20)) {
            self.error = None;
            self.news = true;
        }
        while self.now.is_none() {
            match self.queue.front() {
                Some(i) if i.failed.is_some() => {
                    let i = self.queue.pop_front().unwrap();
                    self.fail(format!("\"{}\": {}", i.track.title, i.failed.unwrap_or_default()));
                }
                Some(i) if i.file.is_some() => {
                    self.now = self.queue.pop_front();
                    self.played = 0;
                    self.news = true;
                }
                _ => break,
            }
        }
    }

    /// The next song to fetch: in the order they'll be played, and not too far ahead.
    fn to_fetch(&self) -> Option<(u64, Query)> {
        let have: u64 = self.queue.iter().filter_map(|i| i.file.as_ref()).filter_map(|f| f.0.metadata().ok()).map(|m| m.len()).sum();
        self.queue.iter().find(|i| i.file.is_none() && i.failed.is_none()).filter(|_| have < AHEAD).map(|i| (i.track.id, i.query.clone()))
    }

    fn item(&mut self, id: u64) -> Option<&mut Item> {
        self.queue.iter_mut().find(|i| i.track.id == id)
    }
}

// ---------------------------------------------------------------- the member

/// Where a player should go, and how it gets in.
pub struct Summon {
    pub addr: String,
    pub door: Option<crate::settings::Door>,
    pub password: String,
    pub channel: u32,
    pub volume: u8,
}

/// A summoned player. Dropping it sends it away.
pub struct Player {
    pub addr: String,
    stop: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    /// Set once it's gone: why ("" when it was sent away).
    pub gone: Arc<Mutex<Option<String>>>,
}

impl Player {
    pub fn start(s: Summon, wake: impl Fn() + Send + 'static) -> Self {
        let p = Player { addr: s.addr.clone(), stop: Arc::default(), socket: Arc::default(), gone: Arc::default() };
        let (stop, socket, gone) = (p.stop.clone(), p.socket.clone(), p.gone.clone());
        std::thread::spawn(move || {
            let r = run(&s, &stop, &socket);
            stop.store(true, Ordering::Relaxed);
            *gone.lock().unwrap() = Some(r.err().unwrap_or_default());
            wake();
        });
        p
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(s) = self.socket.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Who's on the server, as far as the player cares.
struct People {
    me: u32,
    channel: u32,
    members: HashMap<u32, Member>,
}

impl People {
    fn pretend(m: &Member) -> bool {
        m.device == DEVICE || m.device == "test person"
    }

    fn listeners(&self) -> impl Iterator<Item = &Member> {
        self.members.values().filter(|m| m.id != self.me && m.call == Some(self.channel) && !Self::pretend(m))
    }
}

/// A folder for this player's songs. What players that were cut off left behind goes now.
fn songs_folder() -> Result<PathBuf, String> {
    let all = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("hearth").join("music");
    for e in std::fs::read_dir(&all).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > Duration::from_secs(2 * 86400));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let name: String = random_bytes::<6>().iter().map(|b| format!("{b:02x}")).collect();
    let dir = all.join(name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
    Ok(dir)
}

fn run(s: &Summon, stop: &Arc<AtomicBool>, socket: &Arc<Mutex<Option<TcpStream>>>) -> Result<(), String> {
    let (r, w, sock) = crate::client::helper_lines(&s.addr, s.door.as_ref())?;
    *socket.lock().unwrap() = sock.try_clone().ok();
    if stop.load(Ordering::Relaxed) {
        let _ = sock.shutdown(std::net::Shutdown::Both);
        return Ok(());
    }
    let outbox = Arc::new(Outbox::default());
    let _closer = CloseOnDrop(outbox.clone());
    let ob = outbox.clone();
    std::thread::spawn(move || {
        ob.run_writer(w);
        let _ = sock.shutdown(std::net::Shutdown::Both);
    });
    outbox.send(&C2S::Hello {
        profile: Profile { name: NAME.into(), status: "Plays songs from YouTube".into(), color: Some([0xb0, 0x6a, 0xe0]), ..Default::default() },
        password: s.password.clone(),
        version: PROTOCOL_VERSION,
        account: String::new(),
        device: DEVICE.into(),
        contact: None,
        local_key: String::new(),
        helper: true,
    });
    let deck = Arc::new(Mutex::new(Deck { volume: s.volume.min(100), news: true, ..Default::default() }));
    let people = Arc::new(Mutex::new(People { me: 0, channel: s.channel, members: HashMap::new() }));
    let mut reader = BufReader::new(r);
    let mut dir = None;
    let mut workers = Vec::new();
    let result = loop {
        let Ok((kind, body)) = read_packet(&mut reader) else {
            let sent_away = stop.load(Ordering::Relaxed) || deck.lock().unwrap().leave;
            break if sent_away { Ok(()) } else { Err("The music player lost its connection to the server.".into()) };
        };
        let Some(msg) = (kind == KIND_JSON).then(|| serde_json::from_slice::<S2C>(&body).ok()).flatten() else { continue };
        match msg {
            S2C::Rejected { reason } => break Err(format!("The music player couldn't join: {reason}")),
            S2C::Waiting => break Err("The host hasn't let you in yet.".into()),
            S2C::Welcome { you, members, .. } if dir.is_none() => {
                {
                    let mut p = people.lock().unwrap();
                    p.me = you;
                    p.members = members.into_iter().map(|m| (m.id, m)).collect();
                }
                let d = match songs_folder() {
                    Ok(d) => dir.insert(d).clone(),
                    Err(e) => break Err(e),
                };
                // It doesn't listen, so nobody's voice needs to be sent to it.
                outbox.send(&C2S::VoiceState { muted: false, deafened: true });
                outbox.send(&C2S::JoinCall { channel: s.channel });
                let (dk, st) = (deck.clone(), stop.clone());
                workers.push(std::thread::spawn(move || fetch(&dk, &d, &st)));
                let (dk, pp, ob, st) = (deck.clone(), people.clone(), outbox.clone(), stop.clone());
                workers.push(std::thread::spawn(move || play(&dk, &pp, &ob, &st)));
            }
            S2C::MemberJoined { member } | S2C::MemberUpdated { member } => {
                let mut p = people.lock().unwrap();
                if member.id == p.me && member.call.is_none() && p.members.get(&member.id).is_some_and(|m| m.call.is_some()) {
                    break Err("The music player left: its call was removed.".into());
                }
                let came = member.call == Some(p.channel) && p.members.get(&member.id).is_none_or(|m| m.call != member.call);
                p.members.insert(member.id, member);
                drop(p);
                if came {
                    deck.lock().unwrap().news = true;
                }
            }
            S2C::MemberLeft { id } => {
                people.lock().unwrap().members.remove(&id);
            }
            S2C::Relay { from, data } if is_note(&data) => {
                let Ok(Note { music: Said::Order(o) }) = serde_json::from_str(&data) else { continue };
                let mut p = people.lock().unwrap();
                let Some((name, call)) = p.members.get(&from).map(|m| (m.name().to_string(), m.call)) else { continue };
                if let (Order::Come, Some(c)) = (&o, call) {
                    p.channel = c;
                    outbox.send(&C2S::JoinCall { channel: c });
                } else if call != Some(p.channel) {
                    // Only those who hear it decide.
                    continue;
                }
                drop(p);
                let mut d = deck.lock().unwrap();
                d.obey(o, &name);
            }
            _ => {}
        }
    };
    stop.store(true, Ordering::Relaxed);
    outbox.close();
    for w in workers {
        let _ = w.join();
    }
    // The songs first (each removes its own file), then the folder.
    deck.lock().unwrap().queue.clear();
    deck.lock().unwrap().now = None;
    if let Some(d) = dir {
        let _ = std::fs::remove_dir_all(d);
    }
    result
}

/// Fetch the queue's songs, one after another.
fn fetch(deck: &Mutex<Deck>, dir: &Path, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        let Some((id, query)) = deck.lock().unwrap().to_fetch() else { continue };
        let grab = Grab::song(&query, dir.join(format!("song-{id}")));
        let result = loop {
            if let Some(r) = grab.result.lock().unwrap().take() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(100));
            let mut d = deck.lock().unwrap();
            let status = grab.status.lock().unwrap().clone();
            if d.busy != status {
                d.busy = status;
                d.news = true;
            }
            let found = grab.found.lock().unwrap().take();
            match d.item(id) {
                Some(i) => {
                    if let Some((title, seconds)) = found {
                        name(&mut i.track, &title, seconds);
                    }
                }
                None => grab.cancel(),
            }
            if stop.load(Ordering::Relaxed) {
                grab.cancel();
            }
        };
        let result = result.map(|g| (Arc::new(Song(g.file)), g.title, g.seconds));
        let mut d = deck.lock().unwrap();
        d.busy.clear();
        d.news = true;
        let Some(i) = d.item(id) else { continue };
        match result {
            Ok((file, title, seconds)) => {
                name(&mut i.track, &title, seconds);
                i.track.ready = true;
                i.file = Some(file);
            }
            Err(e) if matches!(query, Query::Words(_)) && e.starts_with("That's a live stream") => i.failed = Some("nothing was found that can be played. Try other words, or paste a link.".into()),
            Err(e) => i.failed = Some(e),
        }
    }
}

fn name(t: &mut Track, title: &str, seconds: f64) {
    let clean: String = title.chars().filter(|c| !c.is_control()).take(200).collect();
    if !clean.trim().is_empty() {
        t.title = clean.trim().to_string();
    }
    t.seconds = seconds;
}

/// How loud a volume in percent is: like a volume knob, fine steps at the quiet end.
fn loudness(percent: u8) -> f32 {
    (percent.min(100) as f32 / 100.0).powi(2)
}

/// Play the queue, a piece of 20 ms at a time, and tell people what's happening.
fn play(deck: &Mutex<Deck>, people: &Mutex<People>, outbox: &Outbox, stop: &AtomicBool) {
    let mut encoder = opus::Encoder::music();
    let mut song: Option<(u64, SoundStream)> = None;
    let mut gain = 0f32;
    let mut bytes = vec![0u8; opus::FRAME_SAMPLES * 2];
    let mut due = Instant::now();
    let (mut told, mut pinged, mut company) = (Instant::now() - Duration::from_secs(9), Instant::now(), Instant::now());
    while !stop.load(Ordering::Relaxed) && !outbox.is_closed() {
        // What should be playing.
        let (want, file, paused, volume) = {
            let mut d = deck.lock().unwrap();
            d.settle();
            (d.now.as_ref().map(|i| i.track.id), d.now.as_ref().and_then(|i| i.file.clone()), d.paused, loudness(d.volume))
        };
        let right = song.as_ref().is_some_and(|s| Some(s.0) == want);
        let running = right && !paused;
        // Pausing and skipping: one last piece that fades out, so it doesn't click.
        if song.is_some() && (running || gain > 0.0) {
            let (_, stream) = song.as_mut().unwrap();
            if stream.read(&mut bytes) {
                let goal = if running { volume } else { 0.0 };
                let step = (goal - gain) / opus::FRAME_SAMPLES as f32;
                let mut pcm = Vec::with_capacity(opus::FRAME_SAMPLES);
                for b in bytes.chunks_exact(2) {
                    gain += step;
                    pcm.push((i16::from_le_bytes([b[0], b[1]]) as f32 * gain) as i16);
                }
                gain = goal;
                let packet = match encoder.as_mut().and_then(|e| e.encode(&pcm)) {
                    Some(data) => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_OPUS], &data]),
                    None => encode_packet(KIND_AUDIO, &[&[AUDIO_CODEC_PCM], &pcm.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>()]),
                };
                outbox.push(Lane::Control, packet);
                if running {
                    deck.lock().unwrap().played += 1;
                }
            } else {
                song = None;
                gain = 0.0;
                if right {
                    let mut d = deck.lock().unwrap();
                    if d.now.as_ref().map(|i| i.track.id) == want {
                        if d.played == 0 {
                            let title = d.now.as_ref().map(|i| i.track.title.clone()).unwrap_or_default();
                            d.fail(format!("\"{title}\" couldn't be played."));
                        }
                        d.now = None;
                        d.news = true;
                    }
                }
            }
            due += FRAME;
        } else {
            if !right {
                song = None;
                gain = 0.0;
                if let (Some(id), Some(f)) = (want, file) {
                    match SoundStream::open(&f.0) {
                        Ok(s) => song = Some((id, s)),
                        Err(e) => {
                            let mut d = deck.lock().unwrap();
                            d.fail(format!("The music can't be played: {e}"));
                            d.now = None;
                        }
                    }
                }
            }
            due = due.max(Instant::now());
            if song.is_none() || paused {
                due += FRAME;
            }
        }

        // Tell the others what changed, and every now and then how far the song is.
        let leave = {
            let mut d = deck.lock().unwrap();
            let after = if d.news { Duration::from_millis(120) } else { Duration::from_secs(3) };
            if told.elapsed() >= after {
                told = Instant::now();
                d.news = false;
                let data = write(Said::State(d.state()));
                let p = people.lock().unwrap();
                for m in p.listeners().filter(|m| !m.web) {
                    outbox.send(&C2S::Relay { to: m.id, data: data.clone() });
                }
            }
            d.leave
        };
        if people.lock().unwrap().listeners().next().is_some() {
            company = Instant::now();
        }
        if leave || company.elapsed() > ALONE {
            deck.lock().unwrap().leave = true;
            // Closing the way out hangs up, which ends the rest.
            outbox.close();
            break;
        }
        if pinged.elapsed() > Duration::from_secs(5) {
            pinged = Instant::now();
            outbox.send(&C2S::Ping { t: now_millis() });
        }

        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        } else if now - due > Duration::from_millis(200) {
            // Held up (the song was slow to open, or the computer slept): don't rush to catch up.
            due = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_youtube_videos_and_words() {
        let v = |s: &str| Query::parse(s);
        for ok in [
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            "youtube.com/watch?list=PL123&v=aqz-KE-bpKQ&t=9s",
            "https://youtu.be/aqz-KE-bpKQ?si=abc",
            "https://music.youtube.com/watch?v=aqz-KE-bpKQ&list=RD",
            "HTTPS://M.YouTube.com/shorts/aqz-KE-bpKQ",
            " https://www.youtube.com/live/aqz-KE-bpKQ ",
        ] {
            assert_eq!(v(ok), Ok(Query::Video("aqz-KE-bpKQ".into())), "{ok}");
        }
        for bad in [
            "", "a", "https://example.org/watch?v=aqz-KE-bpKQ", "http://192.168.0.1/", "file:///etc/passwd", "www.example.org", "https://youtube.com/@someone",
            "https://youtube.com.evil.example/watch?v=aqz-KE-bpKQ", "https://notyoutube.com/watch?v=aqz-KE-bpKQ", "https://youtu.be/short", "https://youtube.com/playlist?list=PL123",
        ] {
            assert!(v(bad).is_err(), "{bad}");
        }
        // Whatever is typed stays a search, never an option or an address.
        assert_eq!(v("--exec rm").unwrap().for_ytdlp(), "ytsearch1:--exec rm");
        assert_eq!(v("Ünïcode ♥ söng").unwrap().for_ytdlp(), "ytsearch1:Ünïcode ♥ söng");
        assert_eq!(v("never\ngonna").unwrap(), Query::Words("nevergonna".into()));
    }

    fn ready(d: &mut Deck, id: u64) {
        d.item(id).unwrap().file = Some(Arc::new(Song(PathBuf::from("/nonexistent/hearth-test"))));
    }

    fn ids(d: &Deck) -> (Option<u64>, Vec<u64>) {
        (d.now.as_ref().map(|i| i.track.id), d.queue.iter().map(|i| i.track.id).collect())
    }

    #[test]
    fn the_queue_does_what_people_say() {
        let mut d = Deck::default();
        for s in ["one song", "two song", "three song", "four song"] {
            d.obey(Order::Add { what: s.into() }, "Sam");
        }
        d.settle();
        assert_eq!(ids(&d), (None, vec![1, 2, 3, 4]));
        // Songs wait for their turn, even when a later one is here first.
        ready(&mut d, 2);
        d.settle();
        assert_eq!(ids(&d).0, None);
        assert_eq!(d.to_fetch().unwrap().0, 1);
        ready(&mut d, 1);
        d.settle();
        assert_eq!(ids(&d), (Some(1), vec![2, 3, 4]));
        d.obey(Order::Pause { on: true }, "Sam");
        d.obey(Order::Skip, "Sam");
        d.settle();
        assert_eq!((ids(&d), d.paused), ((Some(2), vec![3, 4]), false));
        // One that isn't here yet goes first, and the player waits for it.
        d.obey(Order::Play { id: 4 }, "Sam");
        d.settle();
        assert_eq!(ids(&d), (None, vec![4, 3]));
        // One that failed makes room for the next, and says why.
        d.item(4).unwrap().failed = Some("gone".into());
        ready(&mut d, 3);
        d.settle();
        assert_eq!(ids(&d), (Some(3), vec![]));
        assert!(d.state().error.contains("four song") && d.state().error.contains("gone"));
        d.obey(Order::Remove { id: 77 }, "Sam");
        d.obey(Order::Volume { percent: 200 }, "Sam");
        assert_eq!(d.volume, 100);
        d.obey(Order::Add { what: "http://10.0.0.1/x".into() }, "Sam");
        assert!(d.queue.is_empty() && d.state().error.contains("only takes YouTube"));
        for _ in 0..MAX_QUEUE + 5 {
            d.obey(Order::Add { what: "again".into() }, "Sam");
        }
        assert_eq!(d.queue.len(), MAX_QUEUE);
        assert!(d.state().error.contains("full"));
    }

    #[test]
    fn notes_travel_and_nothing_else_is_taken_for_one() {
        let s = State { now: Some(Track { id: 3, title: "A \"song\"".into(), seconds: 61.5, by: "Sam".into(), ready: true }), at: 2.5, volume: 40, ..Default::default() };
        let text = write(Said::State(s.clone()));
        assert!(is_note(&text));
        assert_eq!(read_state(&text), Some(s));
        let C2S::Relay { data, .. } = order(5, Order::Skip) else { unreachable!() };
        assert!(is_note(&data) && read_state(&data).is_none());
        // Private messages are base64.
        assert!(!is_note("eyJtdXNpYyI6"));
        assert!(read_state("{\"music\":{\"State\":{\"volume\":\"x\"}}}").is_none());
    }
}
