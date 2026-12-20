//! The window: home (host or join), and a server view with channels, chat, calls and the
//! stream stage, plus profile, audio, notification and server settings.

mod drafts;
mod home;
mod meshui;
mod network;
mod server;
mod soundboard;
mod updates;
mod video;
mod windows;

use crate::audio::{AudioEngine, AudioTest, VoiceSettings};
use crate::client::{Client, ConnStatus};
use crate::hosting;
use crate::media::{self, Quality, ShareHandle, SharePhase, VideoDecoder};
use crate::proto::*;
use crate::server::ServerStatus;
use crate::settings::{NotifyMode, Settings};
use egui::{vec2, Align2, Color32, ColorImage, CornerRadius, FontId, Frame, Margin, RichText, Sense, Stroke, TextureHandle, TextureOptions, Ui};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const C_RAIL: Color32 = Color32::from_rgb(0x14, 0x15, 0x18);
pub const C_SIDE: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x21);
pub const C_MAIN: Color32 = Color32::from_rgb(0x24, 0x26, 0x2b);
pub const C_CARD: Color32 = Color32::from_rgb(0x2c, 0x2e, 0x34);
pub const C_INPUT: Color32 = Color32::from_rgb(0x32, 0x34, 0x3b);
pub const C_HOVER: Color32 = Color32::from_rgb(0x38, 0x3a, 0x42);
pub const C_TEXT: Color32 = Color32::from_rgb(0xea, 0xe7, 0xe2);
pub const C_MUTED: Color32 = Color32::from_rgb(0x9b, 0x9c, 0xa3);
pub const C_ACCENT: Color32 = Color32::from_rgb(0xf0, 0x8a, 0x3c);
pub const C_ACCENT_DARK: Color32 = Color32::from_rgb(0x5c, 0x37, 0x1c);
pub const C_LIVE: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
pub const C_GREEN: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x6e);
pub const C_GO: Color32 = Color32::from_rgb(0x2d, 0x8a, 0x4e);

const AVATAR_COLORS: [Color32; 8] = [
    Color32::from_rgb(0xe0, 0x7a, 0x3f),
    Color32::from_rgb(0x4f, 0x9d, 0xde),
    Color32::from_rgb(0x5c, 0xb8, 0x7a),
    Color32::from_rgb(0xc4, 0x6f, 0xc9),
    Color32::from_rgb(0xd9, 0xb2, 0x3d),
    Color32::from_rgb(0x4d, 0xb6, 0xb0),
    Color32::from_rgb(0xd6, 0x5c, 0x6c),
    Color32::from_rgb(0x8a, 0x86, 0xe0),
];

fn hash_color(name: &str) -> Color32 {
    let h = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    AVATAR_COLORS[(h as usize) % AVATAR_COLORS.len()]
}

pub fn profile_color(p: &Profile) -> Color32 {
    match p.color {
        Some([r, g, b]) => Color32::from_rgb(r, g, b),
        None => hash_color(&p.name),
    }
}

pub fn name_color(name: &str) -> Color32 {
    hash_color(name)
}

pub fn setup_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = C_MAIN;
    v.window_fill = C_CARD;
    v.window_stroke = Stroke::new(1.0, Color32::from_rgb(0x3a, 0x3c, 0x44));
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = C_INPUT;
    v.faint_bg_color = C_CARD;
    v.hyperlink_color = C_ACCENT;
    v.selection.bg_fill = C_ACCENT_DARK;
    v.selection.stroke = Stroke::new(1.0, C_ACCENT);
    v.override_text_color = Some(C_TEXT);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(6);
    }
    v.widgets.inactive.weak_bg_fill = C_INPUT;
    v.widgets.inactive.bg_fill = C_INPUT;
    v.widgets.hovered.weak_bg_fill = C_HOVER;
    v.widgets.hovered.bg_fill = C_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x55, 0x57, 0x60));
    v.widgets.active.weak_bg_fill = C_ACCENT_DARK;
    v.widgets.active.bg_fill = C_ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x34, 0x36, 0x3d));
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
    });
}

pub fn local_time(unix: u64) -> String {
    let t = unix as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    let today = {
        let now = now_secs() as libc::time_t;
        let mut n: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&now, &mut n) };
        n.tm_yday == tm.tm_yday && n.tm_year == tm.tm_year
    };
    if today {
        format!("Today at {:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else {
        format!("{:02}/{:02}/{} {:02}:{:02}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year + 1900, tm.tm_hour, tm.tm_min)
    }
}

pub fn initials(name: &str) -> String {
    let mut s: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    if s.is_empty() {
        s = "?".into();
    }
    s.to_uppercase()
}

/// The app's mark: a small stylised flame.
pub fn logo(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let p = ui.painter();
    let bg = if resp.hovered() { C_ACCENT } else { C_CARD };
    p.rect_filled(rect, CornerRadius::same((size * 0.3) as u8), bg);
    let c = rect.center();
    let s = size * 0.32;
    let flame = |scale: f32, color: Color32| {
        let pts = vec![
            c + vec2(0.0, -1.15 * s * scale),
            c + vec2(0.55 * s * scale, -0.1 * s * scale),
            c + vec2(0.62 * s * scale, 0.45 * s * scale),
            c + vec2(0.0, 0.95 * s * scale),
            c + vec2(-0.62 * s * scale, 0.45 * s * scale),
            c + vec2(-0.55 * s * scale, -0.1 * s * scale),
        ];
        egui::Shape::convex_polygon(pts, color, Stroke::NONE)
    };
    let outer = if resp.hovered() { Color32::WHITE } else { C_ACCENT };
    p.add(flame(1.0, outer));
    p.add(flame(0.5, if resp.hovered() { C_ACCENT } else { Color32::from_rgb(0xff, 0xd2, 0x7a) }));
    resp
}

pub fn pill(ui: &mut Ui, text: &str, fill: Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.5), Color32::WHITE);
    let size = galley.size() + vec2(10.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
    resp
}

/// A coloured status dot followed by a label.
pub fn dot_label(ui: &mut Ui, text: RichText, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
    ui.label(text);
}

/// A red warning triangle with an exclamation mark, `size` pixels tall.
pub fn warning_sign(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size * 1.1, size), Sense::hover());
    let p = ui.painter();
    let (top, left, right) = (
        egui::pos2(rect.center().x, rect.top() + 1.0),
        egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0),
        egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );
    p.add(egui::Shape::convex_polygon(vec![top, right, left], C_LIVE, Stroke::new(2.0, Color32::from_rgb(0xff, 0x7a, 0x7e))));
    let c = egui::pos2(rect.center().x, rect.top() + size * 0.62);
    p.text(c, Align2::CENTER_CENTER, "!", FontId::proportional(size * 0.62), Color32::WHITE);
    resp
}

pub fn accent_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(Color32::WHITE).strong())
        .fill(C_ACCENT)
        .corner_radius(CornerRadius::same(6))
}

pub fn colored_button(text: impl Into<String>, fill: Color32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(Color32::WHITE)).fill(fill)
}

pub fn section_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(C_MUTED).strong());
}

pub fn card_frame() -> Frame {
    Frame::new().fill(C_CARD).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(20))
}

/// Decode a profile picture (base64 PNG).
fn decode_avatar(b64: &str) -> Option<ColorImage> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw()))
}

/// Make a square 96 px profile picture from any image file.
pub fn make_avatar(path: &std::path::Path) -> Result<String, String> {
    use base64::Engine;
    let img = image::open(path).map_err(|e| e.to_string())?;
    let s = img.width().min(img.height());
    let img = img.crop_imm((img.width() - s) / 2, (img.height() - s) / 2, s, s).resize_exact(96, 96, image::imageops::FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(out.into_inner()))
}

/// Show a desktop notification (through the desktop's notification service).
fn desktop_notify(title: String, body: String) {
    std::thread::spawn(move || {
        use ashpd::desktop::notification::{Notification, NotificationProxy};
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(async {
            if let Ok(p) = NotificationProxy::new().await {
                let _ = p.add_notification("hearth-message", Notification::new(&title).body(body.as_str())).await;
            }
        });
    });
}

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum MainView {
    Text,
    Call(u32),
    Stage,
}

#[derive(PartialEq, Clone, Copy)]
pub enum SettingsTab {
    Profile,
    Account,
    Audio,
    Soundboard,
    Notifications,
    Streaming,
    Updates,
}

struct Toast {
    text: String,
    at: Instant,
}

/// Editing state of the server settings window.
#[derive(Default)]
struct ServerDraft {
    name: String,
    max_upload_mb: u64,
    password: String,
    clear_password: bool,
    new_channel: String,
    new_voice: bool,
    renames: HashMap<u32, String>,
}

pub struct HearthApp {
    settings: Settings,
    client: Option<Client>,
    // Home
    join_addr: String,
    /// The server code (invite) typed in Join a server.
    join_code: String,
    join_password: String,
    host_status: Vec<Option<ServerStatus>>,
    host_checked: Instant,
    host_error: Option<String>,
    host_edit: Option<(usize, crate::server::ServerConfig, bool)>,
    // Server view
    view: MainView,
    composer: String,
    focus_stream: Option<u32>,
    theater: bool,
    watching: BTreeSet<u32>,
    decoder_attempts: HashMap<u32, usize>,
    thumbs: HashMap<u64, TextureHandle>,
    fulls: HashMap<u64, TextureHandle>,
    /// Draws streams on the graphics card.
    video: video::VideoRenderer,
    avatar_tex: HashMap<u64, Option<TextureHandle>>,
    image_viewer: Option<u64>,
    share: Option<ShareHandle>,
    show_golive: bool,
    draft: Quality,
    my_call: Option<u32>,
    muted: bool,
    deafened: bool,
    picking: Option<(Receiver<Result<Vec<PathBuf>, String>>, u32)>,
    /// Files waiting in each channel's message box.
    drafts: HashMap<u32, Vec<drafts::DraftFile>>,
    /// The channel list was resized and the new width isn't saved yet.
    sidebar_dirty: bool,
    /// Soundboard sounds, decoded (by file name).
    sounds: HashMap<String, Arc<std::sync::Mutex<soundboard::SoundLoad>>>,
    picking_sounds: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    /// Sounds just added, until they're known to play (file, name it was added as).
    new_sounds: Vec<(String, String)>,
    /// Test hook: play soundboard sound I on frame F.
    test_play: Option<(u32, usize)>,
    /// A soundboard sound pressed while still loading: played once ready.
    pending_sound: Option<crate::settings::SoundClip>,
    /// Which soundboard menu is open (true: the call screen's labelled button).
    board_open: Option<bool>,
    update: Arc<std::sync::Mutex<updates::UpdateState>>,
    update_checked: Option<Instant>,
    started: Instant,
    /// "Later" was pressed on the update bar.
    update_dismissed: bool,
    /// A sound being listened to in Settings, and its file.
    sound_preview: Option<(std::process::Child, String)>,
    picking_avatar: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    /// This window's handles (refreshed every frame), so desktop pickers open on top of it.
    window_handles: Option<(raw_window_handle::RawWindowHandle, raw_window_handle::RawDisplayHandle)>,
    member_popup: Option<u32>,
    toasts: Vec<Toast>,
    upload_progress: f32,
    // Settings windows
    show_settings: bool,
    settings_tab: SettingsTab,
    profile_draft: Profile,
    account_input: String,
    show_account: bool,
    audio_test: Option<AudioTest>,
    audio_test_error: Option<String>,
    server_draft: Option<ServerDraft>,
    // Screenshot mode
    screenshot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    /// Test hook: watch every stream automatically.
    auto_watch: bool,
    pending_join_call: bool,
    /// A pretend member for trying calls and streams alone.
    test_person: Option<crate::testbot::TestPerson>,
    /// Result of "Test connection" on the Join card.
    probe: Option<Arc<std::sync::Mutex<Option<Result<String, String>>>>>,
    /// Which hosted server shows its phone QR codes.
    show_qr: Option<usize>,
    /// Result of the screen-sharing test.
    screen_test: Option<Arc<std::sync::Mutex<Option<Result<String, String>>>>>,
    /// Private network (Tailscale) status, refreshed in the background.
    tailnet: Arc<std::sync::Mutex<Option<crate::tailnet::TailnetStatus>>>,
    tailnet_checked: Option<Instant>,
    /// Result of the last private-network action (connect, secure address).
    tailnet_msg: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// Secure https addresses, by local port.
    serve_urls: Arc<std::sync::Mutex<HashMap<u16, String>>>,
    /// The private network window.
    show_network: bool,
    /// Sign-in progress text (the page to finish on).
    net_progress: Arc<std::sync::Mutex<Option<String>>>,
    net_busy: Arc<std::sync::atomic::AtomicBool>,
    /// Hearth servers found on the private network.
    found_servers: Arc<std::sync::Mutex<Option<Vec<crate::tailnet::FoundServer>>>>,
    searching: Arc<std::sync::atomic::AtomicBool>,
    /// Accounts this computer has signed in to.
    net_accounts: Arc<std::sync::Mutex<Vec<(String, String, bool)>>>,
    invite_link: Arc<std::sync::Mutex<Option<String>>>,
    friend_link: String,
    /// A hosted server waiting for "remove?" confirmation: (index, also delete its data).
    host_remove: Option<(usize, bool)>,
    /// Hearth hosts running on this computer (to find ones not in the list).
    running_hosts: Arc<std::sync::Mutex<Vec<crate::hosting::RunningHost>>>,
    running_checked: Option<Instant>,
    /// The built-in Hearth network.
    mesh: Arc<std::sync::Mutex<Option<crate::mesh::MeshStatus>>>,
    mesh_checked: Option<Instant>,
    mesh_progress: Arc<std::sync::Mutex<Option<String>>>,
    mesh_msg: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    mesh_busy: Arc<std::sync::atomic::AtomicBool>,
    /// The invite window: (server index, code or error once made).
    invite: Option<(usize, Arc<std::sync::Mutex<Option<Result<String, String>>>>)>,
    invite_include_password: bool,
    /// A friend's invite being accepted: the address (and password) to join when ready.
    pending_join: Arc<std::sync::Mutex<Option<Result<(String, String, String), String>>>>,
    /// The connection doctor's findings.
    diagnosis: Arc<std::sync::Mutex<Option<crate::tailnet::Diagnosis>>>,
    diagnosing: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the internet is reachable (None until the first check).
    online: Arc<std::sync::Mutex<Option<bool>>>,
    online_checked: Option<Instant>,
    online_checking: Arc<std::sync::atomic::AtomicBool>,
    /// "Use Hearth offline anyway" was pressed: stop greying out the home screen until back online.
    offline_dismissed: bool,
}

/// Draw a QR code for `text`, `size` pixels wide.
pub fn qr_code(ui: &mut Ui, text: &str, size: f32) {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else { return };
    let n = code.width();
    let colors = code.to_colors();
    let quiet = 2.0;
    let cell = size / (n as f32 + quiet * 2.0);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), Color32::WHITE);
    for y in 0..n {
        for x in 0..n {
            if colors[y * n + x] == qrcode::Color::Dark {
                let min = rect.min + vec2((x as f32 + quiet) * cell, (y as f32 + quiet) * cell);
                p.rect_filled(egui::Rect::from_min_size(min, vec2(cell + 0.5, cell + 0.5)), CornerRadius::ZERO, Color32::BLACK);
            }
        }
    }
}

impl HearthApp {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>, connect: Option<String>) -> Self {
        setup_style(&cc.egui_ctx);
        let mut settings = Settings::load();
        let _ = media::capabilities(); // start checking encoders in the background
        std::thread::spawn(drafts::clear_old_pastes);
        if screenshot.is_none() && std::env::var_os("HEARTH_NO_AUTOSTART_UPKEEP").is_none() {
            let (hosted, first) = (settings.hosted.clone(), !settings.autostart_set_up);
            std::thread::spawn(move || hosting::upkeep_autostart(&hosted, first));
            if first {
                settings.autostart_set_up = true;
                settings.save();
            }
        }
        if screenshot.is_none() {
            crate::tray::start(&cc.egui_ctx);
        }
        let join_addr = settings.saved.last().map(|s| s.addr.clone()).unwrap_or_default();
        let draft = settings.quality.clone();
        let host_status = settings.hosted.iter().map(hosting::status).collect();
        let profile_draft = settings.profile.clone();
        let mut app = HearthApp {
            host_status,
            profile_draft,
            settings,
            client: None,
            join_addr,
            join_code: String::new(),
            join_password: String::new(),
            host_checked: Instant::now(),
            host_error: None,
            host_edit: None,
            view: MainView::Text,
            composer: String::new(),
            focus_stream: None,
            theater: false,
            watching: BTreeSet::new(),
            decoder_attempts: HashMap::new(),
            thumbs: HashMap::new(),
            fulls: HashMap::new(),
            video: video::VideoRenderer::default(),
            avatar_tex: HashMap::new(),
            image_viewer: None,
            share: None,
            show_golive: false,
            draft,
            my_call: None,
            muted: false,
            deafened: false,
            picking: None,
            drafts: HashMap::new(),
            sidebar_dirty: false,
            sounds: HashMap::new(),
            picking_sounds: None,
            new_sounds: Vec::new(),
            test_play: None,
            pending_sound: None,
            board_open: None,
            update: Arc::new(std::sync::Mutex::new(updates::UpdateState::Idle)),
            update_checked: None,
            started: Instant::now(),
            update_dismissed: false,
            sound_preview: None,
            picking_avatar: None,
            window_handles: None,
            member_popup: None,
            toasts: Vec::new(),
            upload_progress: 0.0,
            show_settings: false,
            settings_tab: SettingsTab::Profile,
            account_input: String::new(),
            show_account: false,
            audio_test: None,
            audio_test_error: None,
            server_draft: None,
            screenshot,
            frames: 0,
            shot_requested: false,
            auto_watch: std::env::var("HEARTH_AUTOWATCH").is_ok(),
            pending_join_call: false,
            test_person: None,
            probe: None,
            show_qr: None,
            screen_test: None,
            tailnet: Arc::new(std::sync::Mutex::new(None)),
            tailnet_checked: None,
            tailnet_msg: Arc::new(std::sync::Mutex::new(None)),
            serve_urls: Arc::new(std::sync::Mutex::new(HashMap::new())),
            show_network: false,
            net_progress: Arc::new(std::sync::Mutex::new(None)),
            net_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            found_servers: Arc::new(std::sync::Mutex::new(None)),
            searching: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            net_accounts: Arc::new(std::sync::Mutex::new(Vec::new())),
            invite_link: Arc::new(std::sync::Mutex::new(None)),
            friend_link: String::new(),
            host_remove: None,
            running_hosts: Arc::new(std::sync::Mutex::new(Vec::new())),
            running_checked: None,
            mesh: Arc::new(std::sync::Mutex::new(None)),
            mesh_checked: None,
            mesh_progress: Arc::new(std::sync::Mutex::new(None)),
            mesh_msg: Arc::new(std::sync::Mutex::new(None)),
            mesh_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            invite: None,
            invite_include_password: true,
            pending_join: Arc::new(std::sync::Mutex::new(None)),
            diagnosis: Arc::new(std::sync::Mutex::new(None)),
            diagnosing: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            online: Arc::new(std::sync::Mutex::new(None)),
            online_checked: None,
            online_checking: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            offline_dismissed: false,
        };
        if let Some(addr) = connect {
            app.connect(&cc.egui_ctx, addr, String::new());
        }
        // Test hooks for checking windows in pictures.
        match std::env::var("HEARTH_OPEN").as_deref() {
            Ok("golive") => app.show_golive = true,
            Ok("settings") => app.show_settings = true,
            Ok("audio") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Audio;
            }
            Ok("call") => {
                app.pending_join_call = true;
                app.muted = std::env::var_os("HEARTH_TEST_MUTE").is_some();
            }
            Ok("server") => app.server_draft = Some(ServerDraft::default()),
            Ok("network") => app.show_network = true,
            Ok("invite") => app.invite = Some((0, Arc::new(std::sync::Mutex::new(None)))),
            Ok("soundboard") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Soundboard;
            }
            Ok("updates") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Updates;
            }
            _ => {}
        }
        app.preload_sounds(&cc.egui_ctx);
        if app.screenshot.is_some() {
            if let Ok(c) = std::env::var("HEARTH_TEST_CODE") {
                app.join_code = if c == "sample" {
                    crate::mesh::encode_invite(&crate::mesh::Invite { n: "Movie night".into(), a: "100.64.0.5:7777".into(), k: Some("tskey-auth-example".into()), p: None })
                } else {
                    c
                };
            }
            app.test_play = std::env::var("HEARTH_TEST_PLAY_SOUND").ok().and_then(|v| v.split_once(':').and_then(|(f, i)| Some((f.parse().ok()?, i.parse().ok()?))));
            if let Ok(list) = std::env::var("HEARTH_TEST_ADD_SOUNDS") {
                let files = list.split(',').filter(|f| !f.is_empty()).map(PathBuf::from).collect();
                app.add_sounds(&cc.egui_ctx, files);
            }
        }
        app
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), at: Instant::now() });
    }

    fn connect(&mut self, ctx: &egui::Context, addr: String, password: String) {
        self.disconnect();
        if addr.trim().is_empty() {
            self.toast("Type the host's address first.");
            return;
        }
        self.client = Some(Client::connect(
            &addr,
            self.settings.profile.clone(),
            &password,
            &self.settings.account,
            &self.settings.device,
            ctx.clone(),
        ));
        self.join_password = password;
        self.view = MainView::Text;
    }

    fn disconnect(&mut self) {
        if let Some(s) = self.share.take() {
            s.stop();
        }
        if let Some(c) = self.client.take() {
            c.disconnect();
        }
        self.watching.clear();
        self.thumbs.clear();
        self.fulls.clear();
        self.my_call = None;
        self.theater = false;
        self.focus_stream = None;
        self.image_viewer = None;
        self.member_popup = None;
        self.server_draft = None;
        self.test_person = None;
    }

    /// Volume key for a member: their account, or their name for people without one.
    fn member_key(m: &Member) -> String {
        if m.account.is_empty() {
            m.name().to_string()
        } else {
            m.account.clone()
        }
    }

    /// A member's picture (or coloured initials) with a green ring that grows with their voice.
    fn avatar(&mut self, ui: &mut Ui, p: &Profile, size: f32, level: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
        self.paint_avatar(ui, rect, p, level);
        resp
    }

    fn paint_avatar(&mut self, ui: &Ui, rect: egui::Rect, p: &Profile, level: f32) {
        let painter = ui.painter();
        let c = rect.center();
        let size = rect.width();
        let inset = if level > 0.0 { 4.0 } else { 0.0 };
        if level > 0.0 {
            let a = (120.0 + 135.0 * level) as u8;
            painter.circle_stroke(c, size / 2.0 - 1.0, Stroke::new(1.5 + 1.5 * level, Color32::from_rgba_unmultiplied(0x3e, 0xcf, 0x6e, a)));
        }
        let r = size / 2.0 - inset;
        let tex = p.avatar.as_ref().and_then(|b64| {
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                b64.hash(&mut h);
                h.finish()
            };
            self.avatar_tex
                .entry(key)
                .or_insert_with(|| decode_avatar(b64).map(|img| ui.ctx().load_texture(format!("av{key}"), img, TextureOptions::LINEAR)))
                .clone()
        });
        match tex {
            Some(t) => {
                let img_rect = egui::Rect::from_center_size(c, vec2(r * 2.0, r * 2.0));
                egui::Image::new(&t)
                    .corner_radius(CornerRadius::same(r.min(127.0) as u8))
                    .paint_at(ui, img_rect);
            }
            None => {
                painter.circle_filled(c, r, profile_color(p));
                painter.text(c, Align2::CENTER_CENTER, initials(&p.name), FontId::proportional(size * 0.38), Color32::WHITE);
            }
        }
    }

    /// How loudly a member is talking, 0..1 (my own voice from the microphone gate).
    fn talk_level(&self, client: &Client, id: u32, me: u32) -> f32 {
        if id == me {
            let audio = client.audio.lock().unwrap();
            match audio.as_ref() {
                Some(a) if a.transmitting.load(std::sync::atomic::Ordering::Relaxed) => {
                    ((a.level_db() + 60.0) / 40.0).clamp(0.35, 1.0)
                }
                _ => 0.0,
            }
        } else {
            client.speaking_level(id)
        }
    }

    // ------------------------------------------------------------ per-frame upkeep

    fn upkeep(&mut self, ctx: &egui::Context) {
        if self.host_checked.elapsed() > Duration::from_secs(2) {
            self.host_checked = Instant::now();
            self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
        }
        if self.client.is_none() && self.running_checked.map_or(true, |t| t.elapsed() > Duration::from_secs(5)) {
            self.running_checked = Some(Instant::now());
            let (cell, ctx2) = (self.running_hosts.clone(), ctx.clone());
            std::thread::spawn(move || {
                *cell.lock().unwrap() = crate::hosting::running_hosts();
                ctx2.request_repaint();
            });
        }
        // Internet check: often while offline (to notice coming back quickly), rarely otherwise.
        let offline_now = *self.online.lock().unwrap() == Some(false);
        let every = if offline_now { Duration::from_secs(4) } else { Duration::from_secs(15) };
        if self.online_checked.map_or(true, |t| t.elapsed() > every) {
            self.check_online(ctx);
        }
        if *self.online.lock().unwrap() == Some(true) {
            self.offline_dismissed = false;
        }
        if self.mesh_checked.map_or(true, |t| t.elapsed() > Duration::from_secs(10)) {
            self.mesh_checked = Some(Instant::now());
            let (cell, ctx2) = (self.mesh.clone(), ctx.clone());
            std::thread::spawn(move || {
                *cell.lock().unwrap() = Some(crate::mesh::status());
                ctx2.request_repaint();
            });
        }
        let joined = self.pending_join.lock().unwrap().take();
        match joined {
            Some(Ok((addr, name, pw))) => {
                self.settings.remember_server(&name, &addr, &pw);
                self.join_addr = addr.clone();
                self.mesh_checked = None;
                self.connect(ctx, addr, pw);
            }
            Some(Err(e)) => self.toast(e),
            None => {}
        }
        if self.tailnet_checked.map_or(true, |t| t.elapsed() > Duration::from_secs(15)) {
            let first = self.tailnet_checked.is_none();
            self.tailnet_checked = Some(Instant::now());
            self.refresh_tailnet(ctx);
            if first || self.diagnosis.lock().unwrap().is_none() {
                self.run_diagnosis(ctx, true);
            }
            // Look for friends' servers now and then (and right after a change).
            let connected = self.tailnet.lock().unwrap().as_ref().map_or(false, |t| t.connected());
            if connected && (first || self.found_servers.lock().unwrap().is_none() || self.show_network) {
                self.search_servers(ctx);
            }
        }
        if let Some((rx, channel)) = &self.picking {
            if let Ok(picked) = rx.try_recv() {
                let channel = *channel;
                self.picking = None;
                match picked {
                    Ok(files) => {
                        for f in files {
                            self.add_draft(ctx, channel, f, false);
                        }
                    }
                    Err(e) => {
                        crate::settings::log_line(&format!("file picker: {e}"));
                        self.toast(e);
                    }
                }
            }
        }
        if let Some(rx) = &self.picking_avatar {
            if let Ok(picked) = rx.try_recv() {
                self.picking_avatar = None;
                match picked.as_deref().map(|f| f.first()) {
                    Ok(Some(f)) => match make_avatar(f) {
                        Ok(b64) => self.profile_draft.avatar = Some(b64),
                        Err(e) => self.toast(format!("Couldn't use that picture: {e}")),
                    },
                    Ok(None) => {}
                    Err(e) => {
                        let e = e.clone();
                        self.toast(e);
                    }
                }
            }
        }
        // Dropped files go into the message box of the chat on screen (X11 reports them through
        // the window, Wayland through Hearth's own listener).
        let mut dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect()
        });
        dropped.extend(crate::dnd::take_dropped());
        if !dropped.is_empty() {
            let ch = self.client.as_ref().map(|c| match self.view {
                MainView::Call(id) => id,
                _ => c.shared.lock().unwrap().current_channel,
            });
            match ch {
                Some(ch) => {
                    if !matches!(self.view, MainView::Text | MainView::Call(_)) {
                        self.view = MainView::Text;
                    }
                    for f in dropped {
                        self.add_draft(ctx, ch, f, false);
                    }
                }
                None => self.toast("Join a server first, then drop pictures or files on a chat."),
            }
        }
        let test_state = self.audio_test.as_ref().map(|t| {
            let err = t.error.lock().unwrap().clone();
            (err, t.kind == crate::audio::TestKind::Speakers && t.started.elapsed() > Duration::from_secs(2))
        });
        if let Some((err, done)) = test_state {
            if let Some(e) = err {
                self.audio_test_error = Some(e);
                self.audio_test = None;
            } else if done {
                self.audio_test = None;
            }
        }
        if let Some(share) = &self.share {
            let st = share.status.lock().unwrap().clone();
            if self.settings.remember_screen && st.restore_token.is_some() && st.restore_token != self.settings.restore_token {
                self.settings.restore_token = st.restore_token.clone();
                self.settings.save();
            }
            if let SharePhase::Ended(err) = st.phase {
                self.share = None;
                if let Some(e) = err {
                    self.toast(e);
                }
            }
        }
        let Some(client) = self.client.clone() else { return };
        if client.status() != ConnStatus::Connected {
            return;
        }
        let (me, members) = {
            let s = client.shared.lock().unwrap();
            (s.me, s.members.clone())
        };
        // Follow the host's view of my call (e.g. when a channel is deleted).
        if let Some(m) = members.get(&me) {
            if self.my_call.is_some() && m.call.is_none() && !self.pending_join_call {
                self.my_call = None;
            }
        }
        if self.pending_join_call {
            self.pending_join_call = false;
            let ch = client.shared.lock().unwrap().channels.iter().find(|c| c.kind == ChannelKind::Voice).map(|c| c.id);
            if let Some(ch) = ch {
                self.join_call(&client, ch);
            }
        }
        if self.auto_watch {
            for m in members.values() {
                if m.stream.is_some() && m.id != me && self.watching.insert(m.id) {
                    client.send(&C2S::Watch { user: m.id });
                    self.view = MainView::Stage;
                }
            }
        }
        self.notifications(ctx, &client, &members);

        // Sound runs while in a call or while watching a stream that has sound.
        let in_call = self.my_call.is_some();
        let hearing_streams = self.watching.iter().any(|u| members.get(u).and_then(|m| m.stream.as_ref()).map_or(false, |s| s.audio));
        {
            let mut audio = client.audio.lock().unwrap();
            let wanted = in_call || hearing_streams;
            let wrong_mic = audio.as_ref().map_or(false, |a| a.has_mic != in_call);
            if (wanted && audio.is_none()) || wrong_mic {
                *audio = None;
                if wanted {
                    *audio = Some(AudioEngine::start(
                        client.outbox.clone(),
                        VoiceSettings {
                            gate_db: self.settings.gate_db,
                            out_volume: self.settings.out_volume,
                            muted: self.muted,
                            deafened: self.deafened,
                            board_volume: self.settings.sound_volume,
                        },
                        in_call,
                        ctx.clone(),
                    ));
                }
            } else if !wanted && audio.is_some() {
                *audio = None;
            }
            if let Some(a) = audio.as_ref() {
                let (g, v, mu, d, bv) = (self.settings.gate_db, self.settings.out_volume, self.muted, self.deafened, self.settings.sound_volume);
                a.update(|s| {
                    s.board_volume = bv;
                    s.gate_db = g;
                    s.out_volume = v;
                    s.muted = mu;
                    s.deafened = d;
                });
                let mut vols = a.volumes.lock().unwrap();
                vols.clear();
                for m in members.values() {
                    let k = Self::member_key(m);
                    vols.insert((m.id, false), *self.settings.voice_volumes.get(&k).unwrap_or(&1.0));
                    let watching = self.watching.contains(&m.id);
                    vols.insert((m.id, true), if watching { *self.settings.stream_volumes.get(&k).unwrap_or(&1.0) } else { 0.0 });
                }
            }
        }

        // Streams being watched: start, resize or retire their decoders.
        let mut wanted: Vec<(u32, StreamInfo)> = self
            .watching
            .iter()
            .filter_map(|u| members.get(u).and_then(|m| m.stream.clone()).map(|s| (*u, s)))
            .collect();
        let gone: Vec<u32> = self.watching.iter().copied().filter(|u| !wanted.iter().any(|(w, _)| w == u)).collect();
        for u in gone {
            self.watching.remove(&u);
            if self.focus_stream == Some(u) {
                self.focus_stream = None;
                self.theater = false;
            }
        }
        let live_preview = self.settings.show_preview && self.share.as_ref().map_or(false, |s| s.phase() == SharePhase::Live);
        if live_preview {
            if let Some(info) = self.share.as_ref().and_then(|s| s.status.lock().unwrap().info.clone()) {
                wanted.push((me, info));
            }
        }
        let mut video = client.video.lock().unwrap();
        video.retain(|u, _| wanted.iter().any(|(w, _)| w == u));
        for (u, info) in wanted {
            let needs_new = match video.get(&u) {
                None => true,
                Some(d) => {
                    if d.failed_early() {
                        *self.decoder_attempts.entry(u).or_default() += 1;
                        true
                    } else {
                        d.width != (info.width & !1) || d.height != (info.height & !1)
                    }
                }
            };
            if needs_new {
                let attempt = *self.decoder_attempts.get(&u).unwrap_or(&0);
                if attempt > 3 {
                    continue;
                }
                video.remove(&u);
                if let Ok(d) = VideoDecoder::new(info.width, info.height, attempt, ctx.clone()) {
                    video.insert(u, d);
                    if u != me {
                        client.send(&C2S::Watch { user: u });
                    }
                }
            }
        }
    }

    /// Desktop notifications and a chime for new messages, as chosen in the settings.
    fn notifications(&mut self, ctx: &egui::Context, client: &Client, members: &std::collections::BTreeMap<u32, Member>) {
        let (incoming, current, server) = {
            let mut s = client.shared.lock().unwrap();
            (std::mem::take(&mut s.incoming), s.current_channel, s.server_name.clone())
        };
        if incoming.is_empty() || self.settings.notify == NotifyMode::Off {
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let me = self.settings.profile.name.to_lowercase();
        let viewing = match self.view {
            MainView::Call(id) => id,
            MainView::Text => current,
            MainView::Stage => u32::MAX,
        };
        let mut chimed = false;
        for m in incoming {
            let mention = !me.is_empty() && m.text.to_lowercase().contains(&format!("@{me}"));
            if self.settings.notify == NotifyMode::Mentions && !mention {
                continue;
            }
            if focused && m.channel == viewing {
                continue;
            }
            if self.settings.notify_sound && !chimed {
                media::play_chime();
                chimed = true;
            }
            if !focused {
                let body = if m.text.is_empty() {
                    m.attachment.as_ref().map(|a| format!("sent {}", a.name)).unwrap_or_default()
                } else {
                    m.text.chars().take(140).collect()
                };
                let who = members.get(&m.author).map(|x| x.name().to_string()).unwrap_or(m.author_name.clone());
                desktop_notify(format!("{who} · {server}"), body);
            }
        }
    }

    /// Check in the background whether the internet is reachable.
    pub(super) fn check_online(&mut self, ctx: &egui::Context) {
        self.online_checked = Some(Instant::now());
        if self.online_checking.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let (cell, busy, ctx2) = (self.online.clone(), self.online_checking.clone(), ctx.clone());
        std::thread::spawn(move || {
            // HEARTH_FORCE_OFFLINE: test hook for checking the offline screen in pictures.
            let now = std::env::var_os("HEARTH_FORCE_OFFLINE").is_none() && crate::tailnet::internet_reachable();
            let before = cell.lock().unwrap().replace(now);
            if before != Some(now) {
                crate::settings::log_line(if now { "back online" } else { "offline: the internet can't be reached" });
                // Network state follows the connection: look again right away.
                ctx2.request_repaint();
            }
            busy.store(false, std::sync::atomic::Ordering::Relaxed);
            ctx2.request_repaint();
        });
    }

    /// Offline with no private network: friends can't reach this computer and nothing remote can
    /// be joined, so the home screen says so loudly.
    pub(super) fn offline(&self) -> bool {
        if *self.online.lock().unwrap() != Some(false) {
            return false;
        }
        // Tailscale may still claim "connected" for a while after the internet drops, but it
        // can't carry anything without it, so offline counts regardless.
        true
    }

    /// Check the private network (and secure addresses) without holding up the window.
    fn refresh_tailnet(&self, ctx: &egui::Context) {
        let (cell, urls, ctx) = (self.tailnet.clone(), self.serve_urls.clone(), ctx.clone());
        let ports: Vec<u16> = self.settings.hosted.iter().map(|h| h.port).collect();
        std::thread::spawn(move || {
            let st = crate::tailnet::status();
            let connected = st.connected();
            *cell.lock().unwrap() = Some(st);
            if connected {
                let mut found = HashMap::new();
                for p in ports {
                    if let Some(u) = crate::tailnet::serve_url(p) {
                        found.insert(p, u);
                    }
                }
                *urls.lock().unwrap() = found;
            }
            ctx.request_repaint();
        });
    }

    /// Run a private-network action in the background and show its result.
    fn tailnet_action(&mut self, ctx: &egui::Context, f: impl FnOnce() -> Result<String, String> + Send + 'static) {
        let (msg, ctx2, busy) = (self.tailnet_msg.clone(), ctx.clone(), self.net_busy.clone());
        let (cell, urls) = (self.tailnet.clone(), self.serve_urls.clone());
        *msg.lock().unwrap() = None;
        busy.store(true, std::sync::atomic::Ordering::Relaxed);
        std::thread::spawn(move || {
            let r = f();
            *msg.lock().unwrap() = Some(r);
            busy.store(false, std::sync::atomic::Ordering::Relaxed);
            // Show the new state right away.
            *cell.lock().unwrap() = Some(crate::tailnet::status());
            let _ = urls;
            ctx2.request_repaint();
        });
    }

    /// Sign in to the private network (opens Tailscale's page in the browser).
    fn start_sign_in(&mut self, ctx: &egui::Context, new_account: bool) {
        let server = self.settings.tailnet_login_server.clone();
        let progress = self.net_progress.clone();
        *progress.lock().unwrap() = Some("Opening Tailscale's sign-in page…".into());
        let p2 = progress.clone();
        self.tailnet_action(ctx, move || {
            let r = crate::tailnet::sign_in(&server, new_account, p2.clone());
            *p2.lock().unwrap() = None;
            r
        });
    }

    /// Run the connection doctor in the background (deep = also test Tailscale's paths).
    fn run_diagnosis(&self, ctx: &egui::Context, deep: bool) {
        if self.diagnosing.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let (cell, flag, ctx) = (self.diagnosis.clone(), self.diagnosing.clone(), ctx.clone());
        std::thread::spawn(move || {
            let d = crate::tailnet::diagnose(deep);
            *cell.lock().unwrap() = Some(d);
            flag.store(false, std::sync::atomic::Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    /// Look for Hearth servers on the private network, in the background.
    fn search_servers(&self, ctx: &egui::Context) {
        if self.searching.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let peers = self.tailnet.lock().unwrap().as_ref().map(|t| t.peers.clone()).unwrap_or_default();
        let (cell, flag, ctx) = (self.found_servers.clone(), self.searching.clone(), ctx.clone());
        let accounts = self.net_accounts.clone();
        std::thread::spawn(move || {
            *accounts.lock().unwrap() = crate::tailnet::accounts();
            let found = crate::tailnet::find_servers(&peers);
            *cell.lock().unwrap() = Some(found);
            flag.store(false, std::sync::atomic::Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    fn join_call(&mut self, client: &Client, channel: u32) {
        self.my_call = Some(channel);
        client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
        client.send(&C2S::JoinCall { channel });
        self.view = MainView::Call(channel);
    }

    fn leave_call(&mut self, client: &Client) {
        if let Some(s) = self.share.take() {
            s.stop();
        }
        self.my_call = None;
        client.send(&C2S::LeaveCall);
    }

    /// Hearth's window as the desktop's portals know it, so a file or screen picker opens on top
    /// of the window instead of (on KDE) possibly behind it.
    pub(super) fn parent_window(&self) -> Option<ashpd::WindowIdentifier> {
        let (w, d) = self.window_handles?;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), ashpd::WindowIdentifier::from_raw_handle(&w, Some(&d))).await.ok().flatten()
        })
    }

    fn start_share(&mut self, ctx: &egui::Context) {
        let Some(client) = &self.client else { return };
        let me = client.shared.lock().unwrap().me;
        let video = client.video.clone();
        let preview: Option<media::PreviewSink> = if self.settings.show_preview {
            Some(Arc::new(move |key: bool, data: &[u8]| {
                if let Some(d) = video.lock().unwrap().get(&me) {
                    d.push(key, data);
                }
            }))
        } else {
            None
        };
        self.settings.quality = self.draft.clone();
        // A remembered-screen token works only once: hand it over and forget it. The share gives
        // back a fresh one (saved in upkeep) if the desktop offers one.
        let restore_token = if self.settings.remember_screen { self.settings.restore_token.take() } else { None };
        self.settings.save();
        let parent = self.parent_window();
        self.share = Some(media::start_share(
            client.outbox.clone(),
            media::ShareOptions {
                quality: self.draft.clone(),
                restore_token,
                remember: self.settings.remember_screen,
                sound: self.settings.share_sound,
                preview,
                web_viewers: client.web_viewers.clone(),
                parent,
            },
            ctx.clone(),
        ));
    }

    fn watch(&mut self, user: u32) {
        if let Some(c) = &self.client {
            if self.watching.insert(user) {
                self.decoder_attempts.remove(&user);
                c.send(&C2S::Watch { user });
            }
        }
        self.focus_stream = Some(user);
        self.view = MainView::Stage;
    }

    fn unwatch(&mut self, user: u32) {
        if let Some(c) = &self.client {
            c.send(&C2S::Unwatch { user });
            c.video.lock().unwrap().remove(&user);
        }
        self.watching.remove(&user);
        if self.focus_stream == Some(user) {
            self.focus_stream = None;
            self.theater = false;
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        if let Some(c) = &self.client {
            let mut s = c.shared.lock().unwrap();
            while let Some((t, at)) = s.notices.pop_front() {
                self.toasts.push(Toast { text: t, at });
            }
        }
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(6));
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -90.0))
            .show(ctx, |ui| {
                for t in &self.toasts {
                    Frame::new()
                        .fill(C_CARD)
                        .stroke(Stroke::new(1.0, C_ACCENT_DARK))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(380.0);
                            ui.label(&t.text);
                        });
                    ui.add_space(6.0);
                }
            });
    }

    fn screenshot_upkeep(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        self.frames += 1;
        ctx.request_repaint();
        let wanted = std::env::var("HEARTH_SHOT_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
        if self.frames >= wanted && !self.shot_requested {
            self.shot_requested = true;
            let c2 = ctx.clone();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.resolution();
                let mut bytes = Vec::with_capacity(w * h * 4);
                for p in img.pixels() {
                    bytes.extend_from_slice(&p.to_array());
                }
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                match image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                    Some(buf) => {
                        if let Err(e) = buf.save(&path) {
                            eprintln!("could not save screenshot: {e}");
                        }
                    }
                    None => eprintln!("could not build screenshot"),
                }
                c2.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
        if self.frames > wanted + 600 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for HearthApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        {
            use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
            self.window_handles = match (frame.window_handle(), frame.display_handle()) {
                (Ok(w), Ok(d)) => Some((w.as_raw(), d.as_raw())),
                _ => None,
            };
            if let Some((_, raw_window_handle::RawDisplayHandle::Wayland(d))) = self.window_handles {
                crate::dnd::start(d.display.as_ptr(), ctx.clone());
            }
        }
        self.screenshot_upkeep(&ctx);
        // The window's close button hides Hearth in the tray (calls and streams carry on);
        // "Quit Hearth" in the tray menu really quits.
        if ctx.input(|i| i.viewport().close_requested())
            && self.settings.close_to_tray
            && crate::tray::available()
            && !crate::tray::quitting()
            && self.screenshot.is_none()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !crate::tray::hidden() {
                std::thread::spawn(crate::tray::hide_window);
                self.toast("Hearth is still running in the tray. Use \"Quit Hearth\" there to close it.");
            }
        }
        self.upkeep(&ctx);
        self.soundboard_upkeep(&ctx);
        self.update_upkeep(&ctx);
        if let Some((f, i)) = self.test_play {
            if self.frames >= f {
                self.test_play = None;
                if let Some(c) = self.settings.sounds.get(i).cloned() {
                    self.play_board_sound(&ctx, &c);
                }
            }
        }

        let status = self.client.as_ref().map(|c| c.status());
        let full = self.theater && self.view == MainView::Stage;
        if !full {
            self.update_bar(ui);
            egui::Panel::left("rail")
                .exact_size(72.0)
                .resizable(false)
                .frame(Frame::new().fill(C_RAIL).inner_margin(Margin::symmetric(0, 10)))
                .show(ui, |ui| self.rail(ui));
        }
        match status {
            None => {
                egui::CentralPanel::default().frame(Frame::new().fill(C_MAIN)).show(ui, |ui| self.home(ui));
            }
            Some(ConnStatus::Connected) => self.server_view(ui, full),
            Some(s) => self.connection_screen(ui, s),
        }
        self.golive_window(&ctx);
        self.settings_window(&ctx);
        self.server_settings_window(&ctx);
        self.member_window(&ctx);
        self.host_edit_window(&ctx);
        self.host_remove_window(&ctx);
        self.invite_window(&ctx);
        self.network_window(&ctx);
        self.image_window(&ctx);
        self.drop_overlay(&ctx);
        self.toasts(&ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Test hook: drag the channel list's edge from x=A to x=B (HEARTH_TEST_DRAG=A:B).
        if self.screenshot.is_none() {
            return;
        }
        // Test hook: click at X:Y on frame F (HEARTH_TEST_CLICK=F:X:Y, several separated by ",").
        if let Ok(list) = std::env::var("HEARTH_TEST_CLICK") {
            for c in list.split(',') {
                let v: Vec<f32> = c.split(':').filter_map(|x| x.parse().ok()).collect();
                if let [f, x, y] = v[..] {
                    let p = egui::pos2(x, y);
                    if self.frames == f as u32 {
                        raw.events.push(egui::Event::PointerMoved(p));
                        raw.events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
                    } else if self.frames == f as u32 + 2 {
                        raw.events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
                    }
                }
            }
        }
        let Some((a, b)) = std::env::var("HEARTH_TEST_DRAG").ok().and_then(|v| v.split_once(':').and_then(|(a, b)| Some((a.parse::<f32>().ok()?, b.parse::<f32>().ok()?)))) else {
            return;
        };
        let y = 400.0;
        let f = self.frames;
        let ev = match f {
            30 => vec![egui::Event::PointerMoved(egui::pos2(a, y))],
            32 => vec![egui::Event::PointerButton { pos: egui::pos2(a, y), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }],
            34..=53 => vec![egui::Event::PointerMoved(egui::pos2(a + (b - a) * (f - 33) as f32 / 20.0, y))],
            55 => vec![egui::Event::PointerButton { pos: egui::pos2(b, y), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }],
            _ => vec![],
        };
        raw.events.extend(ev);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        crate::dnd::stop();
        self.settings.save();
        self.disconnect();
    }
}
