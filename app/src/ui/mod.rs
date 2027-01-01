//! The window: home (host or join), and a server view with channels, chat, calls and the
//! stream stage, plus profile, audio, notification and server settings.

mod camera;
pub mod classic;
mod crop;
mod cueset;
mod drafts;
mod effects;
pub mod emoji;
pub mod game;
mod guests;
mod home;
mod looks;
mod maker;
mod material;
mod meshui;
mod messages;
mod music;
mod netcheck;
mod network;
mod pics;
mod profile;
mod server;
mod session;
mod scenes;
mod shaders;
mod skins;
mod setup;
mod soundboard;
mod strip;
mod teststream;
mod theme;
mod toys;
mod updates;
pub mod video;
pub mod watch;
mod windows;

use crate::audio::{AudioEngine, AudioTest, VoiceSettings};
use crate::client::{Client, ConnStatus};
use crate::cues::Cue;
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
pub use skins::DEFAULT as SKIN_DEFAULT;
pub use theme::*;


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
    classic::set_sizes(ctx, &Default::default());
    theme::set_visuals(ctx);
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
    // Letters if there are any ("🔥 Hubert" is H), else whatever it starts with.
    let first = |w: &str| w.chars().find(|c| c.is_alphanumeric());
    let mut s: String = name.split_whitespace().filter_map(first).take(2).collect();
    if s.is_empty() {
        s = name.trim().chars().take(1).collect();
    }
    if s.is_empty() {
        s = "?".into();
    }
    s.to_uppercase()
}

/// The app's mark: a small stylised flame.
pub fn logo(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let p = ui.painter();
    let bg = if resp.hovered() { c_accent() } else { c_card() };
    p.rect(rect, corner((size * 0.3) as u8), bg, Stroke::NONE, egui::StrokeKind::Inside);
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
    let outer = if resp.hovered() { Color32::WHITE } else { c_accent() };
    p.add(flame(1.0, outer));
    p.add(flame(0.5, if resp.hovered() { c_accent() } else { Color32::from_rgb(0xff, 0xd2, 0x7a) }));
    resp
}

pub fn pill(ui: &mut Ui, text: &str, fill: Color32) -> egui::Response {
    let color = text_on(fill);
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.5), color);
    let size = galley.size() + vec2(10.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect_filled(rect, corner(4), fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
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
    p.add(egui::Shape::convex_polygon(vec![top, right, left], c_live(), Stroke::new(2.0, Color32::from_rgb(0xff, 0x7a, 0x7e))));
    let c = egui::pos2(rect.center().x, rect.top() + size * 0.62);
    p.text(c, Align2::CENTER_CENTER, "!", FontId::proportional(size * 0.62), Color32::WHITE);
    resp
}

/// Cameras and streams of the same person are told apart by this bit.
const CAMERA: u32 = 1 << 31;

pub fn accent_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(c_on_accent()).strong())
        .fill(c_accent())
        .corner_radius(corner(6))
}

pub fn colored_button(text: impl Into<String>, fill: Color32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).color(text_on(fill))).fill(fill)
}

pub fn section_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(c_muted()).strong());
}

pub fn card_frame() -> Frame {
    Frame::new().fill(over(c_card())).stroke(edge()).corner_radius(corner(12)).inner_margin(Margin::same(20))
}

/// Decode a profile picture (base64 PNG).
fn decode_avatar(b64: &str) -> Option<ColorImage> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw()))
}

/// Make a square profile picture from any image file, as large as fits.
pub fn make_avatar(path: &std::path::Path) -> Result<String, String> {
    use base64::Engine;
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let s = img.width().min(img.height());
    let img = img.crop_imm((img.width() - s) / 2, (img.height() - s) / 2, s, s);
    let mut text = String::new();
    for side in [192, 160, 128, 96] {
        let mut out = std::io::Cursor::new(Vec::new());
        img.resize_exact(side, side, image::imageops::FilterType::Lanczos3).write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        text = base64::engine::general_purpose::STANDARD.encode(out.into_inner());
        if text.len() <= MAX_AVATAR {
            break;
        }
    }
    Ok(text)
}

/// Show a desktop notification (through the desktop's notification service).
fn desktop_notify(title: String, body: String) {
    std::thread::spawn(move || {
        use ashpd::desktop::notification::{Notification, NotificationProxy};
        let Ok(rt) = crate::client::desk() else { return };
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
    Account,
    Appearance,
    Audio,
    Soundboard,
    Notifications,
    Streaming,
    Game,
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

/// The window never gets smaller than this, except as the game bar.
pub const SMALLEST: [f32; 2] = [640.0, 480.0];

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
    /// Streams in windows of their own, and how far each stream is zoomed in.
    pops: HashMap<u32, Arc<std::sync::Mutex<watch::Pop>>>,
    zooms: HashMap<u32, watch::Zoom>,
    /// Servers that aren't on screen but stay connected, by address.
    parked: HashMap<String, Box<session::Away>>,
    /// Servers left on purpose: not connected again by themselves.
    left: std::collections::HashSet<String>,
    /// When to try lost servers again, and how long to wait after that.
    retry: HashMap<String, (Instant, Duration)>,
    servers_checked: Option<Instant>,
    /// The call to go back into once its server is reachable again.
    rejoin: Option<u32>,
    /// A page that covers the server: your profile, someone else's, private messages.
    page: Option<profile::Page>,
    pics: pics::Pics,
    pic_job: Option<pics::PicJob>,
    look_draft: Option<looks::LookDraft>,
    picker: Option<emoji::Picker>,
    maker: Option<maker::Maker>,
    friend: messages::FriendBox,
    /// Private contact details as last told to the servers.
    told_contact: Option<Contact>,
    chimed: Instant,
    /// How things stand on each private network this computer is on.
    nets: Arc<std::sync::Mutex<Vec<(crate::mesh::Net, crate::mesh::MeshStatus)>>>,
    /// The server whose call goes on while another one is on screen.
    away: Option<Box<session::Away>>,
    /// That server has traded places with the one on screen for a moment.
    in_away: bool,
    /// Its stream was put back into the main window: go there.
    want_call: bool,
    ctx: egui::Context,
    watching: BTreeSet<u32>,
    decoder_attempts: HashMap<u32, usize>,
    thumbs: HashMap<u64, TextureHandle>,
    fulls: HashMap<u64, TextureHandle>,
    /// Draws streams on the graphics card.
    video: video::VideoRenderer,
    /// Draws the style of the app.
    material: material::Material,
    /// A letter from the Retro 95 sky, being read.
    letter: Option<usize>,
    avatar_tex: HashMap<u64, Option<TextureHandle>>,
    image_viewer: Option<u64>,
    share: Option<ShareHandle>,
    show_golive: bool,
    /// Something came of the last Ctrl+V.
    paste_seen: bool,
    /// The invite code last shown for each server, to show again until it's used.
    invite_codes: HashMap<String, (String, u64)>,
    draft: Quality,
    my_call: Option<u32>,
    joined_at: Instant,
    /// Test hook: scripted clicks already made, and buttons still to let go.
    test_done: BTreeSet<usize>,
    test_release: Vec<(bool, egui::Event)>,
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
    /// Sounds being unpacked, on their way to the soundboard or the crop editor.
    opening: Vec<soundboard::Opening>,
    /// The crop editor, while it's open.
    crop: Option<crop::Crop>,
    /// A video link's sound being fetched, the link, and why the last one didn't work.
    grab: Option<crate::grab::Grab>,
    sound_link: String,
    grab_error: Option<String>,
    /// The test stream window, the gameplay video being fetched for it, and what went wrong.
    show_test_stream: bool,
    clip_grab: Option<crate::grab::Grab>,
    test_stream_error: Option<String>,
    /// Open the test stream for watching as soon as it's live.
    watch_test: bool,
    /// Test hook: open "Customize server" once connected.
    test_customize: bool,
    /// Test hook: open the guest list once connected.
    test_guests: bool,
    test_invite: bool,
    /// The guest list window of the server on screen.
    guests_win: Option<guests::GuestsWin>,
    /// Test hook: play soundboard sound I on frame F.
    test_play: Option<(u32, usize)>,
    /// A soundboard sound pressed while still loading: played once ready.
    pending_sound: Option<crate::settings::SoundClip>,
    /// Which soundboard menu is open (true: the call screen's labelled button).
    board_open: Option<bool>,
    /// Game mode: the window is a small bar over a game.
    playing: game::Playing,
    update: Arc<std::sync::Mutex<updates::UpdateState>>,
    update_checked: Option<Instant>,
    started: Instant,
    /// "Later" was pressed on the update bar.
    update_dismissed: bool,
    /// A sound being listened to in Settings, and its file.
    sound_preview: Option<(media::SoundPlayer, String)>,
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
    cam: camera::MyCamera,
    /// The camera shown large on the call screen.
    big_camera: Option<u32>,
    /// The noise suppression the microphone test uses, as the sliders are now.
    test_noise: Arc<std::sync::Mutex<crate::settings::Noise>>,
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
    /// They stay in the call they were added to: by channel.
    test_people: std::collections::BTreeMap<u32, crate::testbot::TestPerson>,
    /// The one the test stream window is about.
    test_channel: u32,
    /// The music player summoned from here, and the music window.
    music: Option<crate::music::Player>,
    music_win: music::MusicWin,
    /// Who else was in my call when last looked: server, my number there, channel, people.
    in_my_call: Option<(String, u32, u32, BTreeSet<u32>)>,
    /// Settings → Voice & audio: the list of Hearth's sounds is unfolded, and a file being picked.
    cues_open: bool,
    cue_waiting: Option<Cue>,
    picking_cue: Option<(Cue, Receiver<Result<Vec<PathBuf>, String>>)>,
    /// Settings changed by a slider that's still moving, since then.
    unsaved: Option<Instant>,
    /// Leaving a call only to join another, or to quit: no sound for it.
    quiet_leave: bool,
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
    /// The connection check, while its window is open.
    check: Option<netcheck::CheckWin>,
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
    /// The setup page, while it's open.
    setup: Option<setup::Setup>,
    /// Still finding out whether the setup page should open by itself.
    setup_undecided: bool,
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
    p.rect_filled(rect, corner(6), Color32::WHITE);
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
        let mut settings = Settings::load();
        settings.open_account();
        // Test hook: another skin for a picture.
        if let Some(s) = std::env::var("HEARTH_TEST_SKIN").ok().filter(|_| screenshot.is_some()) {
            settings.app_skin = s;
        }
        skins::theme_of(&settings, true).set_skin();
        setup_style(&cc.egui_ctx);
        let _ = media::capabilities(); // start checking encoders in the background
        std::thread::spawn(drafts::clear_old_pastes);
        std::thread::spawn(media::clear_old_unpacked);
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
        let setup_undecided = !settings.setup_done && connect.is_none();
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
            pops: HashMap::new(),
            zooms: HashMap::new(),
            parked: HashMap::new(),
            left: Default::default(),
            retry: HashMap::new(),
            servers_checked: None,
            rejoin: None,
            page: None,
            pics: Default::default(),
            pic_job: None,
            look_draft: None,
            picker: None,
            maker: None,
            friend: Default::default(),
            told_contact: None,
            chimed: Instant::now(),
            nets: Default::default(),
            away: None,
            in_away: false,
            want_call: false,
            ctx: cc.egui_ctx.clone(),
            watching: BTreeSet::new(),
            decoder_attempts: HashMap::new(),
            thumbs: HashMap::new(),
            fulls: HashMap::new(),
            video: video::VideoRenderer::default(),
            material: Default::default(),
            letter: None,
            avatar_tex: HashMap::new(),
            image_viewer: None,
            share: None,
            show_golive: false,
            paste_seen: false,
            invite_codes: HashMap::new(),
            show_test_stream: std::env::var_os("HEARTH_TEST_STREAM_WINDOW").is_some(),
            clip_grab: None,
            test_stream_error: None,
            watch_test: false,
            draft,
            my_call: None,
            joined_at: Instant::now(),
            test_done: BTreeSet::new(),
            test_release: Vec::new(),
            muted: false,
            deafened: false,
            picking: None,
            drafts: HashMap::new(),
            sidebar_dirty: false,
            sounds: HashMap::new(),
            picking_sounds: None,
            opening: Vec::new(),
            crop: None,
            grab: None,
            sound_link: String::new(),
            grab_error: None,
            test_customize: false,
            test_guests: false,
            test_invite: false,
            guests_win: None,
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
            settings_tab: SettingsTab::Account,
            account_input: String::new(),
            show_account: false,
            audio_test: None,
            test_noise: Arc::default(),
            cam: Default::default(),
            big_camera: None,
            audio_test_error: None,
            server_draft: None,
            screenshot,
            frames: 0,
            shot_requested: false,
            auto_watch: std::env::var("HEARTH_AUTOWATCH").is_ok(),
            pending_join_call: false,
            test_people: Default::default(),
            test_channel: 0,
            cues_open: false,
            cue_waiting: None,
            picking_cue: None,
            unsaved: None,
            playing: Default::default(),
            music: None,
            music_win: Default::default(),
            in_my_call: None,
            quiet_leave: false,
            probe: None,
            check: None,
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
            setup: None,
            setup_undecided,
        };
        app.apply_sizes(&cc.egui_ctx);
        std::thread::spawn(crate::pictures::clear_old);
        // Test hook: private messages on another port, or an address given by hand.
        let port = std::env::var("HEARTH_DM_PORT").ok().and_then(|p| p.parse().ok());
        let port = port.or((app.screenshot.is_none()).then_some(crate::dm::PORT));
        crate::dm::start(app.settings.profile.clone(), &app.settings.device, port, &cc.egui_ctx);
        if let Ok(a) = std::env::var("HEARTH_DM_ADDR") {
            crate::dm::set_addrs(vec![a]);
        }
        if let Some(addr) = connect {
            match crate::mesh::decode_invite(&addr).filter(|i| i.s.is_some()) {
                Some(inv) => app.accept_invite(&cc.egui_ctx, inv),
                None => app.connect(&cc.egui_ctx, addr, String::new()),
            }
        }
        // Test hooks for checking windows in pictures.
        match std::env::var("HEARTH_OPEN").as_deref() {
            Ok("golive") => app.show_golive = true,
            Ok("settings") => app.show_settings = true,
            Ok("server-settings") => app.host_edit = app.settings.hosted.first().map(|c| (0, c.clone(), true)),
            Ok("audio") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Audio;
            }
            Ok("game") => app.pending_join_call = std::env::var_os("HEARTH_TEST_ALONE").is_none(),
            Ok("game-settings") => app.open_settings(SettingsTab::Game),
            Ok("call") => {
                app.pending_join_call = true;
                app.muted = std::env::var_os("HEARTH_TEST_MUTE").is_some();
            }
            Ok("notifications") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Notifications;
            }
            Ok("cues") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Audio;
                app.cues_open = true;
            }
            Ok("camera") => {
                app.pending_join_call = true;
                app.cam.window = true;
            }
            Ok("customize") => app.test_customize = true,
            Ok("guests") => app.test_guests = true,
            Ok("invite-code") => {
                app.test_guests = true;
                app.test_invite = true;
            }
            Ok("profile") => app.open_profile(),
            Ok("messages") => app.page = Some(profile::Page::Messages),
            Ok("appearance") => {
                app.show_settings = true;
                app.settings_tab = SettingsTab::Appearance;
            }
            Ok("server") => app.server_draft = Some(ServerDraft::default()),
            Ok("network") => app.show_network = true,
            Ok("check-join") => app.check_joining(&cc.egui_ctx, &std::env::var("HEARTH_CHECK").unwrap_or_default()),
            Ok("check-host") => {
                let first = app.settings.hosted.first().map(|h| h.data_dir.clone());
                app.check_hosting(first, None);
            }
            Ok("setup") => app.open_setup(false),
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
                    crate::mesh::encode_invite(&crate::mesh::Invite { n: "Movie night".into(), a: "100.64.0.5:7777".into(), k: Some("tskey-auth-example".into()), p: None, ..Default::default() })
                } else {
                    c
                };
            }
            app.test_play = std::env::var("HEARTH_TEST_PLAY_SOUND").ok().and_then(|v| v.split_once(':').and_then(|(f, i)| Some((f.parse().ok()?, i.parse().ok()?))));
            if let Ok(list) = std::env::var("HEARTH_TEST_ADD_SOUNDS") {
                let files = list.split(',').filter(|f| !f.is_empty()).map(PathBuf::from).collect();
                app.add_sounds(&cc.egui_ctx, files);
            }
            if let Ok(link) = std::env::var("HEARTH_TEST_LINK") {
                app.sound_link = link;
                app.grab_sound(&cc.egui_ctx);
            }
        }
        app
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), at: Instant::now() });
    }

    fn connect(&mut self, ctx: &egui::Context, addr: String, password: String) {
        if addr.trim().is_empty() {
            self.disconnect();
            self.toast("Type the host's address first.");
            return;
        }
        let addr = addr.trim().to_string();
        self.page = None;
        self.left.remove(&addr);
        self.retry.remove(&addr);
        if self.client.as_ref().is_some_and(|c| c.addr == addr && c.status() == ConnStatus::Connected) {
            return;
        }
        if self.away.is_some() && self.call_addr().as_deref() == Some(addr.as_str()) {
            self.return_to_call();
            return;
        }
        // A call here carries on in the background, and the server stays connected.
        self.go_elsewhere();
        self.show_server(ctx, &addr, password);
    }

    /// A new connection to a server.
    fn new_client(&self, ctx: &egui::Context, addr: &str, password: &str) -> Client {
        let door = self.settings.doors.get(addr).cloned();
        Client::connect(addr, door, self.settings.profile.clone(), password, &self.settings.account, &self.settings.device, ctx.clone())
    }

    fn disconnect(&mut self) {
        // The share belongs to the server the call is on.
        if self.away.is_none() {
            if let Some(s) = self.share.take() {
                s.stop();
            }
        }
        let gone = self.client.take().map(|c| {
            c.disconnect();
            c.addr
        });
        self.watching.clear();
        self.thumbs.clear();
        self.fulls.clear();
        if self.my_call.take().is_some() {
            self.cue(Cue::CallLeave);
        }
        self.leave_full_screen();
        self.focus_stream = None;
        self.pops.clear();
        self.zooms.clear();
        self.test_people.clear();
        if self.music.as_ref().is_some_and(|m| gone.as_ref() == Some(&m.addr)) {
            self.music = None;
        }
        self.close_server_windows();
    }

    /// Windows that belong to the server on screen.
    fn close_server_windows(&mut self) {
        self.image_viewer = None;
        self.member_popup = None;
        self.server_draft = None;
        self.guests_win = None;
        self.board_open = None;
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
            let ring = egui::Rect::from_center_size(c, vec2(size - 2.0, size - 2.0));
            painter.rect_stroke(ring, corner_people(size / 2.0 - 1.0), Stroke::new(1.5 + 1.5 * level, theme().green.gamma_multiply_u8(a)), egui::StrokeKind::Middle);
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
                    .corner_radius(corner_people(r))
                    .paint_at(ui, img_rect);
            }
            None => {
                painter.rect_filled(egui::Rect::from_center_size(c, vec2(r * 2.0, r * 2.0)), corner_people(r), profile_color(p));
                painter.text(c, Align2::CENTER_CENTER, initials(&p.name), emoji::people(size * 0.38), Color32::WHITE);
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
            let t = Instant::now();
            self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
            media::trace('h', t.elapsed().as_micros() as u64);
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
        // Look more often while someone is waiting for it to change.
        let every = if self.setup.is_some() || self.setup_undecided { 2 } else { 10 };
        if self.mesh_checked.map_or(true, |t| t.elapsed() > Duration::from_secs(every)) {
            let first = self.mesh_checked.is_none();
            self.mesh_checked = Some(Instant::now());
            let (cell, nets, ctx2) = (self.mesh.clone(), self.nets.clone(), ctx.clone());
            let app_ip = self.tailnet.lock().unwrap().as_ref().filter(|t| t.connected()).and_then(|t| t.ipv4.clone());
            std::thread::spawn(move || {
                // Set up before: start it again after a reboot. (Servers do this for hosts, but
                // people who only join friends have nothing else to start it.)
                if first {
                    crate::mesh::start_all();
                }
                let (all, mut addrs) = crate::mesh::look_around();
                let own = all.iter().find(|n| n.0 == crate::mesh::OWN).map(|n| n.1.clone());
                *cell.lock().unwrap() = Some(own.unwrap_or_else(crate::mesh::status));
                *nets.lock().unwrap() = all;
                // The Tailscale app of this computer is a way in too.
                addrs.extend(app_ip.map(|ip| format!("{ip}:{}", crate::dm::PORT)));
                if std::env::var_os("HEARTH_DM_ADDR").is_none() {
                    crate::dm::set_addrs(addrs);
                }
                ctx2.request_repaint();
            });
        }
        let joined = self.pending_join.lock().unwrap().take();
        match joined {
            Some(Ok((addr, name, pw))) => {
                self.settings.remember_server(&name, &addr, &pw);
                self.join_addr = addr.clone();
                self.mesh_checked = None;
                self.close_setup();
                self.connect(ctx, addr, pw);
            }
            Some(Err(e)) => match &mut self.setup {
                Some(s) => s.join_error = Some(e),
                None => self.toast(e),
            },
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
        self.dropped_upkeep(ctx);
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
        self.screen_upkeep(ctx);
        self.session_upkeep(ctx);
        self.away_upkeep(ctx);
        self.parked_upkeep(ctx);
        self.pics_upkeep(ctx);
    }

    /// Calls, sound and streams of one server: the one on screen, or the one put aside.
    fn session_upkeep(&mut self, ctx: &egui::Context) {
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
            if self.my_call.is_some() && m.call.is_none() && (self.in_away || !self.pending_join_call) && self.joined_at.elapsed() > Duration::from_secs(3) {
                self.my_call = None;
                self.cue(Cue::CallLeave);
            }
        }
        if self.pending_join_call && !self.in_away {
            self.pending_join_call = false;
            let ch = client.shared.lock().unwrap().channels.iter().find(|c| c.kind == ChannelKind::Voice).map(|c| c.id);
            if let Some(ch) = ch {
                self.join_call(&client, ch);
            }
        }
        if self.auto_watch && !self.in_away {
            for m in members.values() {
                if m.stream.is_some() && m.id != me && self.watching.insert(m.id) {
                    client.send(&C2S::Watch { user: m.id });
                    self.view = MainView::Stage;
                }
            }
        }
        let on_screen = !self.in_away && self.page.is_none();
        self.notifications(ctx, &client, &members, on_screen);
        self.call_sounds(&client, me, &members);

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
                            noise: self.settings.noise,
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
                let noise = self.settings.noise;
                a.update(|s| {
                    s.noise = noise;
                    s.board_volume = bv;
                    s.gate_db = g;
                    s.out_volume = v;
                    s.muted = mu;
                    s.deafened = d;
                });
                *a.music.lock().unwrap() = members.values().filter(|m| m.device == crate::music::DEVICE).map(|m| m.id).collect();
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

        self.others_cameras(ctx, &client, &members, me);
        // Streams being watched: start, resize or retire their decoders.
        let mut wanted: Vec<(u32, StreamInfo)> = self
            .watching
            .iter()
            .filter_map(|u| members.get(u).and_then(|m| m.stream.clone()).map(|s| (*u, s)))
            .collect();
        let gone: Vec<u32> = self.watching.iter().copied().filter(|u| !wanted.iter().any(|(w, _)| w == u)).collect();
        for u in gone {
            self.watching.remove(&u);
            self.cue(Cue::StreamLeave);
            if self.focus_stream == Some(u) {
                self.focus_stream = None;
                if !self.in_away {
                    self.leave_full_screen();
                }
            }
            self.zooms.remove(&u);
        }
        let live_preview = !(self.away.is_some() && !self.in_away) && self.settings.show_preview && self.share.as_ref().map_or(false, |s| s.phase() == SharePhase::Live);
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
                if attempt > 5 {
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
        drop(video);
        self.pops_upkeep(ctx);
    }

    /// Desktop notifications and a chime for new messages, as chosen in the settings.
    fn notifications(&mut self, ctx: &egui::Context, client: &Client, members: &std::collections::BTreeMap<u32, Member>, on_screen: bool) {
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
            // Not on screen at all.
            _ if !on_screen => u32::MAX,
            MainView::Call(id) => id,
            MainView::Text => current,
            MainView::Stage => u32::MAX,
        };
        let mut chimed = false;
        for m in incoming {
            let mention = !me.is_empty() && m.text.to_lowercase().contains(&format!("@{me}"));
            if self.settings.notify == NotifyMode::Mentions && !mention && !client.is_dm() {
                continue;
            }
            if focused && m.channel == viewing {
                continue;
            }
            if self.settings.notify_sound && !chimed {
                self.play_cue(Cue::Message);
                chimed = true;
            }
            if !focused {
                let body = if m.text.is_empty() {
                    m.attachment.as_ref().map(|a| format!("sent {}", a.name)).unwrap_or_default()
                } else {
                    m.text.chars().take(140).collect()
                };
                let who = members.get(&m.author).map(|x| x.name().to_string()).unwrap_or(m.author_name.clone());
                desktop_notify(if client.is_dm() { who } else { format!("{who} · {server}") }, body);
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
        // One call at a time: joining this one leaves the one on the other server.
        let quiet = std::mem::replace(&mut self.quiet_leave, true);
        self.end_away();
        self.quiet_leave = quiet;
        // Nobody there sees you before you say so.
        self.cam.on = false;
        self.big_camera = None;
        self.my_call = Some(channel);
        self.cue(Cue::CallJoin);
        self.joined_at = Instant::now();
        client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
        client.send(&C2S::JoinCall { channel });
        self.view = MainView::Call(channel);
    }

    fn leave_call(&mut self, client: &Client) {
        self.cam.on = false;
        if let Some(s) = self.share.take() {
            s.stop();
        }
        if self.my_call.take().is_some() {
            self.cue(Cue::CallLeave);
        }
        client.send(&C2S::LeaveCall);
    }

    /// Hearth's window as the desktop's portals know it, so a file or screen picker opens on top
    /// of the window instead of (on KDE) possibly behind it.
    pub(super) fn parent_window(&self) -> Option<ashpd::WindowIdentifier> {
        let (w, d) = self.window_handles?;
        let rt = crate::client::desk().ok()?;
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
        // Already in its own window: bring that to the front.
        if self.pops.contains_key(&user) {
            if let Some(c) = &self.client {
                let id = egui::ViewportId::from_hash_of(("stream", &c.addr, user));
                self.ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
            }
            return;
        }
        if let Some(c) = &self.client {
            if self.watching.insert(user) {
                self.decoder_attempts.remove(&user);
                c.send(&C2S::Watch { user });
                self.cue(Cue::StreamJoin);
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
        if self.watching.remove(&user) {
            self.cue(Cue::StreamLeave);
        }
        self.zooms.remove(&user);
        if self.focus_stream == Some(user) {
            self.focus_stream = None;
            if !self.in_away {
                self.leave_full_screen();
            }
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        if let Some(c) = &self.client {
            let mut s = c.shared.lock().unwrap();
            while let Some((t, at)) = s.notices.pop_front() {
                self.toasts.push(Toast { text: t, at });
            }
        }
        if let Some(c) = self.away.as_ref().and(self.call_client()) {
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
                        .fill(c_card())
                        .stroke(Stroke::new(1.0, c_accent_dark()))
                        .corner_radius(corner(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(380.0);
                            ui.label(&t.text);
                        });
                    ui.add_space(6.0);
                }
            });
    }

    /// Test hooks: open a private conversation with someone on the server on screen
    /// (HEARTH_TEST_DM=FRAME:NAME), and write messages (HEARTH_TEST_SAY=FRAME:TEXT|FRAME:TEXT…).
    fn test_talk(&mut self) {
        if self.screenshot.is_none() {
            return;
        }
        let Some(c) = self.client.clone().filter(|c| c.status() == ConnStatus::Connected) else { return };
        if std::mem::take(&mut self.test_customize) {
            self.open_customize();
        }
        if std::mem::take(&mut self.test_guests) {
            self.open_guests(self.test_invite);
        }
        let due = |l: &str| l.split_once(':').and_then(|(f, t)| Some((f.parse::<u32>().ok()?, t.to_string())));
        if let Some((f, name)) = std::env::var("HEARTH_TEST_DM").ok().and_then(|l| due(&l)) {
            if self.frames == f {
                let m = c.shared.lock().unwrap().members.values().find(|m| m.name() == name).cloned();
                match m.as_ref().and_then(crate::dm::open_with) {
                    Some(id) => self.open_chat(&id),
                    None => eprintln!("test: nobody called {name} to message"),
                }
            }
        }
        for (f, text) in std::env::var("HEARTH_TEST_SAY").unwrap_or_default().split('|').filter_map(due) {
            if self.frames == f {
                let ch = c.shared.lock().unwrap().current_channel;
                let (text, emojis) = self.with_emojis(&text);
                c.send(&C2S::Send { channel: ch, text, emojis, sticker: None });
            }
        }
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
        self.setup_upkeep(&ctx);
        self.soundboard_upkeep(&ctx);
        self.music_upkeep();
        self.cue_upkeep(&ctx);
        self.camera_upkeep(&ctx);
        self.update_upkeep(&ctx);
        self.game_upkeep(&ctx);
        self.test_talk();
        if let Some((f, i)) = self.test_play {
            if self.frames >= f {
                self.test_play = None;
                if let Some(c) = self.settings.sounds.get(i).cloned() {
                    self.play_board_sound(&ctx, &c);
                }
            }
        }

        let look = self.server_look();
        Theme::from_look(&look).apply(&ctx);
        if self.playing.on {
            self.game_bar(ui);
            return;
        }
        self.camera_window(&ctx);
        let status = self.client.as_ref().map(|c| c.status());
        let full = self.theater && self.view == MainView::Stage && self.page.is_none();
        let setting_up = status.is_none() && (self.setup_is_page() || self.setup_undecided);
        // Behind everything. Nothing moves, and nothing shines through, behind a stream.
        let all = ui.max_rect();
        let watching = self.page.is_none() && self.view == MainView::Stage && status.is_some();
        let style = self.style_now();
        let moving = self.moving(&ctx);
        self.material.follow(&ctx);
        if let (Some(s), true, false) = (style, moving, watching) {
            if let Some(n) = self.material.play(&ctx, ui.layer_id(), all, s) {
                self.letter = Some(n as usize);
            }
        }
        if let Some(s) = style {
            self.material.scene(ui, all, s, moving, watching);
            if self.material.stirred(&ctx) && moving && !watching {
                ctx.request_repaint();
            } else if moving && !watching {
                // Slow enough that 30 pictures a second look smooth.
                ctx.request_repaint_after(Duration::from_millis(33));
            }
        } else if theme().over_background && !watching {
            self.paint_look(ui, all, &look, 0.0);
        } else {
            ui.painter().rect_filled(all, CornerRadius::ZERO, c_main());
        }
        if !full {
            self.update_bar(ui);
        }
        if !full && !setting_up {
            egui::Panel::left("rail")
                .exact_size(72.0)
                .resizable(false)
                .frame(Frame::new().fill(over(c_rail())).inner_margin(Margin::symmetric(0, 10)))
                .show(ui, |ui| self.rail(ui));
            self.call_bar(ui);
        }
        match status {
            _ if self.page.is_some() && !setting_up => self.page_view(ui),
            None => {
                egui::CentralPanel::default().frame(Frame::new().fill(if theme().styled && !setting_up { Color32::TRANSPARENT } else { c_main_bg() })).show(ui, |ui| {
                    if self.setup_is_page() {
                        self.setup_page(ui)
                    } else if self.setup_undecided {
                        self.setup_waiting(ui)
                    } else {
                        self.home(ui)
                    }
                });
            }
            Some(ConnStatus::Connected) => self.server_view(ui, full),
            Some(s) => self.connection_screen(ui, s),
        }
        self.on_call_server(|s| s.golive_window(&ctx));
        if !self.test_people.is_empty() {
            self.test_stream_window(&ctx);
        } else {
            self.on_call_server(|s| s.test_stream_window(&ctx));
        }
        self.on_call_server(|s| s.music_window(&ctx));
        self.settings_window(&ctx);
        self.crop_window(&ctx);
        self.server_settings_window(&ctx);
        self.member_window(&ctx);
        self.guests_window(&ctx);
        self.picker_window(&ctx);
        self.maker_window(&ctx);
        self.ringing(&ctx);
        self.host_edit_window(&ctx);
        self.host_remove_window(&ctx);
        self.invite_window(&ctx);
        self.network_window(&ctx);
        self.check_window(&ctx);
        self.image_window(&ctx);
        self.letter_window(&ctx);
        self.drop_overlay(&ctx);
        self.toasts(&ctx);
        if let Some(s) = style {
            self.material.dress(&ctx, ui.layer_id(), s, moving);
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        if self.playing.on { [0.0; 4] } else { [0.0, 0.0, 0.0, 1.0] }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Test hook: drag from x=A to x=B (HEARTH_TEST_DRAG=A:B[:Y[:F]], at height Y from frame F on;
        // without them, the channel list's edge).
        if self.screenshot.is_none() {
            return;
        }
        // Test hook: click at X:Y on frame F (HEARTH_TEST_CLICK=F:X:Y, several separated by ","), or
        // turn the wheel there (F:X:Y:AMOUNT). A "w" in front: in a stream's own window ("c": close it).
        let root = raw.viewport_id == egui::ViewportId::ROOT;
        for e in std::mem::take(&mut self.test_release) {
            if e.0 == root {
                raw.events.push(e.1);
            } else {
                self.test_release.push(e);
            }
        }
        if let Ok(list) = std::env::var("HEARTH_TEST_CLICK") {
            for (n, c) in list.split(',').enumerate() {
                let window = c.starts_with(['w', 'c']);
                let v: Vec<f32> = c.trim_start_matches(['w', 'c']).split(':').filter_map(|x| x.parse().ok()).collect();
                if v.len() < 3 || window == root || self.frames < v[0] as u32 || !self.test_done.insert(n) {
                    continue;
                }
                if c.starts_with('c') {
                    if let Some(w) = raw.viewports.get_mut(&raw.viewport_id) {
                        w.events.push(egui::ViewportEvent::Close);
                    }
                    continue;
                }
                let pos = egui::pos2(v[1], v[2]);
                raw.events.push(egui::Event::PointerMoved(pos));
                if let Some(a) = v.get(3) {
                    raw.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, *a), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Trackpad, modifiers: Default::default() });
                } else {
                    let ev = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                    raw.events.push(ev(true));
                    self.test_release.push((root, ev(false)));
                }
            }
        }
        if !root {
            return;
        }
        let drag: Vec<f32> = std::env::var("HEARTH_TEST_DRAG").unwrap_or_default().split(':').filter_map(|x| x.parse().ok()).collect();
        let [a, b, ..] = drag[..] else { return };
        let y = drag.get(2).copied().unwrap_or(400.0);
        let from = drag.get(3).map_or(30, |f| *f as u32);
        let f = (self.frames + 30).saturating_sub(from);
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
        crate::overlay::stop();
        self.end_check();
        self.settings.save();
        self.quiet_leave = true;
        // Give the music player a moment to clear away its songs.
        if let Some(gone) = self.music.take().map(|p| p.gone.clone()) {
            let t = Instant::now();
            while gone.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.end_away();
        self.disconnect();
        for c in self.every_client() {
            c.disconnect();
        }
    }
}
