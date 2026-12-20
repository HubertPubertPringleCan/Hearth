//! Remembered choices: account, profile, saved and hosted servers, stream quality, voice,
//! volumes and notifications.

use crate::media::Quality;
use crate::proto::{new_account_number, Profile};
use crate::server::ServerConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedServer {
    pub label: String,
    pub addr: String,
    pub password: String,
}

/// A soundboard sound: its name and its file in the sounds folder.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SoundClip {
    pub name: String,
    pub file: String,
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
    pub quality: Quality,
    pub share_sound: bool,
    pub remember_screen: bool,
    pub show_preview: bool,
    /// Noise gate in dBFS: sound quieter than this isn't sent.
    pub gate_db: f32,
    pub out_volume: f32,
    /// Per-person voice volume, by account (or name).
    pub voice_volumes: HashMap<String, f32>,
    /// Per-person stream sound volume.
    pub stream_volumes: HashMap<String, f32>,
    pub notify: NotifyMode,
    pub notify_sound: bool,
    /// Closing the window hides Hearth in the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Width of the server's channel list, as last dragged.
    pub sidebar_width: f32,
    /// Soundboard sounds, in order.
    pub sounds: Vec<SoundClip>,
    /// Soundboard volume, 1.0 = 100 %.
    pub sound_volume: f32,
    /// Hosted servers were set to start with the computer (done once, version 1.0.1).
    pub autostart_set_up: bool,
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
    #[serde(skip_serializing)]
    pub name: Option<String>,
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
            quality: Quality::default(),
            share_sound: true,
            remember_screen: false,
            show_preview: false,
            gate_db: -50.0,
            out_volume: 1.0,
            voice_volumes: HashMap::new(),
            stream_volumes: HashMap::new(),
            notify: NotifyMode::All,
            notify_sound: true,
            close_to_tray: true,
            sidebar_width: SIDEBAR_DEFAULT,
            sounds: Vec::new(),
            sound_volume: 0.8,
            autostart_set_up: false,
            auto_update: true,
            restore_token: None,
            tailnet_login_server: String::new(),
            tailnet_api_token: String::new(),
            hosted: Vec::new(),
            host: None,
            name: None,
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

impl Settings {
    pub fn load() -> Self {
        let first_run = !path().exists();
        let mut s: Settings = std::fs::read_to_string(path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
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

    pub fn save(&self) {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(t) = serde_json::to_string_pretty(self) {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            // Only you can read this file: it holds your account number and access token.
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&p) {
                let _ = f.write_all(t.as_bytes());
            }
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }

    pub fn remember_server(&mut self, label: &str, addr: &str, password: &str) {
        let addr = addr.trim().to_string();
        if let Some(s) = self.saved.iter_mut().find(|s| s.addr == addr) {
            s.label = label.to_string();
            s.password = password.to_string();
        } else {
            self.saved.push(SavedServer { label: label.to_string(), addr, password: password.to_string() });
        }
        self.save();
    }
}
