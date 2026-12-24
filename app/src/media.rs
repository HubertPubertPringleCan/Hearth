//! Screen sharing: picking a screen through the desktop's screen-cast portal, encoding it to
//! H.264 with the lightest encoder this computer has (graphics card first), and decoding the
//! streams other people share. Media work runs in small GStreamer helper processes so the
//! app itself stays responsive and a crash in a driver never takes the window down.

use crate::proto::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- quality settings

/// Seconds between key frames (a viewer can always start within this time).
pub const KEYFRAME_SECONDS: u32 = 2;
/// Minimum picture refresh on a still screen, in milliseconds.
pub const STILL_REFRESH_MS: u32 = 250;
/// A sender whose own upload backlog passes this skips to the next key frame (at least; high
/// bitrates get about one second's worth, see `send_backlog_limit`).
const SEND_BACKLOG_LIMIT: usize = 4 * 1024 * 1024;
/// Still pictures per second for web viewers.
pub const JPEG_FPS: u32 = 12;
/// JPEG quality for web viewers (0-100).
pub const JPEG_QUALITY: u32 = 70;
/// A pipeline that quits sooner than this after starting counts as failing to start.
const EARLY_EXIT: Duration = Duration::from_secs(3);
/// How long the desktop's screen picker may stay open.
const PICKER_TIMEOUT: Duration = Duration::from_secs(180);
/// How long the desktop may take to start on a share, before it shows its picker.
const DESKTOP_TIMEOUT: Duration = Duration::from_secs(15);
/// A remembered screen comes back without any window, in well under a second. If the desktop
/// hasn't answered by then the token is stale (they only work once), so show the picker.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(6);

pub const RESOLUTIONS: [(u32, &str); 6] =
    [(480, "480p"), (720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "2160p (4K)"), (0, "Source (full)")];
/// Picture rates to choose from. A screen can't give more pictures than its refresh rate.
pub const FRAME_RATES: [u32; 6] = [15, 30, 60, 120, 144, 240];
pub const BITRATE_MIN: u32 = 1000;
/// Small camera pictures need less than any screen.
const ENCODER_MIN: u32 = 300;
pub const BITRATE_MAX: u32 = 100000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Quality {
    /// Output height in pixels; 0 keeps the screen's own size.
    pub height: u32,
    pub fps: u32,
    /// Video bitrate in kilobits per second.
    pub kbps: u32,
    /// "auto", "nvenc", "vaapi" or "x264".
    pub encoder: String,
}

impl Default for Quality {
    fn default() -> Self {
        PRESETS[2].1.clone_quality()
    }
}

pub struct Preset {
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
}

impl Preset {
    pub fn clone_quality(&self) -> Quality {
        Quality { height: self.height, fps: self.fps, kbps: self.kbps, encoder: "auto".into() }
    }
}

pub const PRESETS: [(&str, Preset); 7] = [
    ("Light", Preset { height: 720, fps: 30, kbps: 2500 }),
    ("Smooth", Preset { height: 720, fps: 60, kbps: 4500 }),
    ("Balanced", Preset { height: 1080, fps: 60, kbps: 8000 }),
    ("Crisp", Preset { height: 1440, fps: 60, kbps: 14000 }),
    ("Source", Preset { height: 0, fps: 60, kbps: 20000 }),
    // High refresh: needs a 240 Hz monitor (a screen gives at most one picture per refresh).
    ("Esports", Preset { height: 1080, fps: 240, kbps: 35000 }),
    ("4K", Preset { height: 2160, fps: 60, kbps: 45000 }),
];

/// Upload backlog a sender tolerates before skipping to the next key frame: about one second
/// of video, and never less than 4 MB.
pub fn send_backlog_limit(kbps: u32) -> usize {
    SEND_BACKLOG_LIMIT.max(kbps as usize * 125)
}

/// Size of the shared picture for a screen of `src` pixels at the chosen height.
/// Never scales up; keeps the screen's shape; sizes are even (the encoders need that).
pub fn output_size(src: (u32, u32), target_height: u32) -> (u32, u32) {
    let (sw, sh) = (src.0.max(2), src.1.max(2));
    let (w, h) = if target_height == 0 || sh <= target_height {
        (sw, sh)
    } else {
        let h = target_height;
        let w = ((sw as u64 * h as u64 + sh as u64 / 2) / sh as u64) as u32;
        (w, h)
    };
    (w & !1, h & !1)
}

// ---------------------------------------------------------------- GStreamer helpers

fn host_gst_works() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        Command::new("flatpak-spawn")
            .args(["--host", "gst-launch-1.0", "--version"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// True when sound must be played and recorded through the host system: some sandboxes
/// (like the one Craft Anything runs apps in) have no connection to the sound server.
pub fn sound_needs_host() -> bool {
    static NEED: OnceLock<bool> = OnceLock::new();
    *NEED.get_or_init(|| {
        if !std::path::Path::new("/.flatpak-info").exists() || std::env::var_os("PULSE_SERVER").is_some() {
            return false;
        }
        let run = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
        let local = std::path::Path::new(&run).join("pulse/native").exists();
        !local && host_gst_works()
    })
}

/// Screen capture switches to the host system if it fails inside the sandbox.
static CAPTURE_ON_HOST: AtomicBool = AtomicBool::new(false);

/// How to start GStreamer: directly, or through the host system from inside a sandbox.
fn gst_tool(tool: &str, forward_fd3: bool, on_host: bool) -> Option<Vec<String>> {
    static FOUND: OnceLock<Option<bool>> = OnceLock::new();
    let direct = *FOUND.get_or_init(|| {
        if Command::new("gst-launch-1.0").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
            Some(true)
        } else if host_gst_works() {
            Some(false)
        } else {
            None
        }
    });
    if direct? && !on_host {
        return Some(vec![tool.to_string()]);
    }
    if !host_gst_works() {
        return None;
    }
    let mut v = vec!["flatpak-spawn".to_string(), "--host".into()];
    if forward_fd3 {
        v.push("--forward-fd=3".into());
    }
    v.push(tool.into());
    Some(v)
}

pub fn gstreamer_available() -> bool {
    gst_tool("gst-launch-1.0", false, false).is_some()
}

/// Start `gst-launch-1.0 -q <pipeline>`, optionally handing it a file descriptor as fd 3.
fn spawn_pipeline(pipeline: &str, fd3: Option<&OwnedFd>, stdin: bool, stdout: bool) -> std::io::Result<Child> {
    spawn_pipeline_ex(pipeline, fd3, stdin, stdout, None, false)
}

fn spawn_pipeline_logged(
    pipeline: &str,
    fd3: Option<&OwnedFd>,
    stdin: bool,
    stdout: bool,
    log: Option<&std::path::Path>,
) -> std::io::Result<Child> {
    spawn_pipeline_ex(pipeline, fd3, stdin, stdout, log, fd3.is_some() && CAPTURE_ON_HOST.load(Ordering::Relaxed))
}

/// Sound pipelines go through the host system when the sandbox has no sound.
fn spawn_sound(pipeline: &str, stdin: bool, stdout: bool, name: &str) -> std::io::Result<Child> {
    let dir = crate::settings::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log = dir.join(format!("sound-{name}.log"));
    spawn_pipeline_ex(pipeline, None, stdin, stdout, Some(&log), sound_needs_host())
}

/// Why a sound helper stopped (the last error it printed), if anything.
pub fn sound_error(name: &str) -> Option<String> {
    last_log_line(&crate::settings::config_dir().join(format!("sound-{name}.log")))
}

fn spawn_pipeline_ex(
    pipeline: &str,
    fd3: Option<&OwnedFd>,
    stdin: bool,
    stdout: bool,
    log: Option<&std::path::Path>,
    on_host: bool,
) -> std::io::Result<Child> {
    let mut argv = gst_tool("gst-launch-1.0", fd3.is_some(), on_host)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "GStreamer is not installed"))?;
    // Pipelines with OpenGL steps run on whichever GL platform gives real pictures here.
    let mut env: Vec<(String, String)> = if pipeline.contains("glupload") { gl_env_for_pipelines() } else { Vec::new() };
    // The gameplay clip (the only VP9 here): graphics chips built into processors were picked to
    // decode it and barely reach 60 pictures a second in 4K (63 measured, against 230 for this
    // one), which made the test stream uneven.
    if pipeline.contains("decodebin") {
        env.push(("GST_PLUGIN_FEATURE_RANK".into(), "vp9dec:MAX".into()));
    }
    if argv[0] == "flatpak-spawn" {
        for (k, v) in &env {
            argv.insert(1, format!("--env={k}={v}"));
        }
    }
    let mut cmd = Command::new(argv.remove(0));
    if !cmd.get_program().to_string_lossy().contains("flatpak-spawn") {
        cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    cmd.args(argv).arg("-q").args(pipeline.split_whitespace());
    cmd.stdin(if stdin { Stdio::piped() } else { Stdio::null() });
    cmd.stdout(if stdout { Stdio::piped() } else { Stdio::null() });
    match log.and_then(|p| std::fs::File::create(p).ok()) {
        Some(f) => cmd.stderr(f),
        None => cmd.stderr(Stdio::null()),
    };
    if let Some(fd) = fd3 {
        let raw = fd.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if raw == 3 {
                    // Already in place: just make sure it survives the exec.
                    let flags = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                } else if libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd.spawn()
}

pub fn last_log_line(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .rev()
        // (The line after the real reason, which says nothing by itself.)
        .filter(|l| !l.contains("doesn't want to preroll"))
        .find(|l| l.contains("ERROR") || l.contains("error") || l.contains("WARNING"))
        .or_else(|| text.lines().rev().find(|l| !l.trim().is_empty()))
        .map(|l| l.trim().chars().take(240).collect())
}

fn element_works(test_pipeline: &str) -> bool {
    match spawn_pipeline(test_pipeline, None, false, false) {
        Ok(mut child) => {
            let start = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(st)) => return st.success(),
                    Ok(None) if start.elapsed() < Duration::from_secs(8) => std::thread::sleep(Duration::from_millis(30)),
                    _ => {
                        let _ = child.kill();
                        return false;
                    }
                }
            }
        }
        Err(_) => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum EncoderKind {
    /// NVIDIA encoder fed straight from the screen picture: copied once to the card, colours
    /// converted by the encoder itself. Cheapest, but can't shrink the picture.
    NvencCuda,
    /// NVIDIA encoder, with shrinking and colour work done on the graphics card (OpenGL).
    NvencGl,
    Nvenc,
    Vaapi,
    X264,
}

impl EncoderKind {
    /// Can make a smaller picture than the screen's.
    pub fn can_shrink(&self) -> bool {
        !matches!(self, EncoderKind::NvencCuda)
    }

    pub fn id(&self) -> &'static str {
        match self {
            EncoderKind::NvencCuda => "nvenc-cuda",
            EncoderKind::NvencGl => "nvenc-gl",
            EncoderKind::Nvenc => "nvenc",
            EncoderKind::Vaapi => "vaapi",
            EncoderKind::X264 => "x264",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            EncoderKind::NvencCuda => "NVIDIA graphics card, straight to the card (full size only, lightest)",
            EncoderKind::NvencGl => "NVIDIA graphics card, shrinking on the card (fast, light)",
            EncoderKind::Nvenc => "NVIDIA graphics card, shrinking on the processor",
            EncoderKind::Vaapi => "Built-in AMD/Intel graphics (lightest on the processor)",
            EncoderKind::X264 => "Processor only (works everywhere, heavier)",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "nvenc-cuda" => Some(EncoderKind::NvencCuda),
            "nvenc-gl" => Some(EncoderKind::NvencGl),
            "nvenc" => Some(EncoderKind::Nvenc),
            "vaapi" => Some(EncoderKind::Vaapi),
            "x264" => Some(EncoderKind::X264),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub gstreamer: bool,
    pub portal_capture: bool,
    pub encoders: Vec<EncoderKind>,
    pub decoders: Vec<&'static str>,
}

/// Finds (once, in the background) which encoders and decoders really work here.
pub fn capabilities() -> Option<Capabilities> {
    static CAPS: OnceLock<Mutex<Option<Capabilities>>> = OnceLock::new();
    let cell = CAPS.get_or_init(|| {
        std::thread::spawn(|| {
            let caps = probe_capabilities();
            *CAPS.get().unwrap().lock().unwrap() = Some(caps);
        });
        Mutex::new(None)
    });
    cell.lock().unwrap().clone()
}

/// Average brightness (0-255) of the last picture a test pipeline produced, after encoding it
/// with `enc` and decoding it again. A working encoder fed SMPTE colour bars gives about 120; a
/// broken one gives a black picture (16 or less). None if the pipeline failed.
fn encoded_picture_brightness(src: &str, enc: &str, env: &[(String, String)]) -> Option<u32> {
    const W: usize = 64;
    const H: usize = 36;
    let pipe = format!(
        "{src} ! {enc} ! h264parse ! avdec_h264 ! videoconvert ! videoscale \
         ! video/x-raw,format=GRAY8,width={W},height={H} ! fdsink fd=1 sync=false"
    );
    let mut argv = gst_tool("gst-launch-1.0", false, false)?;
    let mut cmd = Command::new(argv.remove(0));
    cmd.args(argv).arg("-q").args(pipe.split_whitespace()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = out.read_to_end(&mut all);
        all
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let all = reader.join().ok()?;
    let frame = all.len() / (W * H);
    if frame == 0 {
        return None;
    }
    let last = &all[(frame - 1) * W * H..frame * W * H];
    Some((last.iter().map(|&b| b as u32).sum::<u32>() / (W * H) as u32) as u32)
}

/// Environment for pipelines with OpenGL steps: none when GStreamer's default GL works, the GLX
/// platform when only that works (NVIDIA's EGL gives black pictures with driver 620), or None
/// when no GL setup gives real pictures.
static GL_ENV: OnceLock<Option<Vec<(String, String)>>> = OnceLock::new();

fn gl_env_for_pipelines() -> Vec<(String, String)> {
    GL_ENV.get().cloned().flatten().unwrap_or_default()
}

fn find_gl_env() -> Option<Vec<(String, String)>> {
    let src = "videotestsrc num-buffers=12 pattern=smpte ! video/x-raw,width=320,height=240,framerate=30/1";
    let enc = encoder_part(&EncoderKind::NvencGl, 160, 120, &Quality::default());
    let mut candidates: Vec<Vec<(String, String)>> = vec![Vec::new()];
    if std::env::var_os("DISPLAY").is_some() {
        candidates.push(vec![("GST_GL_PLATFORM".into(), "glx".into()), ("GST_GL_WINDOW".into(), "x11".into())]);
    }
    for env in candidates {
        match encoded_picture_brightness(src, &enc, &env) {
            Some(b) if b > 40 => return Some(env),
            Some(b) => crate::settings::log_line(&format!("OpenGL with {env:?} gives black pictures (brightness {b}); trying another way")),
            None => {}
        }
    }
    None
}

fn probe_capabilities() -> Capabilities {
    let mut caps = Capabilities { gstreamer: gstreamer_available(), ..Default::default() };
    if !caps.gstreamer {
        return caps;
    }
    // Every check runs at the same time so the answer is ready in about a second.
    let src = "videotestsrc num-buffers=3 ! video/x-raw,width=320,height=240,framerate=30/1";
    // The OpenGL path must give a real picture, not just run (on some drivers it runs and
    // gives black).
    let gl_check = std::thread::spawn(|| {
        let env = find_gl_env();
        let _ = GL_ENV.set(env.clone());
        env.is_some()
    });
    let enc_tests = [
        (
            EncoderKind::NvencCuda,
            format!("{src},format=BGRx ! {} ! video/x-h264,profile=high ! fakesink", encoder_part(&EncoderKind::NvencCuda, 320, 240, &Quality::default())),
        ),
        (
            EncoderKind::NvencGl,
            format!("{src} ! {} ! video/x-h264,profile=high ! fakesink", encoder_part(&EncoderKind::NvencGl, 160, 120, &Quality::default())),
        ),
        (EncoderKind::Nvenc, format!("{src} ! {} ! video/x-h264,profile=high ! fakesink", encoder_part(&EncoderKind::Nvenc, 160, 120, &Quality::default()))),
        (
            EncoderKind::Vaapi,
            format!("{src} ! videoconvert ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! vah264enc ! video/x-h264,profile=high ! fakesink"),
        ),
        (EncoderKind::X264, format!("{src} ! videoconvert ! video/x-raw,format=NV12 ! x264enc ! video/x-h264,profile=high ! fakesink")),
    ];
    // Decoders are checked against a stream made by any working encoder.
    let sources = [
        "videoconvert ! video/x-raw,format=NV12 ! x264enc",
        "videoconvert ! video/x-raw,format=BGRx ! nvh264enc",
        "videoconvert ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! vah264enc",
    ];
    let enc_handles: Vec<_> = enc_tests
        .into_iter()
        .filter(|(kind, _)| *kind != EncoderKind::NvencGl)
        .map(|(kind, pipe)| std::thread::spawn(move || (kind, element_works(&pipe))))
        .collect();
    let dec_handles: Vec<_> = ["nvh264dec", "vah264dec", "avdec_h264"]
        .into_iter()
        .map(|dec| {
            std::thread::spawn(move || {
                let ok = sources.iter().any(|enc| {
                    element_works(&format!(
                        "videotestsrc num-buffers=3 ! video/x-raw,width=320,height=240 ! {enc} ! video/x-h264,profile=high ! h264parse ! {dec} ! videoconvert ! video/x-raw,format=RGBA ! fakesink"
                    ))
                });
                (dec, ok)
            })
        })
        .collect();
    let gl_ok = gl_check.join().unwrap_or(false);
    for h in enc_handles {
        if let Ok((kind, true)) = h.join() {
            caps.encoders.push(kind);
        }
    }
    if gl_ok {
        let at = caps.encoders.iter().position(|k| *k == EncoderKind::NvencCuda).map_or(0, |i| i + 1);
        caps.encoders.insert(at, EncoderKind::NvencGl);
    }
    for h in dec_handles {
        if let Ok((dec, true)) = h.join() {
            caps.decoders.push(dec);
        }
    }
    caps.portal_capture = true;
    caps
}

/// Processor threads for picture conversion.
fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 16)
}

/// NVENC speed preset for this much work. Measured on an RTX 3080 (worst-case noise): p1
/// encodes 4K at 142 fps and 1080p at 448 fps, p4 only 79 and 280, so busy streams
/// (1080p240, 4K60) get p1 and lighter ones trade spare speed for quality.
fn nvenc_preset(w: u32, h: u32, fps: u32) -> &'static str {
    let pixels_per_second = w as u64 * h as u64 * fps.max(1) as u64;
    if pixels_per_second >= 250_000_000 {
        "p1"
    } else if pixels_per_second >= 100_000_000 {
        "p3"
    } else {
        "p4"
    }
}

/// NVENC settings shared by both NVIDIA paths: constant bitrate, no B-frames, lowest delay, and
/// a quarter second of rate buffer so key frames stay sharp without bursts.
fn nvenc_props(w: u32, h: u32, q: &Quality) -> String {
    let gop = q.fps.max(1) * KEYFRAME_SECONDS;
    let kbps = q.kbps.clamp(ENCODER_MIN, BITRATE_MAX);
    format!(
        "nvh264enc preset={preset} tune=ultra-low-latency rc-mode=cbr bitrate={kbps} vbv-buffer-size={vbv} \
         gop-size={gop} bframes=0 zerolatency=true",
        preset = nvenc_preset(w, h, q.fps),
        vbv = (kbps / 4).max(500),
    )
}

/// Where the encoder gets its own thread. It always sits right after the step that copies the
/// screen picture into the encoder's own memory (upload, shrink or conversion), so the desktop's
/// capture buffers are handed back at once. A queue any earlier holds those buffers while the
/// encoder works and the desktop skips pictures: measured at 2560x1440 on a 240 Hz screen, a queue
/// before the upload dropped the NVIDIA path from 156 to 78 pictures per second; after it, 153.
const HANDOFF: &str = "queue max-size-buffers=2 leaky=downstream";

fn encoder_part(kind: &EncoderKind, w: u32, h: u32, q: &Quality) -> String {
    #[allow(non_snake_case)]
    let THREADS = threads();
    let gop = q.fps.max(1) * KEYFRAME_SECONDS;
    let kbps = q.kbps.clamp(ENCODER_MIN, BITRATE_MAX);
    match kind {
        // One copy to the card; NVENC turns the screen's RGB into its own colour format in
        // hardware, so the processor does nothing but that copy.
        EncoderKind::NvencCuda => format!("cudaupload ! {HANDOFF} ! {nv}", nv = nvenc_props(w, h, q)),
        // The screen picture is uploaded to the graphics card, shrunk and turned into NV12 there,
        // and encoded there. The first conversion also gives a plain 2D texture to work on.
        EncoderKind::NvencGl => format!(
            "glupload ! {HANDOFF} ! glcolorconvert ! video/x-raw(memory:GLMemory),format=RGBA,texture-target=2D \
             ! glcolorscale ! video/x-raw(memory:GLMemory),width={w},height={h},pixel-aspect-ratio=1/1 \
             ! glcolorconvert ! video/x-raw(memory:GLMemory),format=NV12,colorimetry=bt709 ! {nv}",
            nv = nvenc_props(w, h, q)
        ),
        // Measured at 4K: one combined step on every processor core is faster than two.
        EncoderKind::Nvenc => format!(
            "videoconvertscale n-threads={THREADS} ! video/x-raw,format=NV12,width={w},height={h},pixel-aspect-ratio=1/1,colorimetry=bt709 \
             ! {HANDOFF} ! {nv}",
            nv = nvenc_props(w, h, q)
        ),
        // Scaling and colour conversion happen on the graphics chip.
        EncoderKind::Vaapi => format!(
            "videoconvert n-threads=4 ! vapostproc ! video/x-raw(memory:VAMemory),format=NV12,width={w},height={h},colorimetry=bt709 \
             ! {HANDOFF} ! vah264enc bitrate={kbps} rate-control=cbr key-int-max={gop} b-frames=0 target-usage=6"
        ),
        EncoderKind::X264 => format!(
            "videoconvertscale n-threads={THREADS} ! video/x-raw,format=NV12,width={w},height={h},pixel-aspect-ratio=1/1,colorimetry=bt709 \
             ! {HANDOFF} ! x264enc bitrate={kbps} speed-preset=veryfast tune=zerolatency key-int-max={gop} bframes=0 threads=0"
        ),
    }
}

/// Which PipeWire stream to read: by serial when the desktop gives one, else by node id.
fn pw_target(node: u32, serial: Option<u64>) -> String {
    match serial {
        Some(s) => format!("target-object={s}"),
        None => format!("path={node}"),
    }
}

/// What the screen picture must look like as it leaves PipeWire. The graphics-card path takes the
/// desktop's own graphics memory (DMA-BUF, no copy). Every path that touches the picture on the
/// processor must ask for ordinary memory: a desktop like KDE otherwise hands over tiled
/// graphics memory that the processor can't read ("videoconvert: code not implemented").
fn capture_caps(kind: &EncoderKind) -> &'static str {
    // Measured on an RTX 3080 with driver 620: GStreamer's OpenGL on EGL (the only way to take
    // DMA-BUF) gives black pictures, so every path takes ordinary memory for now. The desktop
    // copies each picture out of graphics memory once; nothing else on the processor touches it
    // on the NVIDIA paths.
    let _ = kind;
    "! video/x-raw"
}

/// The desktop is asked for at most the chosen pictures per second (it then skips the copies
/// nobody wants). Cleared if a desktop refuses that request, so the stream still starts.
static ASK_MAX_FRAMERATE: AtomicBool = AtomicBool::new(true);

/// The picture rate limit. Measured on KDE at 240 Hz: asking the desktop for `max-framerate`
/// gives exactly 60, 120 or 156 (the capture limit) as asked, at no cost; GStreamer's videorate
/// gave 60–80 whatever it was set to, because it follows the stream's nominal 60/1 rate.
fn rate_limit(fps: u32) -> String {
    if ASK_MAX_FRAMERATE.load(Ordering::Relaxed) {
        format!(",max-framerate={}/1", fps.max(1))
    } else {
        String::new()
    }
}

fn sender_pipeline(target: &str, kind: &EncoderKind, w: u32, h: u32, q: &Quality) -> String {
    format!(
        "pipewiresrc fd=3 {target} do-timestamp=true keepalive-time={STILL_REFRESH_MS} {mem}{rate} \
         ! {enc} ! video/x-h264,profile=high ! h264parse config-interval=-1 \
         ! video/x-h264,stream-format=byte-stream,alignment=au ! fdsink fd=1 sync=false",
        mem = capture_caps(kind),
        rate = rate_limit(q.fps),
        enc = encoder_part(kind, w, h, q),
    )
}

/// The gameplay clip, written to the program's input, encoded like a real screen share. It's
/// larger than most streams, so it's shrunk the same way a screen is.
pub fn spawn_test_clip(kind: &EncoderKind, q: &Quality, (w, h): (u32, u32)) -> std::io::Result<Child> {
    let rate = format!("videorate ! video/x-raw,framerate={}/1", q.fps.max(1));
    let pipe = format!(
        "fdsrc fd=0 blocksize=262144 ! qtdemux ! decodebin ! video/x-raw ! {rate} ! videoconvertscale n-threads={t} \
         ! video/x-raw,format=NV12,width={w},height={h},pixel-aspect-ratio=1/1 ! queue max-size-buffers=6 max-size-bytes=0 max-size-time=0 \
         ! clocksync ! {enc} ! video/x-h264,profile=high ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au \
         ! fdsink fd=1 sync=false async=false",
        // Shrunk before the clock lets each picture go: that takes a varying few milliseconds from
        // 4K, and after the clock it made the pictures arrive unevenly.
        t = threads(),
        enc = encoder_part(kind, w, h, q),
    );
    let log = crate::settings::config_dir().join("test-clip.log");
    spawn_pipeline_logged(&pipe, None, true, true, Some(&log))
}

/// A moving test picture, encoded like a real screen share (used by the test person).
pub fn spawn_test_pattern(kind: &EncoderKind, q: &Quality, (w, h): (u32, u32), pattern: &str) -> std::io::Result<Child> {
    let pipe = format!(
        "videotestsrc is-live=true pattern={pattern} ! video/x-raw,width={w},height={h},framerate={fps}/1 ! timeoverlay halignment=center valignment=center \
         ! {enc} ! video/x-h264,profile=high ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! fdsink fd=1 sync=false",
        fps = q.fps.max(1),
        enc = encoder_part(kind, w, h, q),
    );
    spawn_pipeline(&pipe, None, false, true)
}

/// A camera's pictures, as plain rows of red, green and blue. `mode` is what to ask the camera for.
pub fn spawn_camera(source: &str, fps: u32, (w, h): (u32, u32), log: &std::path::Path) -> std::io::Result<Child> {
    let pipe = format!(
        "{source} ! videorate drop-only=true max-rate={fps} ! queue max-size-buffers=1 leaky=downstream ! videoconvertscale n-threads=2 \
         ! video/x-raw,format=RGB,width={w},height={h},pixel-aspect-ratio=1/1 ! fdsink fd=1 sync=false"
    );
    spawn_pipeline_logged(&pipe, None, false, true, Some(log))
}

/// Encodes what `spawn_camera` gave, once it has been through the effects. Pictures go into the
/// program's input. `attempt` picks the next best encoder when one didn't work.
pub fn spawn_camera_encoder(caps: &Capabilities, q: &Quality, (w, h): (u32, u32), attempt: usize) -> Option<std::io::Result<Child>> {
    let kind = encoder_order(q, caps, false).into_iter().nth(attempt)?;
    let pipe = format!(
        "fdsrc fd=0 blocksize={size} ! rawvideoparse format=rgb width={w} height={h} framerate={fps}/1 ! videoconvert n-threads=2 ! video/x-raw,format=NV12 \
         ! {enc} ! video/x-h264,profile=high ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! fdsink fd=1 sync=false",
        size = w * h * 3,
        fps = q.fps.max(1),
        enc = encoder_part(&kind, w, h, q),
    );
    Some(spawn_pipeline(&pipe, None, true, true))
}

/// Still pictures for web viewers: small and cheap (720p at most, 12 per second).
fn jpeg_pipeline(target: &str, src: (u32, u32)) -> String {
    let (w, h) = output_size(src, 720);
    format!(
        "pipewiresrc fd=3 {target} do-timestamp=true keepalive-time=500 ! video/x-raw ! videorate max-rate={JPEG_FPS} \
         ! queue max-size-buffers=1 leaky=downstream ! videoconvert n-threads=2 ! videoscale n-threads=2 \
         ! video/x-raw,width={w},height={h},pixel-aspect-ratio=1/1 ! jpegenc quality={JPEG_QUALITY} ! fdsink fd=1 sync=false"
    )
}

/// Encoders to try, best first, starting with the chosen one. Encoders that can't shrink the
/// picture are left out when the stream is smaller than the screen.
fn encoder_order(q: &Quality, caps: &Capabilities, shrinking: bool) -> Vec<EncoderKind> {
    let usable = |k: &EncoderKind| caps.encoders.contains(k) && (!shrinking || k.can_shrink());
    let mut order = Vec::new();
    if let Some(k) = EncoderKind::from_id(&q.encoder).filter(|k| usable(k)) {
        order.push(k);
    }
    for k in &caps.encoders {
        if usable(k) && !order.contains(k) {
            order.push(k.clone());
        }
    }
    order
}

pub fn pick_encoder(q: &Quality, caps: &Capabilities, shrinking: bool) -> Option<EncoderKind> {
    encoder_order(q, caps, shrinking).into_iter().next()
}

// ---------------------------------------------------------------- H.264 chunking

/// Splits the encoder's byte stream into whole pictures and marks the ones a viewer can start from.
#[derive(Default)]
pub struct NalChunker {
    buf: Vec<u8>,
    pending: Vec<u8>,
    pending_key: bool,
}

fn find_start_codes(buf: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 <= buf.len() {
        if buf[i + 2] > 1 {
            i += 3;
        } else if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            out.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

impl NalChunker {
    pub fn feed(&mut self, data: &[u8], out: &mut impl FnMut(bool, Vec<u8>)) {
        self.buf.extend_from_slice(data);
        let starts = find_start_codes(&self.buf);
        if starts.len() < 2 {
            return;
        }
        for pair in starts.windows(2) {
            let nal = &self.buf[pair[0]..pair[1]];
            let kind = nal.get(3).map(|b| b & 0x1f).unwrap_or(0);
            // Filler data: padding a constant-bitrate encoder adds to reach its rate (the AMD
            // encoder adds one after about half its pictures). Never sent: it would be wasted
            // bandwidth, and it used to go out as an extra empty "picture".
            if kind == 12 {
                continue;
            }
            // Everything before a picture's slice (delimiter, settings, extra info) travels with it.
            if kind == 7 {
                self.pending_key = true;
            }
            self.pending.extend_from_slice(nal);
            if kind == 1 || kind == 5 {
                out(self.pending_key, std::mem::take(&mut self.pending));
                self.pending_key = false;
            }
        }
        let last = *starts.last().unwrap();
        self.buf.drain(..last);
    }
}

// ---------------------------------------------------------------- sharing my screen

#[derive(Clone, Debug, PartialEq)]
pub enum SharePhase {
    Picking,
    Live,
    Ended(Option<String>),
}

#[derive(Clone, Debug)]
pub struct ShareStatus {
    pub phase: SharePhase,
    pub info: Option<StreamInfo>,
    pub source: (u32, u32),
    pub kbps_out: f32,
    /// Pictures per second the screen gave and the encoder made.
    pub fps_captured: f32,
    /// Pictures per second actually sent (fewer when the connection can't keep up).
    pub fps_sent: f32,
    /// Pictures left out because the connection couldn't keep up (since the start).
    pub skipped: u64,
    /// The desktop reused the screen picked last time instead of showing the picker.
    pub reused_screen: bool,
    pub restore_token: Option<String>,
    pub web_pictures: bool,
    pub note: Option<String>,
}

pub enum ShareCmd {
    Apply(Quality),
    Stop,
}

pub struct ShareHandle {
    cmd: Sender<ShareCmd>,
    pub status: Arc<Mutex<ShareStatus>>,
}

impl ShareHandle {
    pub fn apply(&self, q: Quality) {
        let _ = self.cmd.send(ShareCmd::Apply(q));
    }
    pub fn stop(&self) {
        let _ = self.cmd.send(ShareCmd::Stop);
    }
    pub fn phase(&self) -> SharePhase {
        self.status.lock().unwrap().phase.clone()
    }
}

impl Drop for ShareHandle {
    fn drop(&mut self) {
        let _ = self.cmd.send(ShareCmd::Stop);
    }
}

/// Called with each finished picture (for the optional self-preview).
pub type PreviewSink = Arc<dyn Fn(bool, &[u8]) + Send + Sync>;

pub struct ShareOptions {
    pub quality: Quality,
    pub restore_token: Option<String>,
    pub remember: bool,
    pub sound: bool,
    pub preview: Option<PreviewSink>,
    /// How many web viewers watch (set by the connection when the host says).
    pub web_viewers: Arc<std::sync::atomic::AtomicU32>,
    /// Hearth's window, so the desktop opens its screen picker on top of it (without this, KDE
    /// can open the picker behind the window and it looks like nothing happened).
    pub parent: Option<ashpd::WindowIdentifier>,
}

pub fn start_share(outbox: Arc<Outbox>, opts: ShareOptions, ctx: egui::Context) -> ShareHandle {
    let (tx, rx) = mpsc::channel();
    let status = Arc::new(Mutex::new(ShareStatus {
        phase: SharePhase::Picking,
        info: None,
        source: (0, 0),
        kbps_out: 0.0,
        fps_captured: 0.0,
        fps_sent: 0.0,
        skipped: 0,
        reused_screen: false,
        restore_token: None,
        web_pictures: false,
        note: None,
    }));
    let st = status.clone();
    std::thread::spawn(move || {
        let result = share_thread(outbox.clone(), opts, rx, st.clone(), ctx.clone());
        outbox.send(&C2S::StopStream);
        if let Err(e) = &result {
            crate::settings::log_line(&format!("screen share: {e}"));
        }
        st.lock().unwrap().phase = SharePhase::Ended(result.err());
        ctx.request_repaint();
    });
    ShareHandle { cmd: tx, status }
}

struct Portal {
    proxy: ashpd::desktop::screencast::Screencast,
    session: ashpd::desktop::Session<ashpd::desktop::screencast::Screencast>,
}

struct Picked {
    portal: Portal,
    node: u32,
    serial: Option<u64>,
    source: (u32, u32),
    token: Option<String>,
}

/// Ask the desktop which screen or window to share. With a remembered choice (`restore_token`)
/// the desktop answers at once without a window; a token it no longer accepts (they work only
/// once) can make it never answer, so that try gives up after `RESTORE_TIMEOUT`, closes its
/// session (which also cancels the stuck request) and the picker is shown in a fresh one.
async fn pick_screen(
    restore_token: Option<&str>,
    remember: bool,
    parent: Option<&ashpd::WindowIdentifier>,
) -> Result<Picked, String> {
    if let Some(token) = restore_token {
        match pick_screen_once(Some(token), remember, parent, RESTORE_TIMEOUT).await {
            Ok(p) => return Ok(p),
            Err(e) if e.contains("cancelled") => return Err(e),
            Err(e) => crate::settings::log_line(&format!("screen share: remembered screen didn't work ({e}); showing the picker")),
        }
    }
    pick_screen_once(None, remember, parent, PICKER_TIMEOUT).await
}

async fn pick_screen_once(
    restore_token: Option<&str>,
    remember: bool,
    parent: Option<&ashpd::WindowIdentifier>,
    timeout: Duration,
) -> Result<Picked, String> {
    use ashpd::desktop::screencast::*;
    use ashpd::desktop::PersistMode;
    let begun = async {
        let proxy = Screencast::new().await.map_err(|e| format!("Screen sharing isn't available on this desktop: {e}"))?;
        let session = proxy.create_session(Default::default()).await.map_err(|e| format!("Couldn't start screen sharing: {e}"))?;
        Ok::<_, String>((proxy, session))
    };
    // Nothing for anyone to do here yet, so no answer means something's wrong: say so.
    let (proxy, session) = tokio::time::timeout(DESKTOP_TIMEOUT, begun)
        .await
        .map_err(|_| "The desktop didn't answer, so the screen picker couldn't open. Try again, or restart Hearth.".to_string())??;
    let mut opts = SelectSourcesOptions::default()
        .set_cursor_mode(CursorMode::EMBEDDED)
        .set_sources(SourceType::MONITOR | SourceType::WINDOW)
        .set_multiple(false);
    if remember {
        opts = opts.set_persist_mode(PersistMode::ExplicitlyRevoked);
        if let Some(t) = restore_token {
            opts = opts.set_restore_token(t);
        }
    }
    let asked = async {
        proxy
            .select_sources(&session, opts)
            .await
            .map_err(|e| format!("Couldn't open the screen picker: {e}"))?
            .response()
            .map_err(|e| format!("The screen picker refused: {e}"))?;
        proxy
            .start(&session, parent, Default::default())
            .await
            .map_err(|e| format!("Couldn't open the screen picker: {e}"))?
            .response()
            .map_err(|_| "Screen sharing was cancelled.".to_string())
    };
    let streams = match tokio::time::timeout(timeout, asked).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let _ = session.close().await;
            return Err(e);
        }
        Err(_) => {
            let _ = session.close().await;
            return Err(if restore_token.is_some() {
                "the desktop didn't answer".to_string()
            } else {
                "No screen was picked in time. Press Share screen to try again.".to_string()
            });
        }
    };
    let Some(stream) = streams.streams().first() else {
        let _ = session.close().await;
        return Err("No screen was chosen.".into());
    };
    let node = stream.pipe_wire_node_id();
    let serial = stream.pipewire_serial();
    let source = stream.size().map(|(w, h)| (w.max(2) as u32, h.max(2) as u32)).unwrap_or((1920, 1080));
    let token = streams.restore_token().map(|s| s.to_string());
    Ok(Picked { portal: Portal { proxy, session }, node, serial, source, token })
}

fn share_thread(
    outbox: Arc<Outbox>,
    opts: ShareOptions,
    rx: Receiver<ShareCmd>,
    status: Arc<Mutex<ShareStatus>>,
    ctx: egui::Context,
) -> Result<(), String> {
    let mut quality = opts.quality.clone();
    let caps = loop {
        if let Some(c) = capabilities() {
            break c;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if !caps.gstreamer {
        return Err("Screen sharing needs GStreamer, which isn't installed on this computer.".into());
    }
    if caps.encoders.is_empty() {
        return Err("No working video encoder was found on this computer.".into());
    }
    let rt = crate::client::desk()?;

    // Ask the desktop which screen or window to share (it shows its own picker). A remembered
    // choice that no longer works is dropped and the picker is shown instead.
    let started_pick = Instant::now();
    let picked = rt.block_on(pick_screen(opts.restore_token.as_deref(), opts.remember, opts.parent.as_ref()))?;
    // A remembered choice comes back without any window at all, in well under a second.
    let reused = opts.restore_token.is_some() && started_pick.elapsed() < Duration::from_secs(2);
    crate::settings::log_line(&format!(
        "screen share: {} ({}x{} screen, picker {})",
        if reused { "reused the remembered screen" } else { "screen picked" },
        picked.source.0,
        picked.source.1,
        if reused { "skipped because \"Remember which screen I pick\" is on" } else { "shown" }
    ));
    status.lock().unwrap().reused_screen = reused;
    // Pressed Cancel while the picker was open.
    if let Ok(ShareCmd::Stop) = rx.try_recv() {
        let _ = rt.block_on(picked.portal.session.close());
        return Ok(());
    }
    let target = pw_target(picked.node, picked.serial);
    {
        let mut s = status.lock().unwrap();
        s.source = picked.source;
        s.restore_token = if opts.remember { picked.token.clone() } else { None };
    }
    let log = crate::settings::config_dir().join("share-encoder.log");
    let _sound = if opts.sound { crate::audio::StreamSound::start(outbox.clone()) } else { None };
    let open_fd = || {
        rt.block_on(picked.portal.proxy.open_pipe_wire_remote(&picked.portal.session, Default::default()))
            .map_err(|e| format!("Could not open the screen picture: {e}"))
    };

    let sent = Arc::new(AtomicU64::new(0));
    let pics = Arc::new(AtomicU64::new(0));
    let sent_pics = Arc::new(AtomicU64::new(0));
    let skipped = Arc::new(AtomicU64::new(0));
    let mut skip_encoders: Vec<EncoderKind> = Vec::new();
    let mut jpeg: Option<(Child, std::thread::JoinHandle<()>)> = None;
    loop {
        let shrinking = output_size(picked.source, quality.height) != output_size(picked.source, 0);
        let order: Vec<EncoderKind> = encoder_order(&quality, &caps, shrinking).into_iter().filter(|k| !skip_encoders.contains(k)).collect();
        if order.is_empty() && !CAPTURE_ON_HOST.load(Ordering::Relaxed) && std::path::Path::new("/.flatpak-info").exists() && host_gst_works() {
            // Capturing failed inside the sandbox: try again through the host system.
            crate::settings::log_line(&format!("capture failed in the sandbox ({}); trying the host system", last_log_line(&log).unwrap_or_default()));
            CAPTURE_ON_HOST.store(true, Ordering::Relaxed);
            skip_encoders.clear();
            status.lock().unwrap().note = Some("Trying another way to capture the screen…".into());
            continue;
        }
        let kind = order.first().cloned().ok_or_else(|| {
            format!(
                "Every video encoder failed to start{}",
                last_log_line(&log).map(|l| format!(": {l}")).unwrap_or_default()
            )
        })?;
        let (w, h) = output_size(picked.source, quality.height);
        let info = StreamInfo {
            width: w,
            height: h,
            fps: quality.fps,
            kbps: quality.kbps,
            encoder: kind.id().into(),
            audio: _sound.is_some(),
        };
        let fd = open_fd()?;
        let mut child = spawn_pipeline_logged(&sender_pipeline(&target, &kind, w, h, &quality), Some(&fd), false, true, Some(&log))
            .map_err(|e| format!("Could not start the video encoder: {e}"))?;
        drop(fd);
        let started = Instant::now();
        crate::settings::log_line(&format!(
            "screen share: encoder {} for {}x{} at up to {} fps, {} kbps",
            kind.id(),
            w,
            h,
            quality.fps,
            quality.kbps
        ));
        outbox.send(&C2S::StartStream { info: info.clone() });
        {
            let mut s = status.lock().unwrap();
            s.phase = SharePhase::Live;
            s.info = Some(info);
        }
        ctx.request_repaint();

        // Read the encoded pictures and send them to the host.
        let mut stdout = child.stdout.take().unwrap();
        unsafe {
            libc::fcntl(stdout.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024);
        }
        let ob = outbox.clone();
        let sent2 = sent.clone();
        let pv = opts.preview.clone();
        let got_data = Arc::new(AtomicBool::new(false));
        let got2 = got_data.clone();
        let (pics2, sent_pics2, skipped2) = (pics.clone(), sent_pics.clone(), skipped.clone());
        let backlog_limit = send_backlog_limit(quality.kbps);
        let reader = std::thread::spawn(move || {
            let mut chunker = NalChunker::default();
            let mut buf = vec![0u8; 256 * 1024];
            let mut skipping = false;
            loop {
                let n = match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                got2.store(true, Ordering::Relaxed);
                chunker.feed(&buf[..n], &mut |key, data| {
                    pics2.fetch_add(1, Ordering::Relaxed);
                    if let Some(p) = pv.as_ref() {
                        p(key, &data);
                    }
                    if skipping && !key {
                        skipped2.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    if ob.queued(Lane::Video) > backlog_limit {
                        skipping = true;
                        skipped2.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    skipping = false;
                    sent_pics2.fetch_add(1, Ordering::Relaxed);
                    sent2.fetch_add(data.len() as u64, Ordering::Relaxed);
                    let flags = if key { VIDEO_FLAG_KEY } else { 0 };
                    ob.push(Lane::Video, encode_packet(KIND_VIDEO, &[&[flags], &data]));
                });
            }
        });

        let mut last = (Instant::now(), sent.load(Ordering::Relaxed));
        let mut last_pics = (pics.load(Ordering::Relaxed), sent_pics.load(Ordering::Relaxed));
        let mut last_log = Instant::now();
        let next = loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(cmd) => break Some(cmd),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Some(ShareCmd::Stop),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if outbox.is_closed() {
                break Some(ShareCmd::Stop);
            }
            if let Ok(Some(_)) = child.try_wait() {
                break None;
            }
            // Still pictures for web viewers, only while someone in a browser watches.
            let web = opts.web_viewers.load(Ordering::Relaxed) > 0;
            if web && jpeg.is_none() {
                if let Ok(fd) = open_fd() {
                    if let Ok(mut c) = spawn_pipeline_logged(&jpeg_pipeline(&target, picked.source), Some(&fd), false, true, None) {
                        let out = c.stdout.take().unwrap();
                        let ob = outbox.clone();
                        let h = std::thread::spawn(move || jpeg_reader(out, ob));
                        jpeg = Some((c, h));
                        status.lock().unwrap().web_pictures = true;
                    }
                }
            } else if !web {
                if let Some((mut c, h)) = jpeg.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                    let _ = h.join();
                    status.lock().unwrap().web_pictures = false;
                }
            }
            if last.0.elapsed() >= Duration::from_secs(1) {
                let secs = last.0.elapsed().as_secs_f32();
                let now = sent.load(Ordering::Relaxed);
                let (p, sp) = (pics.load(Ordering::Relaxed), sent_pics.load(Ordering::Relaxed));
                let kbps = (now - last.1) as f32 * 8.0 / 1000.0 / secs;
                let (fc, fs) = ((p - last_pics.0) as f32 / secs, (sp - last_pics.1) as f32 / secs);
                let sk = skipped.load(Ordering::Relaxed);
                {
                    let mut st = status.lock().unwrap();
                    st.kbps_out = kbps;
                    st.fps_captured = fc;
                    st.fps_sent = fs;
                    st.skipped = sk;
                }
                if last_log.elapsed() >= Duration::from_secs(10) {
                    last_log = Instant::now();
                    crate::settings::log_line(&format!(
                        "share stats: screen gave {fc:.0} pictures/s (asked for up to {}), sent {fs:.0}/s, {sk} left out for a slow connection so far, {:.1} Mbps out, encoder {}",
                        quality.fps,
                        kbps / 1000.0,
                        kind.id()
                    ));
                }
                last = (Instant::now(), now);
                last_pics = (p, sp);
                ctx.request_repaint();
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        match next {
            Some(ShareCmd::Apply(q)) => {
                quality = q;
                skip_encoders.clear();
                continue;
            }
            None if started.elapsed() < EARLY_EXIT
                && !got_data.load(Ordering::Relaxed)
                && ASK_MAX_FRAMERATE.load(Ordering::Relaxed)
                && std::fs::read_to_string(&log).map_or(false, |t| t.contains("not-negotiated") || t.contains("not negotiated")) =>
            {
                // This desktop won't take a picture-rate limit: start again without one.
                crate::settings::log_line("screen share: the desktop refused a picture-rate limit; sharing without one");
                ASK_MAX_FRAMERATE.store(false, Ordering::Relaxed);
                continue;
            }
            None if started.elapsed() < EARLY_EXIT && !got_data.load(Ordering::Relaxed) => {
                // This encoder couldn't handle the screen picture: try the next one.
                let why = last_log_line(&log).unwrap_or_default();
                crate::settings::log_line(&format!("encoder {} failed: {why}", kind.id()));
                status.lock().unwrap().note = Some(format!("{} didn't work, trying another encoder…", kind.id()));
                skip_encoders.push(kind);
                continue;
            }
            other => {
                if let Some((mut c, h)) = jpeg.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                    let _ = h.join();
                }
                let _ = rt.block_on(picked.portal.session.close());
                return match other {
                    None => Err(format!(
                        "Screen sharing stopped{}",
                        last_log_line(&log).map(|l| format!(": {l}")).unwrap_or_else(|| " (the screen picture ended).".into())
                    )),
                    _ => Ok(()),
                };
            }
        }
    }
}

/// Splits the JPEG encoder's output into whole pictures and sends them on.
fn jpeg_reader(mut out: impl Read, outbox: Arc<Outbox>) {
    let mut buf = vec![0u8; 256 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match out.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        // Each picture ends with the end-of-image marker FF D9.
        while let Some(end) = pending.windows(2).position(|w| w == [0xff, 0xd9]) {
            let pic: Vec<u8> = pending.drain(..end + 2).collect();
            if pic.starts_with(&[0xff, 0xd8]) && outbox.queued(Lane::Video) < SEND_BACKLOG_LIMIT {
                outbox.push(Lane::Video, encode_packet(KIND_VIDEO_JPEG, &[&pic]));
            }
        }
        if pending.len() > 8 * 1024 * 1024 {
            pending.clear();
        }
    }
}

// ---------------------------------------------------------------- watching a stream

/// One decoded picture in NV12: the full-size brightness plane (width × height bytes) followed by
/// the half-size colour plane (width × height / 2 bytes). The window turns it into colours on the
/// graphics card, so a 4K picture is 12 MB instead of 33 MB and the processor does no colour work.
pub struct VideoFrame {
    pub nv12: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub fps: f32,
    pub kbps_in: f32,
    /// Pictures per second arriving from the network.
    pub fps_received: f32,
    /// Pictures skipped here because this computer couldn't keep up (since the start).
    pub lost: u64,
    times: VecDeque<Instant>,
}

impl VideoFrame {
    /// When the newest picture was decoded.
    pub fn arrived(&self) -> Option<Instant> {
        self.times.back().copied()
    }

    /// One picture on its own (for checks).
    pub fn still(nv12: Vec<u8>, width: u32, height: u32, seq: u64) -> Self {
        VideoFrame { nv12, width, height, seq, fps: 0.0, kbps_in: 0.0, fps_received: 0.0, lost: 0, times: VecDeque::new() }
    }
}

/// HEARTH_TEST_TIMES=FILE: write down when each picture is received, decoded and drawn (for finding
/// stutter): a letter, microseconds and a number per line.
pub fn trace(kind: char, n: u64) {
    static OUT: std::sync::OnceLock<Option<(Instant, Mutex<std::io::BufWriter<std::fs::File>>)>> = std::sync::OnceLock::new();
    let out = OUT.get_or_init(|| {
        let f = std::fs::File::create(std::env::var_os("HEARTH_TEST_TIMES")?).ok()?;
        Some((Instant::now(), Mutex::new(std::io::BufWriter::with_capacity(256, f))))
    });
    if let Some((start, f)) = out {
        let _ = writeln!(f.lock().unwrap(), "{kind} {} {n}", start.elapsed().as_micros());
    }
}

/// Bytes in one NV12 picture of an even width and height.
pub fn nv12_size(w: u32, h: u32) -> usize {
    (w as usize * h as usize) * 3 / 2
}

pub struct VideoDecoder {
    tx: SyncSender<Vec<u8>>,
    need_key: AtomicBool,
    child: Mutex<Child>,
    pub frame: Arc<Mutex<VideoFrame>>,
    pub alive: Arc<AtomicBool>,
    pub width: u32,
    pub height: u32,
    #[allow(dead_code)]
    pub decoder: &'static str,
    /// The window showing this stream, when it has its own (else the main one).
    pub wake: Arc<Mutex<Option<egui::ViewportId>>>,
    bytes_in: Arc<AtomicU64>,
    pics_in: Arc<AtomicU64>,
    lost: Arc<AtomicU64>,
    started: Instant,
}

/// Decoders to try, best first, with their settings.
///
/// Left alone, the graphics cards' decoders wait for 6 to 8 pictures in case some arrive out of
/// order. Hearth's streams never have that, and at every key frame (each two seconds) the wait
/// starts over: the picture froze for 90 ms at 60 fps and 230 ms at 30 fps, then hurried to catch
/// up. "normal" with no display delay hands out each picture as soon as it's decoded. Plain
/// settings follow in case an older driver or GStreamer doesn't know these.
fn decoder_order(works: &[&'static str]) -> Vec<&'static str> {
    let mut order = Vec::new();
    for d in works {
        match *d {
            "nvh264dec" => order.push("nvh264dec compliance=normal max-display-delay=0"),
            "vah264dec" => order.push("vah264dec compliance=normal"),
            _ => {}
        }
        order.push(*d);
    }
    if order.is_empty() {
        order.push("avdec_h264");
    }
    order
}

impl VideoDecoder {
    pub fn new(width: u32, height: u32, attempt: usize, ctx: egui::Context) -> Result<Self, String> {
        let caps = capabilities().ok_or("Still checking this computer's video support")?;
        let decs = decoder_order(&caps.decoders);
        let decoder = decs[attempt.min(decs.len() - 1)];
        let (w, h) = (width.max(2) & !1, height.max(2) & !1);
        // The hardware decoders already give NV12 at the stream's size, so the conversion step
        // passes pictures straight through; it only does work for an odd-sized stream.
        let pipeline = format!(
            "fdsrc fd=0 blocksize=65536 ! h264parse ! {decoder} ! videoconvertscale n-threads={t} \
             ! video/x-raw,format=NV12,width={w},height={h},pixel-aspect-ratio=1/1 ! fdsink fd=1 sync=false",
            t = threads()
        );
        let mut child = spawn_pipeline(&pipeline, None, true, true).map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        // Pictures are big (3 MB at 1080p, 12 MB at 4K): a wider pipe means far fewer hand-offs.
        unsafe {
            libc::fcntl(stdout.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024);
            libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 1024 * 1024);
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(240);
        let alive = Arc::new(AtomicBool::new(true));
        let frame = Arc::new(Mutex::new(VideoFrame {
            nv12: Vec::new(),
            width: w,
            height: h,
            seq: 0,
            fps: 0.0,
            kbps_in: 0.0,
            fps_received: 0.0,
            lost: 0,
            times: VecDeque::new(),
        }));
        let bytes_in = Arc::new(AtomicU64::new(0));
        let pics_in = Arc::new(AtomicU64::new(0));
        let lost = Arc::new(AtomicU64::new(0));
        let wake: Arc<Mutex<Option<egui::ViewportId>>> = Arc::default();
        {
            let alive = alive.clone();
            std::thread::spawn(move || {
                while let Ok(data) = rx.recv() {
                    if stdin.write_all(&data).is_err() {
                        break;
                    }
                }
                alive.store(false, Ordering::Relaxed);
            });
        }
        {
            let alive = alive.clone();
            let frame = frame.clone();
            let bytes_in = bytes_in.clone();
            let (pics_in, lost, wake) = (pics_in.clone(), lost.clone(), wake.clone());
            std::thread::spawn(move || {
                let size = nv12_size(w, h);
                let mut buf = vec![0u8; size];
                let mut last_bytes = (Instant::now(), 0u64);
                let mut last_pics = 0u64;
                let mut last_log = Instant::now();
                while stdout.read_exact(&mut buf).is_ok() {
                    let mut f = frame.lock().unwrap();
                    std::mem::swap(&mut f.nv12, &mut buf);
                    if buf.len() != size {
                        buf = vec![0u8; size];
                    }
                    f.seq += 1;
                    trace('d', f.seq);
                    let now = Instant::now();
                    f.times.push_back(now);
                    while f.times.front().map_or(false, |t| now.duration_since(*t) > Duration::from_secs(1)) {
                        f.times.pop_front();
                    }
                    f.fps = f.times.len() as f32;
                    if last_bytes.0.elapsed() >= Duration::from_secs(1) {
                        let secs = last_bytes.0.elapsed().as_secs_f32();
                        let b = bytes_in.load(Ordering::Relaxed);
                        let p = pics_in.load(Ordering::Relaxed);
                        f.kbps_in = (b - last_bytes.1) as f32 * 8.0 / 1000.0 / secs;
                        f.fps_received = (p - last_pics) as f32 / secs;
                        f.lost = lost.load(Ordering::Relaxed);
                        last_bytes = (now, b);
                        last_pics = p;
                        if last_log.elapsed() >= Duration::from_secs(10) {
                            last_log = now;
                            crate::settings::log_line(&format!(
                                "watch stats: {w}x{h}, received {:.0} pictures/s, shown {:.0}/s, {} skipped here so far, {:.1} Mbps in",
                                f.fps_received,
                                f.fps,
                                f.lost,
                                f.kbps_in / 1000.0
                            ));
                        }
                    }
                    let first = f.seq == 1;
                    drop(f);
                    match *wake.lock().unwrap() {
                        Some(id) if !first => ctx.request_repaint_of(id),
                        _ => ctx.request_repaint(),
                    }
                }
                alive.store(false, Ordering::Relaxed);
                ctx.request_repaint();
            });
        }
        Ok(Self {
            tx,
            need_key: AtomicBool::new(true),
            child: Mutex::new(child),
            frame,
            alive,
            width: w,
            height: h,
            decoder,
            wake,
            bytes_in,
            pics_in,
            lost,
            started: Instant::now(),
        })
    }

    /// Hand one received picture to the decoder. Pictures that can't be decoded yet are skipped.
    pub fn push(&self, key: bool, data: &[u8]) {
        self.pics_in.fetch_add(1, Ordering::Relaxed);
        trace(if key { 'K' } else { 'r' }, data.len() as u64);
        if self.need_key.load(Ordering::Relaxed) {
            if !key {
                self.lost.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.need_key.store(false, Ordering::Relaxed);
        }
        self.bytes_in.fetch_add(data.len() as u64, Ordering::Relaxed);
        if let Err(TrySendError::Full(_)) = self.tx.try_send(data.to_vec()) {
            self.need_key.store(true, Ordering::Relaxed);
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// True when the decoder quit before showing anything (try the next decoder).
    pub fn failed_early(&self) -> bool {
        !self.alive.load(Ordering::Relaxed) && self.frame.lock().unwrap().seq == 0
            && self.started.elapsed() < Duration::from_secs(30)
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

// ---------------------------------------------------------------- voice helpers

pub fn spawn_mic() -> std::io::Result<Child> {
    spawn_sound(
        "pulsesrc buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample \
         ! audio/x-raw,format=S16LE,rate=48000,channels=1,layout=interleaved ! fdsink fd=1 sync=false",
        false,
        true,
        "microphone",
    )
}

/// Play one of Hearth's own sounds outside a call.
pub fn play_cue(sound: Arc<Vec<i16>>, volume: f32) {
    std::thread::spawn(move || {
        let Ok(p) = SoundPlayer::start(sound, volume) else { return };
        let t = Instant::now();
        while !p.finished() && t.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

/// Samples per second of soundboard sound (mono, 16-bit), as calls carry it.
pub const SOUND_RATE: u64 = 48_000;
/// One waveform value per this many samples (5 ms).
pub const WAVE_STEP: u64 = 240;
/// Longest recording the crop editor opens, in seconds.
pub const SOURCE_MAX_SECONDS: u64 = crate::grab::LONGEST;

/// Read a sound file as 48 kHz mono 16-bit, handing it out in pieces until `each` says stop.
/// Any format GStreamer can play works (MP3, WAV, OGG, Opus, FLAC, M4A…).
fn read_sound(path: &std::path::Path, mut each: impl FnMut(&[u8]) -> bool) -> Result<(), String> {
    let loc = path.to_string_lossy();
    if loc.chars().any(char::is_whitespace) {
        return Err("the sound's folder has a space in its name".into());
    }
    let mut child = spawn_sound(
        &format!(
            "filesrc location={loc} ! decodebin ! audioconvert ! audioresample \
             ! audio/x-raw,format=S16LE,rate=48000,channels=1,layout=interleaved ! fdsink fd=1 sync=false"
        ),
        false,
        true,
        "soundboard-decode",
    )
    .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().unwrap();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0;
    loop {
        match out.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += n;
                if !each(&buf[..n]) {
                    break;
                }
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if total < 960 {
        return Err(sound_error("soundboard-decode").unwrap_or_else(|| "it isn't a sound file Hearth can play".into()));
    }
    Ok(())
}

/// A sound file being played: read a bit at a time, as 48 kHz mono 16-bit.
pub struct SoundStream {
    child: Child,
    out: std::process::ChildStdout,
}

impl SoundStream {
    pub fn open(path: &std::path::Path) -> Result<Self, String> {
        let loc = path.to_string_lossy();
        if loc.chars().any(char::is_whitespace) {
            return Err("the sound's folder has a space in its name".into());
        }
        let mut child = spawn_sound(
            &format!(
                "filesrc location={loc} ! decodebin ! audioconvert ! audioresample \
                 ! audio/x-raw,format=S16LE,rate=48000,channels=1,layout=interleaved ! fdsink fd=1 sync=false"
            ),
            false,
            true,
            "music",
        )
        .map_err(|e| e.to_string())?;
        let out = child.stdout.take().unwrap();
        Ok(Self { child, out })
    }

    /// The next piece, or false at the end.
    pub fn read(&mut self, buf: &mut [u8]) -> bool {
        self.out.read_exact(buf).is_ok()
    }
}

impl Drop for SoundStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A soundboard file, decoded; with `max_seconds`, only its beginning.
pub fn decode_sound(path: &std::path::Path, max_seconds: Option<f32>) -> Result<Vec<i16>, String> {
    let max = max_seconds.map_or(usize::MAX, |s| (s.max(0.0) as f64 * SOUND_RATE as f64) as usize * 2);
    let mut bytes = Vec::new();
    read_sound(path, |b| {
        bytes.extend_from_slice(b);
        bytes.len() < max
    })?;
    bytes.truncate(max);
    Ok(to_samples(&bytes))
}

fn to_samples(bytes: &[u8]) -> Vec<i16> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

/// A recording open in the crop editor: unpacked into a temporary file, so any part of it plays
/// (and saves) at once however long it is. The file goes away with it.
pub struct Unpacked {
    file: PathBuf,
    /// Loudness of each [`WAVE_STEP`] samples, 0..255.
    pub wave: Vec<u8>,
    pub samples: u64,
}

impl Unpacked {
    pub fn seconds(&self) -> f64 {
        self.samples as f64 / SOUND_RATE as f64
    }

    /// The part from `start` to `end` seconds.
    pub fn part(&self, start: f64, end: f64) -> Result<Vec<i16>, String> {
        use std::io::{Seek, SeekFrom};
        let at = |s: f64| ((s.max(0.0) * SOUND_RATE as f64).round() as u64).min(self.samples);
        let (a, b) = (at(start), at(end));
        let mut f = std::fs::File::open(&self.file).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(a * 2)).map_err(|e| e.to_string())?;
        let mut bytes = vec![0u8; (b.saturating_sub(a) * 2) as usize];
        f.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        Ok(to_samples(&bytes))
    }
}

impl Drop for Unpacked {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Unpack a sound file for the crop editor and measure its waveform.
pub fn unpack_sound(path: &std::path::Path) -> Result<Unpacked, String> {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("hearth");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("crop-{}-{}.pcm", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&file).map_err(|e| e.to_string())?);
    // From here on, dropping `u` removes the file again.
    let mut u = Unpacked { file, wave: Vec::new(), samples: 0 };
    let (mut peak, mut in_step, mut odd, mut problem) = (0u16, 0u64, None::<u8>, None);
    read_sound(path, |b| {
        if let Err(e) = out.write_all(b) {
            problem = Some(format!("there's no room to open it ({e})"));
            return false;
        }
        for &x in b {
            let Some(lo) = odd.take() else {
                odd = Some(x);
                continue;
            };
            peak = peak.max(i16::from_le_bytes([lo, x]).unsigned_abs());
            u.samples += 1;
            in_step += 1;
            if in_step == WAVE_STEP {
                u.wave.push((peak >> 7).min(255) as u8);
                (peak, in_step) = (0, 0);
            }
        }
        if u.samples > SOURCE_MAX_SECONDS * SOUND_RATE {
            problem = Some(format!("it's longer than {} hours", SOURCE_MAX_SECONDS / 3600));
        }
        problem.is_none()
    })?;
    if in_step > 0 {
        u.wave.push((peak >> 7).min(255) as u8);
    }
    if let Err(e) = out.flush() {
        problem.get_or_insert(format!("there's no room to open it ({e})"));
    }
    match problem {
        Some(p) => Err(p),
        None => Ok(u),
    }
}

/// Remove unpacked recordings a crash left behind.
pub fn clear_old_unpacked() {
    let Some(dir) = dirs::cache_dir().map(|d| d.join("hearth")) else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > Duration::from_secs(24 * 3600));
        if name.starts_with("crop-") && name.ends_with(".pcm") && old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Soften the first and last 5 ms, so a cut in the middle of a sound doesn't click.
pub fn soften_edges(pcm: &mut [i16], front: bool, back: bool) {
    let n = 240.min(pcm.len() / 2);
    let len = pcm.len();
    for i in 0..n {
        let g = i as f32 / n as f32;
        if front {
            pcm[i] = (pcm[i] as f32 * g) as i16;
        }
        if back {
            pcm[len - 1 - i] = (pcm[len - 1 - i] as f32 * g) as i16;
        }
    }
}

/// Save samples as a WAV file.
pub fn write_wav(path: &std::path::Path, pcm: &[i16]) -> std::io::Result<()> {
    let data = (pcm.len() * 2) as u32;
    let rate = SOUND_RATE as u32;
    let mut b = Vec::with_capacity(44 + pcm.len() * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in pcm {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b)
}

/// A sound playing on this computer only (listening in the settings and the crop editor).
pub struct SoundPlayer {
    child: Arc<Mutex<Child>>,
    started: Instant,
    seconds: f64,
    done: Arc<AtomicBool>,
}

impl SoundPlayer {
    pub fn start(pcm: Arc<Vec<i16>>, volume: f32) -> std::io::Result<Self> {
        let mut child = spawn_sound(
            "fdsrc fd=0 blocksize=3840 ! rawaudioparse use-sink-caps=false format=pcm pcm-format=s16le sample-rate=48000 num-channels=1 \
             ! audioconvert ! audioresample ! pulsesink buffer-time=100000 latency-time=20000",
            true,
            false,
            "soundboard-preview",
        )?;
        let mut pipe = child.stdin.take().unwrap();
        let seconds = pcm.len() as f64 / SOUND_RATE as f64;
        let child = Arc::new(Mutex::new(child));
        let done = Arc::new(AtomicBool::new(false));
        let (c2, d2, v) = (child.clone(), done.clone(), volume.clamp(0.0, 2.0));
        std::thread::spawn(move || {
            for part in pcm.chunks(1920) {
                let bytes: Vec<u8> = part.iter().flat_map(|s| ((*s as f32 * v) as i32).clamp(-32768, 32767).to_le_bytes()[..2].to_vec()).collect();
                if pipe.write_all(&bytes).is_err() {
                    break;
                }
            }
            drop(pipe);
            // Let the speakers finish what they've been given.
            while let Ok(None) = c2.lock().unwrap().try_wait() {
                std::thread::sleep(Duration::from_millis(30));
            }
            d2.store(true, Ordering::Relaxed);
        });
        Ok(Self { child, started: Instant::now(), seconds, done })
    }

    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }

    /// Seconds played so far (about: the speakers run a little behind).
    pub fn position(&self) -> f64 {
        (self.started.elapsed().as_secs_f64() - 0.12).clamp(0.0, self.seconds)
    }
}

impl Drop for SoundPlayer {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
    }
}

/// What this computer is playing (for sharing a screen's sound).
pub fn spawn_monitor() -> std::io::Result<Child> {
    spawn_sound(
        "pulsesrc device=@DEFAULT_MONITOR@ buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample \
         ! audio/x-raw,format=S16LE,rate=48000,channels=1,layout=interleaved ! fdsink fd=1 sync=false",
        false,
        true,
        "screen-sound",
    )
}

pub fn spawn_speaker() -> std::io::Result<Child> {
    spawn_sound(
        "fdsrc fd=0 blocksize=1920 ! rawaudioparse use-sink-caps=false format=pcm pcm-format=s16le sample-rate=48000 num-channels=1 \
         ! audioconvert ! audioresample ! pulsesink buffer-time=60000 latency-time=10000 sync=false",
        true,
        false,
        "speakers",
    )
}

/// The settings page's screen-sharing check: open the picker, then capture a few pictures of
/// the chosen screen, inside the sandbox and, if that fails, through the host system.
pub fn test_screen_capture(parent: Option<ashpd::WindowIdentifier>) -> Result<String, String> {
    let rt = crate::client::desk()?;
    let picked = rt.block_on(pick_screen(None, false, parent.as_ref()))?;
    let target = pw_target(picked.node, picked.serial);
    let log = crate::settings::config_dir().join("screen-test.log");
    let pipe = format!("pipewiresrc fd=3 {target} num-buffers=20 ! video/x-raw ! videoconvert ! fakesink");
    let mut errors = Vec::new();
    for on_host in [false, true] {
        if on_host && !host_gst_works() {
            break;
        }
        let fd = rt
            .block_on(picked.portal.proxy.open_pipe_wire_remote(&picked.portal.session, Default::default()))
            .map_err(|e| format!("Could not open the screen picture: {e}"))?;
        let mut child = spawn_pipeline_ex(&pipe, Some(&fd), false, false, Some(&log), on_host).map_err(|e| e.to_string())?;
        drop(fd);
        let start = Instant::now();
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if start.elapsed() < Duration::from_secs(15) => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    break false;
                }
            }
        };
        if ok {
            CAPTURE_ON_HOST.store(on_host, Ordering::Relaxed);
            let _ = rt.block_on(picked.portal.session.close());
            return Ok(format!(
                "Screen sharing works: captured a {}×{} picture{}.",
                picked.source.0,
                picked.source.1,
                if on_host { " (through the host system)" } else { "" }
            ));
        }
        errors.push(last_log_line(&log).unwrap_or_else(|| "no pictures arrived".into()));
    }
    let _ = rt.block_on(picked.portal.session.close());
    Err(format!("The screen was picked, but no pictures came through: {}", errors.join(" / ")))
}

/// Runs the screen-cast portal steps that come before the picker, printing each result.
pub fn portal_check() {
    use ashpd::desktop::screencast::*;
    use ashpd::desktop::PersistMode;
    let rt = crate::client::desk().unwrap();
    rt.block_on(async {
        let proxy = match Screencast::new().await {
            Ok(p) => p,
            Err(e) => return println!("proxy: {e:?}"),
        };
        println!("proxy ok, version {}", proxy.version());
        let session = match proxy.create_session(Default::default()).await {
            Ok(s) => s,
            Err(e) => return println!("create_session: {e:?}"),
        };
        println!("session ok");
        let opts = SelectSourcesOptions::default()
            .set_cursor_mode(CursorMode::EMBEDDED)
            .set_sources(SourceType::MONITOR | SourceType::WINDOW)
            .set_multiple(false)
            .set_persist_mode(PersistMode::ExplicitlyRevoked);
        match proxy.select_sources(&session, opts).await {
            Ok(r) => println!("select_sources ok: {:?}", r.response().err()),
            Err(e) => println!("select_sources: {e:?}"),
        }
        if std::env::args().any(|a| a == "--full") {
            println!("calling start (the picker should appear)…");
            match tokio::time::timeout(Duration::from_secs(40), proxy.start(&session, None, Default::default())).await {
                Err(_) => println!("start: no answer within 40 s (picker never closed or never appeared)"),
                Ok(Err(e)) => println!("start error: {e:?}"),
                Ok(Ok(req)) => match req.response() {
                    Err(e) => println!("start response: {e:?}"),
                    Ok(s) => {
                        for st in s.streams() {
                            println!("stream node {} serial {:?} size {:?}", st.pipe_wire_node_id(), st.pipewire_serial(), st.size());
                        }
                        if let Some(st) = s.streams().first() {
                            match proxy.open_pipe_wire_remote(&session, Default::default()).await {
                                Ok(fd) => {
                                    let target = pw_target(st.pipe_wire_node_id(), st.pipewire_serial());
                                    let log = std::path::PathBuf::from("/tmp/hearth-portal-check.log");
                                    let pipe = format!("pipewiresrc fd=3 {target} num-buffers=30 ! video/x-raw ! videoconvert ! fakesink");
                                    match spawn_pipeline_logged(&pipe, Some(&fd), false, false, Some(&log)) {
                                        Ok(mut c) => {
                                            let st = c.wait();
                                            println!("capture test exit: {st:?}; log: {:?}", last_log_line(&log));
                                        }
                                        Err(e) => println!("capture spawn: {e}"),
                                    }
                                }
                                Err(e) => println!("open_pipe_wire_remote: {e:?}"),
                            }
                        }
                    }
                },
            }
        }
        let _ = session.close().await;
    });
}

// ---------------------------------------------------------------- checks from the command line

fn wait_capabilities() -> Capabilities {
    loop {
        if let Some(c) = capabilities() {
            return c;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `hearth --media-check`: which encoders and decoders work on this computer.
pub fn media_check() {
    let c = wait_capabilities();
    println!("GStreamer: {}", if c.gstreamer { "yes" } else { "no" });
    for e in &c.encoders {
        println!("encoder: {} ({})", e.id(), e.label());
    }
    println!("decoders: {}", if c.decoders.is_empty() { "none".to_string() } else { c.decoders.join(", ") });
}

/// Processor time (user + system, in clock ticks) a process has used so far.
fn cpu_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// `hearth --stream-bench`: open the screen picker once, then run the real capture and encoding
/// of the chosen screen through every working encoder at the high-rate settings (1080p240 and
/// 4K60, or the screen's own size when it's smaller), and report the pictures per second each
/// one delivered, the bitrate and the processor load. Keep something moving on that screen.
pub fn stream_bench() {
    let caps = wait_capabilities();
    if caps.encoders.is_empty() {
        println!("no working encoder");
        return;
    }
    let rt = crate::client::desk().unwrap();
    println!("pick the screen to test in the desktop's picker…");
    let picked = match rt.block_on(pick_screen(None, false, None)) {
        Ok(p) => p,
        Err(e) => return println!("picker: {e}"),
    };
    let target = pw_target(picked.node, picked.serial);
    println!("screen: {}x{}", picked.source.0, picked.source.1);
    let log = crate::settings::config_dir().join("stream-bench.log");
    let settings = [("1080p240", 1080, 240, 35000), ("4K60", 2160, 60, 45000)];
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    for kind in &caps.encoders {
        for (name, height, fps, kbps) in settings {
            let q = Quality { height, fps, kbps, encoder: kind.id().into() };
            let (w, h) = output_size(picked.source, height);
            if !kind.can_shrink() && (w, h) != output_size(picked.source, 0) {
                println!("{:<10} {name:<9} skipped (this path can't shrink the picture)", kind.id());
                continue;
            }
            let fd = match rt.block_on(picked.portal.proxy.open_pipe_wire_remote(&picked.portal.session, Default::default())) {
                Ok(fd) => fd,
                Err(e) => return println!("open screen: {e}"),
            };
            let mut child = match spawn_pipeline_logged(&sender_pipeline(&target, kind, w, h, &q), Some(&fd), false, true, Some(&log)) {
                Ok(c) => c,
                Err(e) => {
                    println!("{:<9} {name:<9} could not start: {e}", kind.id());
                    continue;
                }
            };
            drop(fd);
            let pid = child.id();
            let mut out = child.stdout.take().unwrap();
            let count = Arc::new(AtomicU64::new(0));
            let bytes = Arc::new(AtomicU64::new(0));
            let (c2, b2) = (count.clone(), bytes.clone());
            let reader = std::thread::spawn(move || {
                let mut chunker = NalChunker::default();
                let mut buf = vec![0u8; 256 * 1024];
                while let Ok(n) = out.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    chunker.feed(&buf[..n], &mut |_key, data| {
                        c2.fetch_add(1, Ordering::Relaxed);
                        b2.fetch_add(data.len() as u64, Ordering::Relaxed);
                    });
                }
            });
            // Two seconds to settle, then six measured.
            std::thread::sleep(Duration::from_secs(2));
            let (c0, b0, t0, cpu0) = (count.load(Ordering::Relaxed), bytes.load(Ordering::Relaxed), Instant::now(), cpu_ticks(pid));
            std::thread::sleep(Duration::from_secs(6));
            let secs = t0.elapsed().as_secs_f64();
            let (c1, b1, cpu1) = (count.load(Ordering::Relaxed), bytes.load(Ordering::Relaxed), cpu_ticks(pid));
            let alive = matches!(child.try_wait(), Ok(None));
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let cpu = match (cpu0, cpu1) {
                (Some(a), Some(b)) => format!("{:.0}% of one core", (b - a) as f64 / ticks_per_sec / secs * 100.0),
                _ => "?".into(),
            };
            if alive || c1 > c0 {
                println!(
                    "{:<9} {name:<9} {w}x{h}: {:.0} pictures/s, {:.1} Mbps, processor {cpu}",
                    kind.id(),
                    (c1 - c0) as f64 / secs,
                    (b1 - b0) as f64 * 8.0 / 1e6 / secs
                );
            } else {
                println!("{:<9} {name:<9} FAILED: {}", kind.id(), last_log_line(&log).unwrap_or_else(|| "no pictures".into()));
            }
        }
    }
    let _ = rt.block_on(picked.portal.session.close());
}

/// `hearth --capture-check`: after one pick, how many pictures per second the desktop delivers
/// as ordinary memory and as graphics memory (DMA-BUF), and whether graphics memory turns into
/// a real picture through OpenGL and the NVIDIA encoder.
pub fn capture_check() {
    let _ = wait_capabilities();
    let rt = crate::client::desk().unwrap();
    println!("pick the screen with the moving picture…");
    let picked = match rt.block_on(pick_screen(None, false, None)) {
        Ok(p) => p,
        Err(e) => return println!("picker: {e}"),
    };
    let target = pw_target(picked.node, picked.serial);
    let (w, h) = output_size(picked.source, 1080);
    let tests: Vec<(&str, String, bool)> = vec![
        ("ordinary memory, no work", format!("pipewiresrc fd=3 {target} ! video/x-raw ! fakesink sync=false"), false),
        ("graphics memory, no work", format!("pipewiresrc fd=3 {target} ! video/x-raw(memory:DMABuf) ! fakesink sync=false"), false),
        (
            "graphics memory -> GL (EGL) -> NVENC",
            format!(
                "pipewiresrc fd=3 {target} ! video/x-raw(memory:DMABuf) ! glupload ! glcolorconvert ! video/x-raw(memory:GLMemory),format=RGBA,texture-target=2D \
                 ! glcolorscale ! video/x-raw(memory:GLMemory),width={w},height={h} ! nvh264enc preset=p1 ! h264parse ! avdec_h264 ! videoconvert ! videoscale \
                 ! video/x-raw,format=GRAY8,width=64,height=36 ! fdsink fd=1 sync=false"
            ),
            true,
        ),
    ];
    for (name, pipe, picture) in tests {
        let fd = match rt.block_on(picked.portal.proxy.open_pipe_wire_remote(&picked.portal.session, Default::default())) {
            Ok(fd) => fd,
            Err(e) => return println!("open screen: {e}"),
        };
        let log = crate::settings::config_dir().join("capture-check.log");
        // Count pictures with an identity element's handoff… simplest: gst's own fps counter.
        let pipe = if picture {
            pipe
        } else {
            pipe.replace("fakesink sync=false", "fpsdisplaysink video-sink=fakesink text-overlay=false sync=false fps-update-interval=1000 -v")
        };
        let mut argv = gst_tool("gst-launch-1.0", true, false).unwrap();
        let mut cmd = Command::new(argv.remove(0));
        cmd.args(argv).args(pipe.split_whitespace()).stdin(Stdio::null()).stdout(Stdio::piped());
        match std::fs::File::create(&log) {
            Ok(f) => cmd.stderr(f),
            Err(_) => cmd.stderr(Stdio::null()),
        };
        let raw = fd.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if raw != 3 && libc::dup2(raw, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let flags = libc::fcntl(3, libc::F_GETFD);
                libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                Ok(())
            });
        }
        let Ok(mut child) = cmd.spawn() else { continue };
        drop(fd);
        let mut out = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = out.read_to_end(&mut all);
            all
        });
        std::thread::sleep(Duration::from_secs(8));
        let _ = child.kill();
        let _ = child.wait();
        let all = reader.join().unwrap_or_default();
        if picture {
            let n = all.len() / (64 * 36);
            let bright = if n > 0 { all[(n - 1) * 2304..n * 2304].iter().map(|&b| b as u32).sum::<u32>() / 2304 } else { 0 };
            println!(
                "{name}: {:.0} pictures/s, brightness {bright} ({}){}",
                n as f32 / 8.0,
                if n == 0 { "nothing came out" } else if bright > 20 { "real picture" } else { "BLACK" },
                if n == 0 { format!(" — {}", last_log_line(&log).unwrap_or_default()) } else { String::new() }
            );
        } else {
            let text = String::from_utf8_lossy(&all);
            let avg = text
                .lines()
                .filter_map(|l| l.split("average: ").nth(1))
                .filter_map(|v| v.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse::<f32>().ok())
                .last();
            match avg {
                Some(a) => println!("{name}: {a:.0} pictures/s"),
                None => println!("{name}: no pictures — {}", last_log_line(&log).unwrap_or_default()),
            }
        }
    }
    let _ = rt.block_on(picked.portal.session.close());
}

/// `hearth --capture-lab FILE [SECONDS]`: run screen-capture pipelines listed in FILE, one per
/// line as `name | raw|h264 | pipeline`, where the pipeline may use {target}, {w} and {h}. "raw"
/// pipelines end in a sink that is replaced by a frame counter; "h264" pipelines end in an encoder
/// whose output is counted picture by picture. The screen is picked once and remembered (in the
/// config folder) so later runs need no picker. Prints pictures per second and processor load.
pub fn capture_lab(file: &str, secs: u64) {
    let _ = wait_capabilities();
    let Ok(text) = std::fs::read_to_string(file) else { return println!("can't read {file}") };
    let token_path = crate::settings::config_dir().join("lab-screen-token");
    let token = std::fs::read_to_string(&token_path).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let rt = crate::client::desk().unwrap();
    if token.is_none() {
        println!("pick the screen to test (remembered for later runs)…");
    }
    let picked = match rt.block_on(pick_screen(token.as_deref(), true, None)) {
        Ok(p) => p,
        Err(e) => return println!("picker: {e}"),
    };
    let _ = std::fs::create_dir_all(crate::settings::config_dir());
    match &picked.token {
        Some(t) => {
            let _ = std::fs::write(&token_path, t);
        }
        None => {
            let _ = std::fs::remove_file(&token_path);
        }
    }
    let target = pw_target(picked.node, picked.serial);
    let (w, h) = output_size(picked.source, 1080);
    println!("screen {}x{} ({}), {secs} s per test", picked.source.0, picked.source.1, if token.is_some() { "remembered" } else { "picked" });
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let parts: Vec<&str> = line.splitn(3, '|').map(str::trim).collect();
        let [name, mode, pipe] = parts[..] else { continue };
        let mut pipe = pipe.replace("{target}", &target).replace("{w}", &w.to_string()).replace("{h}", &h.to_string());
        // "hearth | ENCODER HEIGHT FPS KBPS": Hearth's own sender pipeline, exactly as shipped.
        let hearth = mode == "hearth";
        if hearth {
            let f: Vec<&str> = pipe.split_whitespace().collect();
            let (Some(kind), Some(height), Some(fps), Some(kbps)) = (
                f.first().and_then(|k| EncoderKind::from_id(k)),
                f.get(1).and_then(|v| v.parse().ok()),
                f.get(2).and_then(|v| v.parse().ok()),
                f.get(3).and_then(|v| v.parse().ok()),
            ) else {
                continue;
            };
            let q = Quality { height, fps, kbps, encoder: kind.id().into() };
            let (ow, oh) = output_size(picked.source, height);
            pipe = sender_pipeline(&target, &kind, ow, oh, &q);
        }
        let raw = mode == "raw";
        // "count": every buffer reaching the end prints one line; exact for bare capture.
        let counting = mode == "count";
        if hearth {
        } else if counting {
            pipe.push_str(" ! videoscale method=0 ! video/x-raw,format=BGRx,width=16,height=16 ! fdsink fd=1 sync=false");
        } else if raw {
            pipe.push_str(" ! fpsdisplaysink video-sink=fakesink text-overlay=false sync=false fps-update-interval=500");
        } else {
            pipe.push_str(" ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! fdsink fd=1 sync=false");
        }
        let fd = match rt.block_on(picked.portal.proxy.open_pipe_wire_remote(&picked.portal.session, Default::default())) {
            Ok(fd) => fd,
            Err(e) => return println!("open screen: {e}"),
        };
        let log = crate::settings::config_dir().join("capture-lab.log");
        // Graphics-memory (DMA-BUF) tests need EGL, the only GL platform that can import it.
        let env = if pipe.contains("glupload") && !pipe.contains("memory:DMABuf") && std::env::var_os("HEARTH_LAB_OWN_GL").is_none() {
            gl_env_for_pipelines()
        } else {
            Vec::new()
        };
        let mut cmd = Command::new("gst-launch-1.0");
        if raw {
            cmd.arg("-v");
        }
        if !raw {
            cmd.arg("-q");
        }
        let mut tiny_bytes = 0u64;
        let _ = &mut tiny_bytes;
        cmd.args(pipe.split_whitespace()).stdin(Stdio::null()).stdout(Stdio::piped());
        cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        match std::fs::File::create(&log) {
            Ok(f) => cmd.stderr(f),
            Err(_) => cmd.stderr(Stdio::null()),
        };
        let rawfd = fd.as_raw_fd();
        unsafe {
            cmd.pre_exec(move || {
                if rawfd != 3 && libc::dup2(rawfd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let flags = libc::fcntl(3, libc::F_GETFD);
                libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                Ok(())
            });
        }
        let Ok(mut child) = cmd.spawn() else { continue };
        drop(fd);
        let pid = child.id();
        let mut out = child.stdout.take().unwrap();
        let count = Arc::new(AtomicU64::new(0));
        let last_avg = Arc::new(Mutex::new(None::<f32>));
        let (c2, a2) = (count.clone(), last_avg.clone());
        let reader = std::thread::spawn(move || {
            let mut chunker = NalChunker::default();
            let mut buf = vec![0u8; 256 * 1024];
            let mut text = String::new();
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if counting {
                    // Count bytes; pictures = bytes / 1024 (16 x 16 x 4).
                    c2.fetch_add(n as u64, Ordering::Relaxed);
                } else if raw {
                    text.push_str(&String::from_utf8_lossy(&buf[..n]));
                    // "current: X" of the last report.
                    if let Some(v) = text.rsplit("current: ").next().and_then(|v| v.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse::<f32>().ok()) {
                        *a2.lock().unwrap() = Some(v);
                    }
                    if text.len() > 65536 {
                        text.drain(..32768);
                    }
                } else {
                    chunker.feed(&buf[..n], &mut |_k, _d| {
                        c2.fetch_add(1, Ordering::Relaxed);
                    });
                }
            }
        });
        std::thread::sleep(Duration::from_secs(2));
        let (c0, t0, cpu0) = (count.load(Ordering::Relaxed), Instant::now(), cpu_ticks(pid));
        let mut raw_samples = Vec::new();
        while t0.elapsed() < Duration::from_secs(secs) {
            std::thread::sleep(Duration::from_millis(500));
            if let Some(v) = *last_avg.lock().unwrap() {
                raw_samples.push(v);
            }
        }
        let el = t0.elapsed().as_secs_f64();
        let (c1, cpu1) = (count.load(Ordering::Relaxed), cpu_ticks(pid));
        let alive = matches!(child.try_wait(), Ok(None));
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        let cpu = match (cpu0, cpu1) {
            (Some(a), Some(b)) => format!("{:.0}%", (b - a) as f64 / ticks / el * 100.0),
            _ => "?".into(),
        };
        let (c0, c1) = if counting { (c0 / 1024, c1 / 1024) } else { (c0, c1) };
        let fps = if raw {
            (!raw_samples.is_empty()).then(|| raw_samples.iter().sum::<f32>() as f64 / raw_samples.len() as f64)
        } else {
            (c1 > c0).then(|| (c1 - c0) as f64 / el)
        };
        match fps {
            Some(f) => println!("{name:<34} {f:>6.0} pictures/s   cpu {cpu}{}", if alive { "" } else { "  (ended early)" }),
            None => println!("{name:<34} FAILED: {}", last_log_line(&log).unwrap_or_else(|| "no pictures".into())),
        }
    }
    let _ = rt.block_on(picked.portal.session.close());
}

#[cfg(test)]
mod tests {
    use super::{decode_sound, soften_edges, unpack_sound, write_wav};
    use super::NalChunker;

    fn nal(kind: u8, len: usize) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, kind];
        v.resize(4 + len, 0xAB);
        v
    }

    /// The AMD encoder's stream: delimiter, settings, key slice, then delimiter + slice + filler.
    /// Needs GStreamer: `cargo test -- --ignored`.
    #[test]
    fn the_reason_shown_is_the_real_one() {
        let f = std::env::temp_dir().join(format!("hearth-logline-{}", std::process::id()));
        std::fs::write(&f, "ERROR: from element x: Failed to connect: Connection refused\nAdditional debug info:\nERROR: pipeline doesn't want to preroll.\nFailed to set pipeline to PAUSED.\n").unwrap();
        let line = crate::media::last_log_line(&f);
        let _ = std::fs::remove_file(&f);
        assert!(line.unwrap().ends_with("Failed to connect: Connection refused"));
    }

    #[test]
    #[ignore]
    fn sounds_unpack_and_crop_exactly() {
        let dir = std::env::temp_dir().join(format!("hearth-crop-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Two seconds: quiet, then a tone from 0.5 s to 1.5 s.
        let tone: Vec<i16> = (0..96_000)
            .map(|i| if (24_000..72_000).contains(&i) { ((i as f32 * 0.06).sin() * 20_000.0) as i16 } else { 0 })
            .collect();
        let wav = dir.join("tone.wav");
        write_wav(&wav, &tone).unwrap();
        let u = unpack_sound(&wav).unwrap();
        assert_eq!(u.samples, 96_000);
        assert_eq!(u.wave.len(), 400);
        assert!(u.wave[..99].iter().all(|w| *w == 0) && u.wave[101..299].iter().all(|w| *w > 140) && u.wave[301..].iter().all(|w| *w == 0));
        assert_eq!(u.part(0.25, 0.75).unwrap(), tone[12_000..36_000]);
        assert_eq!(u.part(1.9, 99.0).unwrap().len(), 4_800);
        assert_eq!(decode_sound(&wav, None).unwrap(), tone);
        assert_eq!(decode_sound(&wav, Some(0.5)).unwrap().len(), 24_000);
        let file = u.file.clone();
        assert!(file.exists());
        drop(u);
        assert!(!file.exists());
        std::fs::write(dir.join("not-sound.mp3"), b"hello").unwrap();
        assert!(unpack_sound(&dir.join("not-sound.mp3")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decoders_never_wait_for_reordering_and_have_a_plain_fallback() {
        let o = super::decoder_order(&["nvh264dec", "avdec_h264"]);
        assert_eq!(o, ["nvh264dec compliance=normal max-display-delay=0", "nvh264dec", "avdec_h264"]);
        assert_eq!(super::decoder_order(&["vah264dec"]), ["vah264dec compliance=normal", "vah264dec"]);
        assert_eq!(super::decoder_order(&[]), ["avdec_h264"]);
    }

    #[test]
    fn cut_edges_are_softened() {
        let mut p = vec![10_000i16; 1000];
        soften_edges(&mut p, true, false);
        assert!(p[0] == 0 && p[500] == 10_000 && p[999] == 10_000);
        soften_edges(&mut p, false, true);
        assert_eq!(p[999], 0);
        soften_edges(&mut [], true, true);
    }

    #[test]
    fn filler_and_delimiters_make_no_extra_pictures() {
        let mut stream = Vec::new();
        for k in [9, 7, 8, 5] {
            stream.extend(nal(k, 20));
        }
        for i in 0..10 {
            stream.extend(nal(9, 2));
            stream.extend(nal(1, 50));
            if i % 2 == 0 {
                stream.extend(nal(12, 300));
            }
        }
        stream.extend(nal(9, 2)); // the next picture's start ends the last one
        let mut pictures = Vec::new();
        let mut c = NalChunker::default();
        for piece in stream.chunks(37) {
            c.feed(piece, &mut |key, data| pictures.push((key, data)));
        }
        assert_eq!(pictures.len(), 11, "one per slice");
        assert!(pictures[0].0, "settings + key slice is a key picture");
        assert!(pictures[1..].iter().all(|(key, _)| !key));
        assert!(pictures.iter().all(|(_, d)| !d.windows(4).any(|w| w == [0, 0, 1, 12])), "no filler sent");
        assert!(pictures[1].1.starts_with(&[0, 0, 1, 9]), "delimiter travels with its picture");
    }
}

#[cfg(test)]
mod desktop_tests {
    use std::time::Duration;

    /// Needs a desktop. Each share runs in a thread of its own, as here; all after the first got
    /// no answer when each also had its own runtime.
    #[test]
    #[ignore]
    fn the_desktop_answers_every_share() {
        for n in 1..=4 {
            let r = std::thread::spawn(|| {
                crate::client::desk().unwrap().block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        let p = ashpd::desktop::screencast::Screencast::new().await.map_err(|e| e.to_string())?;
                        let s = p.create_session(Default::default()).await.map_err(|e| e.to_string())?;
                        s.close().await.map_err(|e| e.to_string())
                    })
                    .await
                })
            })
            .join()
            .unwrap();
            assert_eq!(r, Ok(Ok(())), "share {n}");
        }
    }
}
