//! Your camera: finding it, putting its pictures through the effects (see `effects`), showing them
//! to you, and sending them to the people in your call.

use crate::effects::Effects;
use crate::media::{self, NalChunker, Quality};
use crate::proto::*;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const HEIGHTS: [u32; 4] = [360, 480, 720, 1080];
pub const KBPS: std::ops::RangeInclusive<u32> = 300..=12_000;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Background {
    #[default]
    Real,
    Blur,
    Color,
    Picture,
}

/// Where something sits on a face.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Spot {
    #[default]
    Eyes,
    Head,
    Nose,
    Mouth,
    Face,
}

/// Something worn on the face: an emoji, or a picture of yours.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Prop {
    /// The emoji, or `pic:` and a picture's id.
    pub what: String,
    pub spot: Spot,
    /// 1 fits an ordinary face.
    pub size: f32,
    /// Moved up (or down), in face heights.
    pub up: f32,
}

impl Default for Prop {
    fn default() -> Self {
        Prop { what: "🕶".into(), spot: Spot::Eyes, size: 1.0, up: 0.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CameraSettings {
    /// The camera's name (empty: the first one).
    pub device: String,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    /// You see yourself as in a mirror. Others never do.
    pub mirror: bool,
    pub background: Background,
    pub blur: f32,
    pub color: [u8; 3],
    pub picture: Option<String>,
    /// How softly you blend into another background.
    pub edge: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub color_strength: f32,
    pub warmth: f32,
    /// Fun: larger eyes, a rounder (or thinner) face, and big pixels over it.
    pub eyes: f32,
    pub round: f32,
    pub pixels: f32,
    pub props: Vec<Prop>,
    /// The window with all this was open once.
    pub seen: bool,
}

impl Default for CameraSettings {
    fn default() -> Self {
        CameraSettings {
            device: String::new(),
            height: 720,
            fps: 30,
            kbps: 2500,
            mirror: true,
            background: Background::Real,
            blur: 0.5,
            color: [0x2b, 0x5d, 0x8c],
            picture: None,
            edge: 0.35,
            brightness: 0.0,
            contrast: 0.0,
            color_strength: 0.0,
            warmth: 0.0,
            eyes: 0.0,
            round: 0.0,
            pixels: 0.0,
            props: Vec::new(),
            seen: false,
        }
    }
}

// ---------------------------------------------------------------- which cameras there are

#[derive(Clone, Debug, PartialEq)]
struct Mode {
    /// What GStreamer calls it, or "" for JPEG pictures.
    format: &'static str,
    width: u32,
    height: u32,
    /// Pictures per second, as a fraction.
    rate: (u32, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    path: String,
    modes: Vec<Mode>,
}

/// Every camera, asked directly (the Video4Linux interface every one has).
pub fn devices() -> Vec<Device> {
    if let Ok(t) = std::env::var("HEARTH_TEST_CAMERA") {
        // Test hook: a picture file, or a moving ball.
        let modes = vec![Mode { format: "", width: 1280, height: 720, rate: (30, 1) }];
        return vec![Device { name: "Test camera".into(), path: format!("test:{t}"), modes }];
    }
    let Ok(dir) = std::fs::read_dir("/sys/class/video4linux") else { return Vec::new() };
    let mut names: Vec<(u32, String)> = dir
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().into_string().ok()?;
            Some((n.strip_prefix("video")?.parse().ok()?, std::fs::read_to_string(e.path().join("name")).ok()?.trim().to_string()))
        })
        .collect();
    names.sort();
    let mut out: Vec<Device> = Vec::new();
    for (n, name) in names {
        let path = format!("/dev/video{n}");
        let modes = modes(&path).unwrap_or_default();
        if modes.is_empty() {
            continue;
        }
        // Two of the same: tell them apart.
        let same = out.iter().filter(|d| d.name == name || d.name.starts_with(&format!("{name} ("))).count();
        out.push(Device { name: if same > 0 { format!("{name} ({})", same + 1) } else { name }, path, modes });
    }
    out
}

fn modes(path: &str) -> Option<Vec<Mode>> {
    let f = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path).ok()?;
    // The structures from linux/videodev2.h as plain bytes; only a few numbers matter.
    let ask = |code: u64, b: &mut [u8]| unsafe { libc::ioctl(f.as_raw_fd(), code as _, b.as_mut_ptr()) } == 0;
    let get = |b: &[u8], at: usize| u32::from_ne_bytes(b[at..at + 4].try_into().unwrap());
    let put = |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    let mut cap = [0u8; 104];
    if !ask(0x8068_5600, &mut cap) {
        return None;
    }
    let all = get(&cap, 84);
    let this = if all & 0x8000_0000 != 0 { get(&cap, 88) } else { all };
    if this & 1 == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..32 {
        let mut fmt = [0u8; 64];
        put(&mut fmt, 0, i);
        put(&mut fmt, 4, 1);
        if !ask(0xc040_5602, &mut fmt) {
            break;
        }
        let code = get(&fmt, 44);
        let format = match &code.to_le_bytes() {
            b"MJPG" | b"JPEG" => "",
            b"YUYV" => "YUY2",
            b"UYVY" => "UYVY",
            b"NV12" => "NV12",
            b"YU12" => "I420",
            b"RGB3" => "RGB",
            b"BGR3" => "BGR",
            _ => continue,
        };
        for j in 0..64 {
            let mut size = [0u8; 44];
            put(&mut size, 0, j);
            put(&mut size, 4, code);
            if !ask(0xc02c_564a, &mut size) {
                break;
            }
            let kind = get(&size, 8);
            let sizes: Vec<(u32, u32)> = if kind == 1 {
                vec![(get(&size, 12), get(&size, 16))]
            } else {
                // Any size between two.
                let within = |w: u32, h: u32| (get(&size, 12)..=get(&size, 16)).contains(&w) && (get(&size, 24)..=get(&size, 28)).contains(&h);
                [(640, 360), (640, 480), (1280, 720), (1920, 1080)].into_iter().filter(|(w, h)| within(*w, *h)).collect()
            };
            for (width, height) in sizes {
                let mut rates = Vec::new();
                for k in 0..32 {
                    let mut iv = [0u8; 52];
                    put(&mut iv, 0, k);
                    put(&mut iv, 4, code);
                    put(&mut iv, 8, width);
                    put(&mut iv, 12, height);
                    if !ask(0xc034_564b, &mut iv) {
                        break;
                    }
                    // The time between pictures; a range starts with the shortest.
                    rates.push((get(&iv, 24), get(&iv, 20)));
                    if get(&iv, 16) != 1 {
                        break;
                    }
                }
                if rates.is_empty() {
                    rates.push((30, 1));
                }
                out.extend(rates.into_iter().filter(|r| r.0 > 0 && r.1 > 0).map(|rate| Mode { format, width, height, rate }));
            }
            if kind != 1 {
                break;
            }
        }
    }
    Some(out)
}

/// What to ask the camera for: large enough, fast enough, and no more than needed.
fn best_mode(modes: &[Mode], height: u32, fps: u32) -> Option<&Mode> {
    modes.iter().min_by_key(|m| {
        let rate = (m.rate.0 / m.rate.1.max(1)) as i64;
        let (h, want) = (m.height as i64, height as i64);
        let size = if h < want { (want - h) * 4 } else { h - want };
        let slow = (fps as i64 - rate).max(0) * 25;
        let extra = (rate - fps as i64).max(0);
        // Most calls show wide pictures; and JPEG takes a little more work.
        let square = if m.width * 10 < m.height * 15 { 60 } else { 0 };
        size + slow + extra + square + m.format.is_empty() as i64
    })
}

impl Device {
    /// How the pictures go out at a height of at most `height`: never larger than the camera's.
    fn size(m: &Mode, height: u32) -> (u32, u32) {
        let h = m.height.min(height) & !1;
        // (Rows of pixels must be a whole number of 4 bytes.)
        let w = (m.width as f32 * h as f32 / m.height as f32 / 8.0).round() as u32 * 8;
        (w, h)
    }

    fn source(&self, m: &Mode) -> String {
        if let Some(t) = self.path.strip_prefix("test:") {
            return if std::path::Path::new(t).is_file() {
                format!("filesrc location={t} ! decodebin ! videoconvert ! imagefreeze is-live=true ! video/x-raw,framerate=30/1")
            } else {
                "videotestsrc is-live=true pattern=ball ! video/x-raw,width=1280,height=720,framerate=30/1".into()
            };
        }
        let caps = format!("width={},height={},framerate={}/{}", m.width, m.height, m.rate.0, m.rate.1);
        match m.format {
            "" => format!("v4l2src device={} ! image/jpeg,{caps} ! jpegdec", self.path),
            f => format!("v4l2src device={} ! video/x-raw,format={f},{caps}", self.path),
        }
    }
}

// ---------------------------------------------------------------- running

/// The latest picture as it goes out.
#[derive(Default)]
pub struct View {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub fps: f32,
    /// How long the effects take per picture, in milliseconds.
    pub work: f32,
    /// A face was found (when something needs one).
    pub face: Option<bool>,
}

struct Shared {
    settings: Mutex<CameraSettings>,
    /// Where to send it (None: only you see it).
    live: Mutex<Option<Arc<Outbox>>>,
    view: Mutex<View>,
    error: Mutex<Option<String>>,
    stop: AtomicBool,
}

/// The camera while it's on. Dropping it turns it off.
pub struct Camera {
    shared: Arc<Shared>,
}

impl Camera {
    pub fn start(settings: CameraSettings, ctx: egui::Context) -> Self {
        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            live: Mutex::new(None),
            view: Mutex::default(),
            error: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            if let Err(e) = run(&s, &ctx) {
                crate::settings::log_line(&format!("camera: {e}"));
                *s.error.lock().unwrap() = Some(e);
            }
            ctx.request_repaint();
        });
        Camera { shared }
    }

    pub fn set(&self, s: &CameraSettings) {
        let mut now = self.shared.settings.lock().unwrap();
        if *now != *s {
            *now = s.clone();
        }
    }

    pub fn show_to(&self, outbox: Option<Arc<Outbox>>) {
        *self.shared.live.lock().unwrap() = outbox;
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    pub fn view(&self) -> std::sync::MutexGuard<'_, View> {
        self.shared.view.lock().unwrap()
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

/// A program that's stopped when it's no longer needed.
struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The newest picture from the camera; older ones that nobody took are gone.
#[derive(Default)]
struct Newest {
    picture: Mutex<(Option<Vec<u8>>, bool)>,
    came: Condvar,
}

struct Capture {
    _child: Helper,
    newest: Arc<Newest>,
    size: (u32, u32),
    since: Instant,
}

fn log_path() -> std::path::PathBuf {
    crate::settings::config_dir().join("camera.log")
}

impl Capture {
    fn start(s: &CameraSettings) -> Result<Self, String> {
        let all = devices();
        let d = all.iter().find(|d| d.name == s.device).or(all.first()).ok_or("No camera was found. Is it plugged in?")?;
        let mode = best_mode(&d.modes, s.height, s.fps).ok_or("This camera has no pictures Hearth can use.")?;
        let size = Device::size(mode, s.height);
        crate::settings::log_line(&format!("camera: {} {mode:?} shown as {size:?}", d.name));
        let mut child = media::spawn_camera(&d.source(mode), s.fps.max(1), size, &log_path()).map_err(|e| format!("The camera couldn't start: {e}"))?;
        let mut out = child.stdout.take().unwrap();
        unsafe {
            libc::fcntl(out.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024);
        }
        let newest = Arc::new(Newest::default());
        let n = newest.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; (size.0 * size.1 * 3) as usize];
            while out.read_exact(&mut buf).is_ok() {
                let mut p = n.picture.lock().unwrap();
                let old = p.0.replace(std::mem::take(&mut buf));
                n.came.notify_one();
                drop(p);
                buf = old.unwrap_or_else(|| vec![0u8; (size.0 * size.1 * 3) as usize]);
            }
            n.picture.lock().unwrap().1 = true;
            n.came.notify_one();
        });
        Ok(Capture { _child: Helper(child), newest, size, since: Instant::now() })
    }

    /// The next picture, or none after a short while.
    fn next(&self) -> Result<Option<Vec<u8>>, String> {
        let p = self.newest.picture.lock().unwrap();
        let (mut p, _) = self.newest.came.wait_timeout_while(p, Duration::from_millis(100), |p| p.0.is_none() && !p.1).unwrap();
        match (p.0.take(), p.1) {
            (Some(v), _) => Ok(Some(v)),
            (None, false) => Ok(None),
            (None, true) => {
                // Its last words arrive a moment later.
                std::thread::sleep(Duration::from_millis(50));
                Err(why(&media::last_log_line(&log_path()).unwrap_or_default()))
            }
        }
    }
}

/// What went wrong with a camera, in plain words.
fn why(said: &str) -> String {
    let low = said.to_lowercase();
    if low.contains("busy") {
        "Another program is using the camera. Close it there and try again.".into()
    } else if low.contains("permission") {
        "This computer doesn't let Hearth use the camera.".into()
    } else if low.contains("no such") || low.contains("cannot identify") || low.contains("disconnected") {
        "The camera was unplugged.".into()
    } else if said.is_empty() {
        "The camera stopped.".into()
    } else {
        format!("The camera stopped: {said}")
    }
}

/// The encoder while others see the camera.
struct Sending {
    child: Helper,
    input: std::process::ChildStdin,
    outbox: Arc<Outbox>,
    size: (u32, u32),
    quality: (u32, u32),
    /// It gave at least one picture.
    works: Arc<AtomicBool>,
}

impl Sending {
    fn start(outbox: Arc<Outbox>, size: (u32, u32), (fps, kbps): (u32, u32), attempt: usize) -> Result<Self, String> {
        let caps = media::capabilities().ok_or("Still checking this computer's video hardware. Try again in a moment.")?;
        let q = Quality { height: size.1, fps, kbps, encoder: "auto".into() };
        let mut child = media::spawn_camera_encoder(&caps, &q, size, attempt).ok_or("No video encoder on this computer works with the camera.")?.map_err(|e| e.to_string())?;
        let (input, mut out) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        unsafe {
            libc::fcntl(input.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024);
        }
        outbox.send(&C2S::StartCamera { info: StreamInfo { width: size.0, height: size.1, fps, kbps, encoder: "camera".into(), audio: false } });
        let works = Arc::new(AtomicBool::new(false));
        let (ob, w) = (outbox.clone(), works.clone());
        std::thread::spawn(move || {
            let (mut chunker, mut buf, mut wait) = (NalChunker::default(), vec![0u8; 128 * 1024], false);
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                chunker.feed(&buf[..n], &mut |key, data| {
                    w.store(true, Ordering::Relaxed);
                    // A slow connection: leave out pictures until one that stands by itself.
                    wait = !key && (wait || ob.queued(Lane::Video) > media::send_backlog_limit(kbps));
                    if !wait {
                        ob.push(Lane::Video, encode_packet(KIND_CAMERA, &[&[if key { VIDEO_FLAG_KEY } else { 0 }], &data]));
                    }
                });
            }
        });
        Ok(Sending { child: Helper(child), input, outbox, size, quality: (fps, kbps), works })
    }
}

fn run(sh: &Shared, ctx: &egui::Context) -> Result<(), String> {
    let mut effects = Effects::default();
    let mut capture: Option<(Capture, (String, u32, u32))> = None;
    let mut sending: Option<Sending> = None;
    let mut attempt = 0;
    let mut times = std::collections::VecDeque::new();
    let end = |s: Option<Sending>| {
        if let Some(s) = s {
            drop(s.child);
            s.outbox.send(&C2S::StopCamera);
        }
    };
    let result = loop {
        if sh.stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let s = sh.settings.lock().unwrap().clone();
        let want = (s.device.clone(), s.height, s.fps);
        if capture.as_ref().is_none_or(|(_, c)| *c != want) {
            // (The old one has to let go of the camera first.)
            drop(capture.take());
            match Capture::start(&s) {
                Ok(c) => capture = Some((c, want)),
                Err(e) => break Err(e),
            }
        }
        let cam = &capture.as_ref().unwrap().0;
        let live = sh.live.lock().unwrap().clone();
        if live.is_none() && sending.is_some() {
            end(sending.take());
        }
        let mut rgb = match cam.next() {
            Ok(Some(p)) => p,
            Ok(None) if cam.since.elapsed() > Duration::from_secs(10) && times.back().is_none_or(|t: &Instant| t.elapsed() > Duration::from_secs(10)) => {
                break Err("The camera gives no pictures. Unplug it and plug it back in, or choose another one.".into());
            }
            Ok(None) => continue,
            Err(e) => break Err(e),
        };
        let t = Instant::now();
        let face = effects.apply(&mut rgb, cam.size.0 as usize, cam.size.1 as usize, &s);
        let work = t.elapsed().as_secs_f32() * 1000.0;
        times.push_back(t);
        while times.front().is_some_and(|f| t - *f > Duration::from_secs(1)) {
            times.pop_front();
        }
        // (Right after Hearth starts it's still finding out which encoders work.)
        if let Some(outbox) = live.filter(|_| media::capabilities().is_some()) {
            let q = (s.fps, s.kbps);
            if sending.as_ref().is_none_or(|x| x.size != cam.size || x.quality != q || !Arc::ptr_eq(&x.outbox, &outbox)) {
                // Another call than before: it's over there.
                if let Some(x) = sending.take_if(|x| !Arc::ptr_eq(&x.outbox, &outbox)) {
                    end(Some(x));
                }
                sending = None;
                match Sending::start(outbox, cam.size, q, attempt) {
                    Ok(x) => sending = Some(x),
                    Err(e) => break Err(e),
                }
            }
            let x = sending.as_mut().unwrap();
            if x.input.write_all(&rgb).is_err() {
                if !x.works.load(Ordering::Relaxed) {
                    attempt += 1;
                }
                sending = None;
            }
        }
        let mut v = sh.view.lock().unwrap();
        v.rgb = rgb;
        (v.width, v.height) = cam.size;
        v.seq += 1;
        v.fps = times.len() as f32;
        v.work += (work - v.work) * if v.seq == 1 { 1.0 } else { 0.1 };
        v.face = face;
        drop(v);
        ctx.request_repaint();
    };
    end(sending);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_mode_is_picked() {
        let m = |format, width, height, fps| Mode { format, width, height, rate: (fps, 1) };
        let modes = [m("YUY2", 640, 480, 30), m("YUY2", 1280, 720, 10), m("", 1280, 720, 30), m("", 1920, 1080, 30), m("", 640, 360, 30), m("YUY2", 640, 360, 30)];
        let best = |h, fps| best_mode(&modes, h, fps).unwrap().clone();
        assert_eq!(best(720, 30), m("", 1280, 720, 30));
        assert_eq!(best(1080, 30), m("", 1920, 1080, 30));
        assert_eq!(best(360, 30), m("YUY2", 640, 360, 30));
        assert_eq!(best(720, 10), m("YUY2", 1280, 720, 10));
        assert_eq!(Device::size(&best(1080, 30), 480), (856, 480));
        assert_eq!(Device::size(&m("YUY2", 640, 480, 30), 720), (640, 480));
        assert_eq!(best_mode(&[], 720, 30), None);
    }
}
