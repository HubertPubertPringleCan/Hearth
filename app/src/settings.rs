//! Remembered choices: account, profile, saved and hosted servers, stream quality, voice,
//! volumes and notifications.
//!
//! What belongs to you rather than to this computer (soundboard, emojis, private chats, profile,
//! sound and stream settings) is kept in a folder of its account: `accounts/<id>`. Another account
//! on this computer has its own, and no server has any part in it.

use crate::cues::Cue;
use crate::media::Quality;
use crate::proto::{new_account_number, Profile};
use crate::server::ServerConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedServer {
    pub label: String,
    pub addr: String,
    pub password: String,
    /// The server's picture (see `pictures`), as last seen.
    #[serde(default)]
    pub icon: Option<String>,
}

/// How to get into a server that asks for keys (see `door`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Door {
    /// The server's public key. Nothing else is ever accepted at this server's addresses.
    pub key: String,
    /// The one-time pass of its code, until it worked.
    pub pass: Option<String>,
    /// More places it may be reached at, as told by the server itself.
    pub addrs: Vec<String>,
}

/// A soundboard sound: its name and its file in the sounds folder.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SoundClip {
    pub name: String,
    /// The file that's played: the sound as added, or the cropped part of it.
    pub file: String,
    /// When cropped: the sound as added, kept so the crop can be changed later.
    #[serde(default)]
    pub source: Option<String>,
    /// The part of the original that's used, in seconds (`end` None: to the end).
    #[serde(default)]
    pub start: f64,
    /// Sounds added before 1.0.5 have no `end`: they always stopped after 30 seconds, and
    /// still do until their crop is changed.
    #[serde(default = "old_sound_limit")]
    pub end: Option<f64>,
}

fn old_sound_limit() -> Option<f64> {
    Some(30.0)
}

impl SoundClip {
    /// Seconds after which playing `file` stops (only sounds from before cropping have this).
    pub fn limit(&self) -> Option<f32> {
        if self.source.is_some() {
            None
        } else {
            self.end.map(|e| e as f32)
        }
    }
}

/// Upscaler levels: the name, and how much of the size it's shown at the upscaler makes (the rest
/// is plain stretching). Measured with `--picture-check`: larger than shown costs two to four times
/// as much and comes no closer to the original.
pub const QUALITIES: [(&str, f32); 3] = [("Performance", 0.6), ("Balanced", 0.8), ("Quality", 1.0)];
/// `Tune::quality` for a size set by hand.
pub const OWN_SIZE: u8 = QUALITIES.len() as u8;

/// How watched streams are improved on this computer.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Tune {
    pub upscale: bool,
    /// Index into `QUALITIES`; past its end: to `scale` times what's received.
    pub quality: u8,
    pub scale: f32,
    /// 0 to 1.
    pub sharpness: f32,
    /// Frame generation: pictures made between the real ones.
    pub frames: bool,
    /// Pictures shown for each real one; 0: as many as the screen can show.
    pub times: u8,
    /// Size of the pieces whose motion is followed: 4 pixels, doubled this many times.
    pub blocks: u8,
    /// Where the two pictures don't agree: 0 takes one of them, 1 always mixes.
    pub blend: f32,
    /// Leave still text and gauges alone while things move behind them.
    pub keep_still: bool,
}

impl Default for Tune {
    fn default() -> Self {
        Tune { upscale: false, quality: 2, scale: 2.0, sharpness: 0.75, frames: false, times: 0, blocks: 1, blend: 0.5, keep_still: true }
    }
}

impl Tune {
    /// Within what the graphics programs take, whatever a settings file says.
    pub fn clean(self) -> Tune {
        let num = |v: f32, lo: f32, hi: f32, or: f32| if v.is_finite() { v.clamp(lo, hi) } else { or };
        Tune {
            quality: self.quality.min(OWN_SIZE),
            scale: num(self.scale, 1.0, 4.0, 2.0),
            sharpness: num(self.sharpness, 0.0, 1.0, 0.75),
            times: if self.times == 0 { 0 } else { self.times.clamp(2, 6) },
            blocks: self.blocks.min(3),
            blend: num(self.blend, 0.0, 1.0, 0.5),
            ..self
        }
    }
}

/// Noise suppression for your microphone.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Noise {
    pub on: bool,
    /// How much of the noise goes, 0 to 1.
    pub amount: f32,
    /// How sure it must be that it's speech before anything is sent (0: always sent).
    pub voice: f32,
}

impl Default for Noise {
    fn default() -> Self {
        Noise { on: true, amount: 0.9, voice: 0.0 }
    }
}

/// What plays for one of Hearth's sounds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub enum CueSound {
    #[default]
    Own,
    /// Another one of Hearth's.
    Other(Cue),
    /// A file in the sounds folder, and what to call it.
    File { file: String, name: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CueChoice {
    pub volume: f32,
    pub sound: CueSound,
}

impl Default for CueChoice {
    fn default() -> Self {
        CueChoice { volume: 1.0, sound: CueSound::Own }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NotifyMode {
    #[default]
    All,
    Mentions,
    Off,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// Account number: 16 digits, the only thing that identifies you.
    pub account: String,
    pub device: String,
    pub profile: Profile,
    pub saved: Vec<SavedServer>,
    /// Servers that ask for keys, by their address in `saved`.
    pub doors: HashMap<String, Door>,
    pub quality: Quality,
    pub share_sound: bool,
    pub remember_screen: bool,
    pub show_preview: bool,
    /// Noise gate in dBFS: sound quieter than this isn't sent.
    pub gate_db: f32,
    pub noise: Noise,
    pub camera: crate::camera::CameraSettings,
    pub out_volume: f32,
    /// Per-person voice volume, by account (or name).
    pub voice_volumes: HashMap<String, f32>,
    /// Per-person stream sound volume.
    pub stream_volumes: HashMap<String, f32>,
    pub notify: NotifyMode,
    pub notify_sound: bool,
    /// Hearth's own sounds for calls, streams and muting (1.0 = 100 %).
    pub cues: bool,
    pub cue_volume: f32,
    /// Those that were changed: how loud, and what plays instead.
    pub cue_choices: HashMap<Cue, CueChoice>,
    /// How loud the music player starts, in percent, for everyone.
    pub music_volume: u8,
    /// Closing the window hides Hearth in the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Width of the server's channel list, as last dragged.
    pub sidebar_width: f32,
    /// The channel list is folded to a narrow strip of icons.
    pub sidebar_collapsed: bool,
    /// Watching streams: how they're upscaled, and the pictures made in between.
    pub stream: Tune,
    /// Your own custom emojis and stickers, and the standard emojis used last.
    pub emojis: Vec<crate::proto::CustomEmoji>,
    pub recent_emojis: Vec<String>,
    /// How the app itself looks (a name in `ui::skins`), and another accent colour for it.
    pub app_skin: String,
    pub app_accent: Option<[u8; 3]>,
    /// The Classic look as it was changed.
    pub classic: crate::ui::classic::Classic,
    /// Classic looks saved under a name.
    pub classic_saved: Vec<crate::ui::classic::Saved>,
    /// Backgrounds may move, and servers may have a look of their own.
    pub show_effects: bool,
    pub show_themes: bool,
    /// The small bar Hearth becomes while you play.
    pub game: crate::ui::game::GameMode,
    /// Stay connected to every saved server, so going from one to another takes no time.
    pub stay_connected: bool,
    /// The setup guide on the home screen is unfolded.
    pub guide_open: bool,
    /// What the test person streams.
    pub test_video: crate::testbot::TestVideo,
    /// Soundboard sounds, in order.
    pub sounds: Vec<SoundClip>,
    /// Soundboard volume, 1.0 = 100 %.
    pub sound_volume: f32,
    /// Hosted servers were set to start with the computer (done once, version 1.0.1).
    pub autostart_set_up: bool,
    /// The setup page was finished or skipped, or turned out not to be needed.
    pub setup_done: bool,
    /// Look for new versions and download them by themselves.
    pub auto_update: bool,
    pub restore_token: Option<String>,
    /// Optional open-source coordination server (Headscale) for the private network.
    pub tailnet_login_server: String,
    /// Tailscale access token, used only to make invite links (kept in this private file).
    pub tailnet_api_token: String,
    /// Servers hosted on this computer.
    pub hosted: Vec<ServerConfig>,
    // Older settings files kept one hosted server here.
    #[serde(skip_serializing)]
    pub host: Option<ServerConfig>,
    /// Account numbers used on this computer before, to get back to their things.
    pub past_accounts: Vec<String>,
    #[serde(skip_serializing)]
    pub name: Option<String>,
    // Up to 1.0.6 these two were only on or off.
    #[serde(skip_serializing)]
    pub stream_sharpen: Option<bool>,
    #[serde(skip_serializing)]
    pub stream_smooth: Option<bool>,
}

pub const SIDEBAR_DEFAULT: f32 = 260.0;

fn default_name() -> String {
    let user = std::env::var("USER").unwrap_or_default();
    let mut name: String = user.chars().take(1).flat_map(|c| c.to_uppercase()).collect();
    name.extend(user.chars().skip(1));
    if name.is_empty() {
        "Me".into()
    } else {
        name
    }
}

fn default_device() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "My computer".into())
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            account: String::new(),
            device: default_device(),
            profile: Profile { name: default_name(), ..Default::default() },
            saved: Vec::new(),
            doors: HashMap::new(),
            quality: Quality::default(),
            share_sound: true,
            remember_screen: false,
            show_preview: false,
            gate_db: -50.0,
            noise: Noise::default(),
            camera: Default::default(),
            out_volume: 1.0,
            voice_volumes: HashMap::new(),
            stream_volumes: HashMap::new(),
            notify: NotifyMode::All,
            notify_sound: true,
            cues: true,
            cue_volume: 1.0,
            cue_choices: HashMap::new(),
            music_volume: 50,
            close_to_tray: true,
            sidebar_width: SIDEBAR_DEFAULT,
            sidebar_collapsed: false,
            stream: Tune::default(),
            emojis: Vec::new(),
            recent_emojis: Vec::new(),
            app_skin: crate::ui::SKIN_DEFAULT.into(),
            app_accent: None,
            classic: Default::default(),
            classic_saved: vec![],
            show_effects: true,
            show_themes: true,
            game: Default::default(),
            stay_connected: true,
            guide_open: false,
            test_video: Default::default(),
            sounds: Vec::new(),
            sound_volume: 0.8,
            autostart_set_up: false,
            setup_done: false,
            auto_update: true,
            restore_token: None,
            tailnet_login_server: String::new(),
            tailnet_api_token: String::new(),
            hosted: Vec::new(),
            host: None,
            past_accounts: Vec::new(),
            name: None,
            stream_sharpen: None,
            stream_smooth: None,
        }
    }
}

/// The settings folder, found the way the original launcher finds its own (function 0x1503a):
/// `$XDG_CONFIG_HOME` when set, otherwise `$HOME/.config`.
pub fn config_base() -> Result<PathBuf, String> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(x));
    }
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(h).join(".config"));
    }
    Err("neither HOME nor XDG_CONFIG_HOME is set".into())
}

pub fn config_dir() -> PathBuf {
    config_base().unwrap_or_else(|_| PathBuf::from(".")).join("hearth")
}

/// Append a line to the app's log, like the launcher's `updater_launcher.log` (0x1503a).
pub fn log_line(text: &str) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o666)
        .open(dir.join("hearth_launcher.log"))
    {
        let _ = writeln!(f, "[{}] {text}", crate::proto::now_secs());
    }
}

fn path() -> PathBuf {
    config_dir().join("settings.json")
}

/// The settings that go with the account.
const PERSONAL: [&str; 29] = [
    "camera", "noise", "profile", "quality", "share_sound", "remember_screen", "show_preview", "gate_db", "out_volume", "voice_volumes", "stream_volumes", "stream", "notify",
    "notify_sound", "cues", "cue_volume", "cue_choices", "music_volume", "emojis", "recent_emojis", "app_skin", "app_accent", "classic", "classic_saved", "show_effects", "show_themes", "game", "sounds", "sound_volume",
];
/// Folders that go with the account.
const FOLDERS: [&str; 2] = ["sounds", "dm"];

/// The folder of the account in use.
static FOLDER: RwLock<Option<PathBuf>> = RwLock::new(None);

/// An account's folder. Its name doesn't give the number away at a glance.
fn folder_of(account: &str) -> PathBuf {
    config_dir().join("accounts").join(&crate::pictures::id_of(format!("hearth account {account}").as_bytes())[..16])
}

/// Where the account in use keeps its soundboard and private chats.
pub fn account_dir() -> PathBuf {
    FOLDER.read().unwrap().clone().unwrap_or_else(config_dir)
}

fn private_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

/// Move everything in `from` to `to`, except what's there already (nothing is ever replaced).
fn move_into(from: &Path, to: &Path) {
    if !from.is_dir() || std::fs::rename(from, to).is_ok() {
        return;
    }
    let _ = std::fs::create_dir_all(to);
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let target = to.join(e.file_name());
        if !target.exists() {
            let _ = std::fs::rename(e.path(), target);
        }
    }
    let _ = std::fs::remove_dir(from); // only when it's empty
}

/// Write a file only you can read. The old one stays until the new one is complete, so quitting or
/// a power cut in the middle never leaves half a file.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let _ = std::fs::remove_file(&part);
    let mut f = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&part)?;
    f.write_all(text.as_bytes())?;
    f.sync_data()?;
    std::fs::rename(&part, path)
}

impl Settings {
    pub fn load() -> Self {
        let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Settings>(&t).ok());
        let copy = path().with_extension("backup.json");
        let first_run = !path().exists() && !copy.exists();
        let mut s = match read(&path()) {
            Some(s) => {
                // It's good: keep a copy to fall back to.
                if let Ok(t) = std::fs::read_to_string(path()) {
                    let _ = write_private(&copy, &t);
                }
                s
            }
            None => {
                if path().exists() {
                    let _ = std::fs::rename(path(), config_dir().join(format!("settings-unreadable-{}.json", crate::proto::now_secs())));
                    log_line("the settings couldn't be read; using the last good copy if there is one");
                }
                read(&copy).unwrap_or_default()
            }
        };
        if let Some(old) = s.host.take() {
            if s.hosted.is_empty() {
                s.hosted.push(old);
            }
        }
        if let Some(n) = s.name.take() {
            if !n.is_empty() {
                s.profile.name = n;
            }
        }
        s.stream.upscale |= s.stream_sharpen.take().unwrap_or(false);
        s.stream.frames |= s.stream_smooth.take().unwrap_or(false);
        s.stream = s.stream.clean();
        if s.account.len() < 8 {
            s.account = new_account_number();
        }
        // A first server is offered on first run only: removed servers stay removed.
        if first_run && s.hosted.is_empty() {
            s.hosted.push(ServerConfig::default());
        }
        for h in s.hosted.iter_mut() {
            if h.data_dir.as_os_str().is_empty() {
                h.data_dir = crate::server::default_data_dir();
            }
        }
        s.save();
        s
    }

    /// Use the account's own folder from now on. What older versions kept outside moves in.
    pub fn open_account(&self) {
        let dir = folder_of(&self.account);
        private_dir(&config_dir().join("accounts"));
        private_dir(&dir);
        for f in FOLDERS {
            move_into(&config_dir().join(f), &dir.join(f));
        }
        *FOLDER.write().unwrap() = Some(dir);
        self.save();
    }

    /// Change to another account: its own things if it was used here before. One that's new here
    /// starts with a copy of these settings and sounds (private chats always stay with theirs).
    /// Hearth has to start again after this.
    pub fn switch_account(&mut self, account: String) {
        if account == self.account {
            return;
        }
        self.save();
        let from = account_dir();
        self.past_accounts.retain(|a| *a != account);
        let old = std::mem::replace(&mut self.account, account);
        self.past_accounts.push(old);
        let dir = folder_of(&self.account);
        private_dir(&dir);
        let theirs = std::fs::read_to_string(dir.join("settings.json")).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        match theirs.and_then(|t| self.with_personal(&t)) {
            Some(s) => *self = s,
            None => {
                let _ = std::fs::create_dir_all(dir.join("sounds"));
                for e in std::fs::read_dir(from.join("sounds")).into_iter().flatten().flatten() {
                    let to = dir.join("sounds").join(e.file_name());
                    if !to.exists() && std::fs::hard_link(e.path(), &to).is_err() {
                        let _ = std::fs::copy(e.path(), &to);
                    }
                }
            }
        }
        *FOLDER.write().unwrap() = Some(dir);
        self.save();
    }

    /// These settings with an account's personal ones put in.
    fn with_personal(&self, theirs: &serde_json::Value) -> Option<Settings> {
        let mut all = serde_json::to_value(self).ok()?;
        for k in PERSONAL {
            if let Some(v) = theirs.get(k) {
                all[k] = v.clone();
            }
        }
        serde_json::from_value(all).ok()
    }

    pub fn save(&self) {
        let Ok(all) = serde_json::to_value(self) else { return };
        let _ = std::fs::create_dir_all(config_dir());
        // Only you can read this file: it holds your account number and access token.
        if let Err(e) = serde_json::to_string_pretty(&all).map_err(std::io::Error::other).and_then(|t| write_private(&path(), &t)) {
            log_line(&format!("the settings couldn't be saved: {e}"));
        }
        // The account's own copy.
        if let Some(dir) = FOLDER.read().unwrap().as_ref() {
            let mine: serde_json::Map<String, serde_json::Value> = PERSONAL.iter().filter_map(|k| Some((k.to_string(), all.get(*k)?.clone()))).collect();
            if let Ok(t) = serde_json::to_string_pretty(&mine) {
                let _ = write_private(&dir.join("settings.json"), &t);
            }
        }
    }

    pub fn remember_server(&mut self, label: &str, addr: &str, password: &str) {
        let addr = addr.trim().to_string();
        if let Some(s) = self.saved.iter_mut().find(|s| s.addr == addr) {
            s.label = label.to_string();
            s.password = password.to_string();
        } else {
            self.saved.push(SavedServer { label: label.to_string(), addr, password: password.to_string(), icon: None });
        }
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_settings_exist_and_the_rest_stays_with_the_computer() {
        let all = serde_json::to_value(Settings::default()).unwrap();
        for k in PERSONAL {
            assert!(all.get(k).is_some(), "{k} isn't a setting");
        }
        for k in ["account", "past_accounts", "device", "saved", "doors", "hosted", "tailnet_api_token", "setup_done"] {
            assert!(all.get(k).is_some() && !PERSONAL.contains(&k), "{k}");
        }
        let mut me = Settings { account: "1111222233334444".into(), sound_volume: 0.3, ..Default::default() };
        me.stream.sharpness = 0.2;
        me.cue_choices.insert(Cue::Mute, CueChoice { volume: 0.5, sound: CueSound::Other(Cue::Ring) });
        let theirs = serde_json::to_value(&me).unwrap();
        let other = Settings { account: "9999888877776666".into(), device: "pc".into(), ..Default::default() };
        let got = other.with_personal(&theirs).unwrap();
        assert_eq!((got.account.as_str(), got.device.as_str()), ("9999888877776666", "pc"));
        assert_eq!((got.sound_volume, got.stream.sharpness), (0.3, 0.2));
        assert_eq!(got.cue_choices, me.cue_choices);
    }

    #[test]
    fn moving_in_never_replaces_anything() {
        let d = std::env::temp_dir().join(format!("hearth-movein-{}", std::process::id()));
        let (from, to) = (d.join("sounds"), d.join("accounts/x/sounds"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(from.join("a"), "old a").unwrap();
        move_into(&from, &to);
        assert!(!from.exists());
        assert_eq!(std::fs::read_to_string(to.join("a")).unwrap(), "old a");
        // Again, after an older version made new ones outside.
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("a"), "other a").unwrap();
        std::fs::write(from.join("b"), "b").unwrap();
        move_into(&from, &to);
        assert_eq!(std::fs::read_to_string(to.join("a")).unwrap(), "old a");
        assert_eq!(std::fs::read_to_string(to.join("b")).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(from.join("a")).unwrap(), "other a");
        let f = d.join("s.json");
        write_private(&f, "one").unwrap();
        write_private(&f, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn each_account_keeps_its_own_things() {
        // In a program of its own: the settings folder comes from the environment.
        const FLAG: &str = "HEARTH_ACCOUNT_TEST";
        if std::env::var_os(FLAG).is_none() {
            let d = std::env::temp_dir().join(format!("hearth-accounts-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "settings::tests::each_account_keeps_its_own_things"])
                .env(FLAG, "1")
                .env("XDG_CONFIG_HOME", &d)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&d);
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        let clip = |n: &str| SoundClip { name: n.into(), file: format!("{n}.wav"), source: None, start: 0.0, end: None };
        let old = config_dir();
        // As 1.0.6 left it.
        for f in ["sounds/horn.wav", "dm/key", "dm/abc/messages.jsonl"] {
            std::fs::create_dir_all(old.join(f).parent().unwrap()).unwrap();
            std::fs::write(old.join(f), f).unwrap();
        }
        let ann = Settings { account: "1111222233334444".into(), sounds: vec![clip("horn")], gate_db: -33.0, stream_sharpen: Some(true), ..Default::default() };
        let mut t = serde_json::to_value(&ann).unwrap();
        t.as_object_mut().unwrap().remove("stream");
        t["stream_sharpen"] = true.into();
        std::fs::write(path(), t.to_string()).unwrap();

        let mut s = Settings::load();
        s.open_account();
        let anns = account_dir();
        assert!(s.stream.upscale && !s.stream.frames);
        assert!(!old.join("sounds").exists() && !old.join("dm").exists());
        for f in ["sounds/horn.wav", "dm/key", "dm/abc/messages.jsonl"] {
            assert_eq!(std::fs::read_to_string(anns.join(f)).unwrap(), f);
        }
        assert!(!anns.to_string_lossy().contains("1111") && !anns.to_string_lossy().contains(' '));

        // A number that's new here: the same sounds and settings to start with, but no chats.
        s.switch_account("9999888877776666".into());
        let bens = account_dir();
        assert!(bens != anns && !bens.join("dm").exists());
        assert_eq!(s.sounds, [clip("horn")]);
        assert_eq!(std::fs::read_to_string(bens.join("sounds/horn.wav")).unwrap(), "sounds/horn.wav");
        std::fs::remove_file(bens.join("sounds/horn.wav")).unwrap();
        s.sounds = vec![clip("bell")];
        s.gate_db = -20.0;
        s.save();

        // Back again, also after closing: everything as it was left.
        s.switch_account("1111222233334444".into());
        assert_eq!((account_dir(), s.gate_db, &s.sounds[..]), (anns.clone(), -33.0, &[clip("horn")][..]));
        assert!(anns.join("sounds/horn.wav").exists());
        assert_eq!(s.past_accounts, ["9999888877776666"]);
        let s2 = Settings::load();
        assert_eq!((s2.account.as_str(), s2.gate_db), ("1111222233334444", -33.0));

        // A broken settings file doesn't cost the account or its things.
        std::fs::write(path(), "{\"account\": \"11").unwrap();
        let s3 = Settings::load();
        assert_eq!((s3.account.as_str(), &s3.sounds[..]), ("1111222233334444", &[clip("horn")][..]));
        let mut s3 = s3;
        s3.switch_account("9999888877776666".into());
        assert_eq!((s3.gate_db, &s3.sounds[..]), (-20.0, &[clip("bell")][..]));
    }

    #[test]
    fn stream_settings_from_older_versions_and_odd_files() {
        let old: Settings = serde_json::from_str(r#"{"stream_sharpen":true,"stream_smooth":true}"#).unwrap();
        assert_eq!((old.stream_sharpen, old.stream_smooth), (Some(true), Some(true)));
        let t = Tune { quality: 77, scale: f32::NAN, sharpness: 9.0, times: 1, blocks: 200, blend: -1.0, ..Default::default() }.clean();
        assert_eq!(t.quality, OWN_SIZE);
        assert_eq!((t.scale, t.sharpness, t.times, t.blocks, t.blend), (2.0, 1.0, 2, 3, 0.0));
    }

    #[test]
    fn sounds_from_before_cropping_keep_their_30_seconds() {
        let old: SoundClip = serde_json::from_str(r#"{"name":"Horn","file":"sound-1-0.mp3"}"#).unwrap();
        assert_eq!(old.limit(), Some(30.0));
        // A new whole sound plays to its end, also after saving and loading.
        let new = SoundClip { name: "Song".into(), file: "a.mp3".into(), source: None, start: 0.0, end: None };
        let back: SoundClip = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!((back.limit(), &back), (None, &new));
        let cropped = SoundClip { source: Some("a.mp3".into()), start: 60.0, end: Some(95.0), ..new };
        assert_eq!(cropped.limit(), None);
    }
}
