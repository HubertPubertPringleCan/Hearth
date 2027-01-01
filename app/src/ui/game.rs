//! Game mode: the whole window shrinks to a small bar with the people in your call, their screens
//! and the buttons you picked. It stays over the game, can be dragged anywhere and made any size,
//! and every game can have its own. Arranged in Settings → Game mode. How the window gets over a
//! game, and how Hearth knows there is one, is in `overlay`.

use super::*;
use crate::overlay;
use egui::{pos2, CornerRadius, CursorIcon, Rect, Vec2, ViewportCommand};
use serde::{Deserialize, Serialize};

/// Something in the bar.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Piece {
    People,
    Screens,
    Mic,
    Deafen,
    Camera,
    Share,
    Leave,
    Soundboard,
    /// One sound of the soundboard, by its file.
    Sound(String),
    Music,
    PauseSong,
    SkipSong,
    Quieter,
    Louder,
    Hush,
    Call,
    Ping,
    Unread,
    Clock,
    Arrange,
    Hearth,
}

/// What can be put in: the piece, its icon, and what it does.
const PIECES: [(Piece, &str, &str); 20] = [
    (Piece::People, "👥", "People: everyone in the call. Click one to mute them for yourself, scroll to change how loud they are"),
    (Piece::Screens, "📺", "Screens: shared screens and cameras. Click one to start or stop watching"),
    (Piece::Mic, "🎤", "Mute your microphone"),
    (Piece::Deafen, "🎧", "Deafen: hear nothing"),
    (Piece::Camera, "📷", "Your camera, on or off"),
    (Piece::Share, "🖥", "Share your screen, with the quality used last"),
    (Piece::Leave, "✆", "Leave the call"),
    (Piece::Quieter, "🔉", "Everyone quieter"),
    (Piece::Louder, "🔊", "Everyone louder"),
    (Piece::PauseSong, "⏸", "Pause or go on with the music"),
    (Piece::SkipSong, "⏭", "Next song"),
    (Piece::Music, "🎶", "Open the music window (in the full Hearth)"),
    (Piece::Soundboard, "🎵", "Open the soundboard (in the full Hearth)"),
    (Piece::Hush, "🔔", "Notifications, on or off"),
    (Piece::Unread, "💬", "Unread messages. Click to read them in the full Hearth"),
    (Piece::Call, "🏷", "The call's name"),
    (Piece::Ping, "📶", "How long your connection takes"),
    (Piece::Clock, "🕐", "What time it is"),
    (Piece::Arrange, "✏", "Arrange this bar"),
    (Piece::Hearth, "🔥", "Back to the full Hearth"),
];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Placed {
    pub what: Piece,
    /// Where, when placed by hand: left, top, width, height as parts of the bar.
    #[serde(default)]
    pub at: [f32; 4],
}

/// A bar: its size and place, and what's in it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Bar {
    pub size: [f32; 2],
    /// From the corner of the screen the game is on.
    pub place: Option<[f32; 2]>,
    pub pieces: Vec<Placed>,
    /// The pieces were placed by hand. Otherwise they're lined up to fit whatever size the bar has.
    pub by_hand: bool,
    /// How solid the background is, in percent.
    pub solid: u8,
    pub names: bool,
    /// Only people who are talking right now.
    pub talking: bool,
    /// Your own bubble too.
    pub me: bool,
    pub cameras: bool,
}

const NO_PLACE: [f32; 4] = [0.0; 4];
pub const LEAST: [f32; 2] = [44.0, 30.0];
const MOST: [f32; 2] = [1400.0, 1000.0];

fn with(size: [f32; 2], pieces: &[Piece]) -> Bar {
    Bar { size, pieces: pieces.iter().map(|p| Placed { what: p.clone(), at: NO_PLACE }).collect(), ..Default::default() }
}

impl Default for Bar {
    fn default() -> Self {
        use Piece::*;
        let pieces = [People, Screens, Mic, Deafen, Share, Leave, Hearth];
        Bar {
            size: [460.0, 52.0],
            place: None,
            pieces: pieces.into_iter().map(|what| Placed { what, at: NO_PLACE }).collect(),
            by_hand: false,
            solid: 75,
            names: false,
            talking: false,
            me: true,
            cameras: true,
        }
    }
}

/// Bars to start from.
fn ready_made() -> [(&'static str, Bar); 5] {
    use Piece::*;
    [
        ("Bar", Bar::default()),
        ("Column", with([56.0, 380.0], &[People, Screens, Mic, Deafen, Share, Leave, Hearth])),
        ("Only people", with([240.0, 44.0], &[People])),
        ("Names", Bar { names: true, ..with([420.0, 76.0], &[People, Mic, Deafen, Hearth]) }),
        ("Screens", with([340.0, 280.0], &[Screens, People, Mic, Deafen, Camera, Leave, Hearth])),
    ]
}

impl Bar {
    /// Within what can be shown, whatever a settings file says.
    fn clean(&mut self) {
        for i in 0..2 {
            let v = self.size[i];
            self.size[i] = if v.is_finite() { v.clamp(LEAST[i], MOST[i]).round() } else { Bar::default().size[i] };
        }
        self.solid = self.solid.min(100);
        for p in &mut self.pieces {
            if p.at.iter().any(|v| !v.is_finite()) {
                p.at = NO_PLACE;
            }
            let [x, y, w, h] = p.at;
            let (w, h) = (w.clamp(0.01, 1.0), h.clamp(0.01, 1.0));
            p.at = [x.clamp(0.0, 1.0 - w), y.clamp(0.0, 1.0 - h), w, h];
        }
    }

    fn size(&self) -> Vec2 {
        vec2(self.size[0], self.size[1])
    }

    fn has(&self, what: &Piece) -> bool {
        self.pieces.iter().any(|p| p.what == *what)
    }

    /// Where every piece goes, with so many people and screens to show (no screens take no room).
    fn places(&self, counts: (usize, usize)) -> Vec<Rect> {
        let size = self.size();
        if self.by_hand {
            return self.pieces.iter().map(|p| Rect::from_min_size(pos2(p.at[0] * size.x, p.at[1] * size.y), vec2(p.at[2] * size.x, p.at[3] * size.y))).collect();
        }
        line_up(&self.pieces, size, counts)
    }

    /// From now on the pieces stay where they are.
    fn fix(&mut self, counts: (usize, usize)) {
        if self.by_hand {
            return;
        }
        let (size, places) = (self.size(), self.places(counts));
        for (p, r) in self.pieces.iter_mut().zip(places) {
            p.at = [r.left() / size.x, r.top() / size.y, r.width() / size.x, r.height() / size.y];
        }
        self.by_hand = true;
        self.clean();
    }

    fn add(&mut self, what: Piece) {
        let size = self.size();
        // Placed by hand, a new piece starts in the middle.
        let want = match what {
            Piece::People => vec2(size.x * 0.4, size.y * 0.8),
            Piece::Screens => vec2(size.x * 0.5, size.y * 0.6),
            _ => Vec2::splat(size.min_elem().min(44.0) * 0.8),
        };
        let (w, h) = (want.x / size.x, want.y / size.y);
        self.pieces.push(Placed { what, at: [0.5 - w / 2.0, 0.5 - h / 2.0, w, h] });
    }
}

const PAD: f32 = 5.0;
const GAP: f32 = 4.0;
/// Buttons that line themselves up don't get larger than this.
const BUTTON: f32 = 42.0;

/// Line the pieces up in a bar of any shape: along its long side, in the order they're in.
/// Buttons stay together (in several rows when that makes them larger), people and screens share
/// what's left, each by how many there are.
fn line_up(pieces: &[Placed], size: Vec2, (people, tiles): (usize, usize)) -> Vec<Rect> {
    let wide = size.x > size.y * 1.6;
    // Work along `l` and across `s`; a tall bar is the same thing on its side.
    let (l, s) = if wide { (size.x, size.y) } else { (size.y, size.x) };
    let (l, s) = ((l - 2.0 * PAD).max(1.0), (s - 2.0 * PAD).max(1.0));
    // How long a row of them would like to be.
    let abreast = ((s + GAP) / 64.0).max(1.0) as usize;
    let bubble = if abreast > 1 { 60.0 } else { s };
    let shape = if wide { 16.0 / 9.0 } else { 9.0 / 16.0 };
    let weight = |p: &Piece| match p {
        Piece::People => people.max(1).div_ceil(abreast) as f32 * (bubble + GAP),
        Piece::Screens => tiles as f32 * (s * shape + GAP),
        _ => 0.0,
    };
    let button = |p: &Piece| !matches!(p, Piece::People | Piece::Screens);
    let n = pieces.iter().filter(|p| button(&p.what)).count();
    let total: f32 = pieces.iter().map(|p| weight(&p.what)).sum();
    let room = if total > 0.0 { l * 0.62 } else { l };
    // When it doesn't all fit, buttons and people get smaller together.
    let full = BUTTON.min(s);
    let long = n.div_ceil(((s + GAP) / (full + GAP)).max(1.0) as usize) as f32 * (full + GAP) + total;
    let most = (full * (l / long.max(1.0)).min(1.0)).max(full.min(22.0));
    // How many go across, and how large they get.
    let side = |across: usize| {
        let along = n.div_ceil(across) as f32;
        ((s - GAP * (across - 1) as f32) / across as f32).min((room + GAP) / along - GAP).min(most)
    };
    let across = (1..=n.max(1)).fold(1, |best, a| if side(a) > side(best) + 0.5 || (side(a) >= most - 0.5 && !wide) { a } else { best });
    let side = side(across).max(4.0);
    let rows = n.div_ceil(across);
    let buttons = if n > 0 { rows as f32 * (side + GAP) - GAP } else { 0.0 };
    let groups = (n > 0) as usize + pieces.iter().filter(|p| weight(&p.what) > 0.0).count();
    let free = (l - buttons - (groups.max(1) - 1) as f32 * (GAP + 2.0)).max(0.0);
    // With nobody to share with, the buttons sit in the middle.
    let mut at = PAD + if total == 0.0 { free / 2.0 } else { 0.0 };
    let place = |a: f32, c: f32, la: f32, lc: f32| {
        if wide {
            Rect::from_min_size(pos2(a, c), vec2(la, lc))
        } else {
            Rect::from_min_size(pos2(c, a), vec2(lc, la))
        }
    };
    let (mut start, mut k) = (None, 0);
    pieces
        .iter()
        .map(|p| {
            if button(&p.what) {
                let from = *start.get_or_insert_with(|| {
                    let from = at;
                    at += buttons + GAP + 2.0;
                    from
                });
                let (row, col) = (k / across, k % across);
                k += 1;
                let here = if row == rows - 1 { n - row * across } else { across } as f32;
                let left = PAD + (s - here * (side + GAP) + GAP) / 2.0;
                place(from + row as f32 * (side + GAP), left + col as f32 * (side + GAP), side, side)
            } else {
                let w = weight(&p.what);
                if w == 0.0 {
                    return place(at.min(PAD + l), PAD, 0.0, 0.0);
                }
                let len = free * w / total;
                let r = place(at, PAD, len, s);
                at += len + GAP + 2.0;
                r
            }
        })
        .collect()
}

/// Round pictures in a space: as large as they can be (up to `most`), in rows, in the middle.
fn bubbles(space: Rect, n: usize, most: f32, below: f32) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let side = |cols: usize| {
        let rows = n.div_ceil(cols) as f32;
        ((space.width() + GAP) / cols as f32 - GAP).min((space.height() + GAP) / rows - GAP - below).min(most)
    };
    let cols = (1..=n).fold(1, |b, c| if side(c) > side(b) { c } else { b });
    let d = side(cols).max(6.0);
    let rows = n.div_ceil(cols);
    let top = space.center().y - (rows as f32 * (d + below + GAP) - GAP) / 2.0;
    (0..n)
        .map(|i| {
            let here = if i / cols == rows - 1 { n - i / cols * cols } else { cols } as f32;
            let left = space.center().x - (here * (d + GAP) - GAP) / 2.0;
            Rect::from_min_size(pos2(left + (i % cols) as f32 * (d + GAP), top + (i / cols) as f32 * (d + below + GAP)), vec2(d, d))
        })
        .collect()
}

/// What's remembered for one game.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct ForGame {
    pub key: String,
    pub name: String,
    /// Its own bar; otherwise the one for every game.
    pub bar: Option<Bar>,
    /// What you said about it: a game, or not one. Otherwise Hearth's guess counts.
    pub game: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct GameMode {
    /// Shrink by itself when a game comes to the front.
    pub auto: bool,
    pub calls_only: bool,
    pub bar: Bar,
    pub games: Vec<ForGame>,
    /// Can't be dragged or resized by accident.
    pub locked: bool,
    /// Clicks go to the game.
    pub through: bool,
}

impl Default for GameMode {
    fn default() -> Self {
        GameMode { auto: true, calls_only: true, bar: Bar::default(), games: Vec::new(), locked: false, through: false }
    }
}

impl GameMode {
    fn of(&self, key: Option<&str>) -> Option<&ForGame> {
        self.games.iter().find(|g| Some(g.key.as_str()) == key)
    }

    fn entry(&mut self, key: &str, name: &str) -> &mut ForGame {
        let i = self.games.iter().position(|g| g.key == key).unwrap_or_else(|| {
            self.games.push(ForGame { key: key.into(), name: name.into(), ..Default::default() });
            self.games.len() - 1
        });
        &mut self.games[i]
    }

    /// The bar for a game (or for every game).
    pub fn bar(&self, key: Option<&str>) -> &Bar {
        self.of(key).and_then(|g| g.bar.as_ref()).unwrap_or(&self.bar)
    }

    /// The same, to change it: a game gets its own as soon as something changes in it.
    fn bar_mut(&mut self, game: Option<&(String, String)>) -> &mut Bar {
        match game {
            None => &mut self.bar,
            Some((key, name)) => {
                let bar = self.bar.clone();
                self.entry(key, name).bar.get_or_insert(bar)
            }
        }
    }

    /// What the user said is a game, and what isn't.
    fn said(&self) -> (Vec<String>, Vec<String>) {
        let of = |v: bool| self.games.iter().filter(|g| g.game == Some(v)).map(|g| g.key.clone()).collect();
        (of(true), of(false))
    }
}

/// How the window was before it became the bar.
#[derive(Clone, Copy, Default)]
struct Before {
    size: Vec2,
    at: Option<[f32; 2]>,
    large: bool,
    hidden: bool,
}

/// What game mode remembers while Hearth runs.
#[derive(Default)]
pub(super) struct Playing {
    pub(super) on: bool,
    /// Turned on with a button, not by a game.
    by_hand: bool,
    /// The turn (see `overlay::Desk`) at which the user went back to the full window.
    left: u64,
    /// The game the bar is for: its key and name, and its screen.
    game: Option<(String, String)>,
    out: [f32; 4],
    before: Before,
    /// Frames since the window was last asked to change, and how often it was.
    asked: (u32, u32),
    /// The same for its place.
    placed: (u32, u32),
    /// On the way back to the old size.
    returning: bool,
    /// Being dragged: where it was taken, and where on the screen it is.
    grab: Option<([f32; 2], [f32; 2])>,
    sizing: Option<Vec2>,
    /// Settings: whose bar is on the page, which piece is picked, and what's being dragged.
    editing: Option<(String, String)>,
    picked: Option<usize>,
    tested: bool,
}

/// Someone to draw.
struct Who {
    id: u32,
    key: String,
    profile: Profile,
    name: String,
    level: f32,
    icon: &'static str,
    me: bool,
}

#[derive(Clone)]
struct Tile {
    id: u32,
    name: String,
    screen: bool,
    me: bool,
}

/// What a piece shows right now.
struct Face {
    text: String,
    fill: Option<Color32>,
    on: bool,
}

impl HearthApp {
    fn bar(&self) -> Bar {
        let mut b = self.settings.game.bar(self.playing.game.as_ref().map(|g| g.0.as_str())).clone();
        b.clean();
        b
    }

    /// Whether others' cameras are on screen in the bar.
    pub(super) fn bar_shows_cameras(&self) -> bool {
        self.playing.on && {
            let b = self.bar();
            b.cameras && b.has(&Piece::Screens)
        }
    }

    /// Every frame: is there a game, and what should the window be?
    pub(super) fn game_upkeep(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_none() || std::env::var_os("HEARTH_TEST_KWIN").is_some() {
            use raw_window_handle::{RawDisplayHandle as D, RawWindowHandle as W};
            let wayland = match self.window_handles {
                Some((W::Wayland(w), D::Wayland(d))) => Some((d.display.as_ptr(), w.surface.as_ptr())),
                _ => None,
            };
            overlay::start(ctx, wayland);
        }
        if self.frames < 2 {
            ctx.send_viewport_cmd(ViewportCommand::Transparent(false));
        }
        overlay::pointer();
        let desk = overlay::desk();
        let g = &self.settings.game;
        let (yes, no) = g.said();
        let games: Vec<&overlay::Seen> = desk.windows.values().filter(|w| w.counts(&yes, &no)).collect();
        let front = games.iter().find(|w| w.id == desk.front);
        let ready = g.auto && (!g.calls_only || self.call_addr().is_some()) && self.crop.is_none();
        overlay::want((ready && !self.playing.on).then_some((yes.clone(), no.clone())));
        if let Some(w) = front {
            let now = (w.key(), w.name());
            if self.playing.out != w.out || self.playing.game.as_ref().is_none_or(|g| g.0 != now.0) {
                (self.playing.out, self.playing.game) = (w.out, Some(now));
                (self.playing.asked, self.playing.placed) = ((0, 0), (0, 0));
                if self.playing.on {
                    self.put_bar(ctx);
                }
            }
            if ready && !self.playing.on && desk.turns != self.playing.left {
                self.enter_bar(ctx, false);
            }
        }
        if self.playing.on && !self.playing.by_hand && games.is_empty() {
            self.leave_bar(ctx, false);
        }
        if !self.playing.on && games.is_empty() {
            self.playing.game = None;
        }
        if crate::tray::take_game_request() {
            self.toggle_bar(ctx);
        }
        // Test hook: HEARTH_OPEN=game shrinks the window (in the call, if it's joining one).
        if !self.playing.tested && self.frames > 12 && std::env::var("HEARTH_OPEN").as_deref() == Ok("game") {
            self.playing.tested = true;
            self.enter_bar(ctx, true);
        }
        self.settle(ctx);
    }

    pub(super) fn toggle_bar(&mut self, ctx: &egui::Context) {
        if self.playing.on {
            self.leave_bar(ctx, true);
        } else {
            self.enter_bar(ctx, true);
        }
    }

    /// The 🎮 at the bottom of the rail: shrink now (right-click: arrange the bar).
    pub(super) fn game_button(&mut self, ui: &mut Ui) {
        let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 32.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Game mode"));
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(rect, corner(8), c_hover());
        }
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "🎮", FontId::proportional(17.0), c_muted());
        let resp = resp.on_hover_text("Game mode: shrink to a small bar over your game\nRight-click to arrange the bar");
        if resp.clicked() {
            let ctx = ui.ctx().clone();
            self.enter_bar(&ctx, true);
        } else if resp.secondary_clicked() {
            self.open_settings(SettingsTab::Game);
        }
    }

    fn enter_bar(&mut self, ctx: &egui::Context, by_hand: bool) {
        self.leave_full_screen();
        let p = &mut self.playing;
        if !p.returning {
            let v = ctx.input(|i| i.viewport().clone());
            let size = ctx.content_rect().size();
            p.before = Before {
                size: if size.x < SMALLEST[0] { vec2(1280.0, 800.0) } else { size },
                at: overlay::desk().own.map(|o| o.0).or(v.outer_rect.map(|r| [r.min.x, r.min.y])),
                large: v.maximized.unwrap_or(false),
                hidden: overlay::take_was_hidden() | crate::tray::unhide(),
            };
        }
        if p.game.is_none() {
            p.out = overlay::desk().own.map(|o| o.1).unwrap_or_default();
        }
        (p.on, p.by_hand, p.returning, p.asked, p.placed) = (true, by_hand, false, (0, 0), (0, 0));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(ViewportCommand::Transparent(true));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(LEAST.into()));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(self.settings.game.through));
        overlay::over(true);
        self.put_bar(ctx);
    }

    /// Back to the full window. `come`: in front of the game, because the user asked for it.
    pub(super) fn leave_bar(&mut self, ctx: &egui::Context, come: bool) {
        let p = &mut self.playing;
        (p.on, p.returning, p.asked, p.placed, p.grab, p.sizing) = (false, true, (0, 0), (0, 0), None, None);
        p.left = overlay::desk().turns;
        ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
        ctx.send_viewport_cmd(ViewportCommand::Transparent(false));
        ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(p.before.size));
        overlay::over(false);
        if come {
            let ctx = ctx.clone();
            std::thread::spawn(move || crate::tray::come_forward(&ctx));
        } else if p.before.hidden {
            std::thread::spawn(crate::tray::hide_window);
        }
        ctx.request_repaint();
    }

    /// Put the bar where it belongs: on the game's screen, and never outside it.
    fn put_bar(&mut self, ctx: &egui::Context) {
        let b = self.bar();
        let out = self.playing.out;
        let size = b.size() * ctx.zoom_factor();
        let at = self.place_of(&b, size);
        if !overlay::place(out[0] + at[0], out[1] + at[1]) && b.place.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(out[0] + at[0], out[1] + at[1]) / ctx.zoom_factor()));
        }
    }

    /// The desktop has the last word on sizes, and takes its time: ask until it's right. Then the
    /// place: KWin moves windows around while their size changes.
    fn settle(&mut self, ctx: &egui::Context) {
        let p = &self.playing;
        if !(p.on || p.returning) {
            return;
        }
        let b = self.bar();
        let want = if p.on { b.size() } else { p.before.size };
        let to = if !p.on {
            p.before.at.filter(|_| !p.before.large)
        } else if overlay::can_place() {
            let at = self.place_of(&b, b.size() * ctx.zoom_factor());
            Some([p.out[0] + at[0], p.out[1] + at[1]])
        } else {
            None
        };
        let p = &mut self.playing;
        let busy = p.grab.is_some() || p.sizing.is_some();
        let right = (ctx.content_rect().size() - want).abs().max_elem() < 1.5;
        p.asked.0 += 1;
        if !right && p.asked.1 < 25 {
            if p.asked.0 > 4 || p.asked.1 == 0 {
                p.asked = (0, p.asked.1 + 1);
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(want));
            }
            p.placed = (0, 0);
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }
        // (After that, look now and then whether it's still there.)
        if busy || p.placed.1 > 6 || overlay::placing() {
            return;
        }
        p.placed.0 += 1;
        if p.placed.0 >= 8 {
            p.placed = (0, p.placed.1 + 1);
            if let Some(to) = to {
                if !overlay::can_place() {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(to.into()));
                    p.placed.1 = 7;
                } else if overlay::desk().now.is_none_or(|n| (n[0] - to[0]).abs().max((n[1] - to[1]).abs()) > 1.0) {
                    overlay::place_exactly(to[0], to[1]);
                }
            }
            if p.placed.1 > 6 && !p.on {
                p.returning = false;
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(SMALLEST.into()));
                if p.before.large {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    // ------------------------------------------------------------ the bar

    pub(super) fn game_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let area = ui.max_rect();
        let b = self.bar();
        // Still the old size: nothing yet, rather than a flash of something stretched.
        let large = area.width() > b.size[0] * 1.5 + 60.0 || area.height() > b.size[1] * 1.5 + 60.0;
        if large && self.playing.asked.1 < 25 {
            return;
        }
        // (Some desktops give windows the size they like: then the bar is in a corner of it.)
        let area = if large { Rect::from_min_size(area.min, b.size()) } else { area };
        let back = c_panel().gamma_multiply(b.solid as f32 / 100.0);
        ui.painter().rect_filled(area, corner(12), back);
        let locked = self.settings.game.locked;
        let whole = ui.interact(area, egui::Id::unique("game-bar"), Sense::click_and_drag());
        let mut dragged = whole.drag_started();
        if whole.double_clicked() {
            self.leave_bar(&ctx, true);
            return;
        }
        if whole.secondary_clicked() {
            self.arrange_bar(&ctx);
            return;
        }
        let act = self.on_call_server(|s| s.bar_pieces(ui, area, &b, true, &mut dragged));
        if let Some(act) = act {
            self.on_call_server(|s| s.press(&ctx, &act));
            match act {
                Piece::Hearth | Piece::Arrange | Piece::Music | Piece::Soundboard | Piece::Unread => self.open_from_bar(&ctx, &act),
                _ => {}
            }
        }
        if !locked && self.playing.on {
            self.size_bar(ui, area, &mut dragged);
            self.move_bar(&ctx, dragged, &b);
        }
        self.bar_ringing(ui, area);
        // Something went wrong, or there's news: on top for a moment.
        if let Some(t) = self.toasts.last().filter(|t| t.at.elapsed() < Duration::from_secs(4)) {
            let g = ui.painter().layout(t.text.clone(), FontId::proportional(11.0), c_text(), area.width() - 12.0);
            let r = Rect::from_min_size(area.min, vec2(area.width(), (g.size().y + 8.0).min(area.height())));
            ui.painter().rect_filled(r, corner(10), c_card());
            ui.painter().with_clip_rect(r).galley(area.min + vec2(6.0, 4.0), g, c_text());
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        ctx.request_repaint_after(Duration::from_millis(150));
    }

    /// The corner it's resized by: seen when the mouse is in the bar.
    fn size_bar(&mut self, ui: &mut Ui, area: Rect, dragged: &mut bool) {
        let ctx = ui.ctx().clone();
        let r = Rect::from_min_max(area.max - vec2(13.0, 13.0), area.max);
        let resp = ui.interact(r, egui::Id::unique("game-bar-size"), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ctx.set_cursor_icon(CursorIcon::ResizeNwSe);
        }
        if ctx.input(|i| i.pointer.has_pointer()) {
            let color = if resp.hovered() || resp.dragged() { c_text() } else { c_muted() };
            for d in [4.0, 8.0] {
                ui.painter().line_segment([area.max - vec2(d + 2.0, 3.0), area.max - vec2(3.0, d + 2.0)], Stroke::new(1.3, color));
            }
        }
        if resp.drag_started() {
            *dragged = false;
            let at = ctx.input(|i| i.pointer.press_origin()).unwrap_or(area.max);
            self.playing.sizing = Some(area.max - at);
        }
        // (The other corner stays put, so the pointer says how large it should be.)
        if let (Some(off), Some(p)) = (self.playing.sizing, ctx.input(|i| i.pointer.latest_pos())) {
            let size = p + off - area.min;
            let game = self.playing.game.clone();
            let bar = self.settings.game.bar_mut(game.as_ref());
            if (bar.size() - size).abs().max_elem() >= 1.0 {
                bar.size = size.into();
                bar.clean();
                let size = bar.size();
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                self.playing.asked = (0, 0);
                self.unsaved = Some(Instant::now());
            }
            if !ctx.input(|i| i.pointer.any_down()) {
                self.playing.sizing = None;
                self.put_bar(&ctx);
            }
        }
    }

    fn move_bar(&mut self, ctx: &egui::Context, start: bool, b: &Bar) {
        if start && self.playing.sizing.is_none() {
            if !overlay::can_place() {
                // The desktop moves it.
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                return;
            }
            self.playing.grab = ctx.input(|i| i.pointer.press_origin()).map(|p| {
                let out = self.playing.out;
                let now = overlay::desk().now.map(|n| [n[0] - out[0], n[1] - out[1]]).unwrap_or(self.place_of(b, b.size() * ctx.zoom_factor()));
                ([p.x * ctx.zoom_factor(), p.y * ctx.zoom_factor()], now)
            });
        }
        if !overlay::can_place() {
            // On X11 a window knows where it is.
            let at = ctx.input(|i| i.viewport().outer_rect).map(|r| [r.min.x * ctx.zoom_factor(), r.min.y * ctx.zoom_factor()]);
            if let Some(at) = at.filter(|_| self.playing.asked.1 == 0 || self.playing.asked.0 > 30) {
                if b.place.is_some_and(|p| (p[0] - at[0]).abs().max((p[1] - at[1]).abs()) > 2.0) || (b.place.is_none() && ctx.input(|i| i.pointer.any_down())) {
                    self.bar_moved(at);
                }
            }
            return;
        }
        let Some((from, now)) = self.playing.grab else { return };
        ctx.set_cursor_icon(CursorIcon::Grabbing);
        // (The pointer's place is told relative to the window, which moves along with it.)
        let Some(p) = overlay::pointer().filter(|_| self.playing.on) else { return };
        let d = [p[0] - from[0], p[1] - from[1]];
        let (out, size) = (self.playing.out, b.size() * ctx.zoom_factor());
        let fit = |v: f32, room: f32| if room > 0.0 { v.clamp(0.0, room) } else { v.max(0.0) };
        let to = [fit((now[0] + d[0]).round(), out[2] - size.x), fit((now[1] + d[1]).round(), out[3] - size.y)];
        if d[0].abs().max(d[1].abs()) >= 1.0 && b.place != Some(to) {
            self.bar_moved(to);
            self.put_bar(ctx);
            overlay::moved([to[0] - now[0], to[1] - now[1]]);
            self.playing.grab = Some((from, to));
        }
        ctx.request_repaint();
        if !ctx.input(|i| i.pointer.any_down()) {
            self.playing.grab = None;
            self.playing.placed = (0, 0);
        }
    }

    /// Where a bar goes on the game's screen: where it was put, as far as that screen reaches.
    fn place_of(&self, b: &Bar, size: Vec2) -> [f32; 2] {
        let out = self.playing.out;
        let at = b.place.unwrap_or([(out[2] - size.x) / 2.0, 10.0]);
        let at = if out[2] > 0.0 { [at[0].clamp(0.0, (out[2] - size.x).max(0.0)), at[1].clamp(0.0, (out[3] - size.y).max(0.0))] } else { at };
        at.map(f32::round)
    }

    fn bar_moved(&mut self, at: [f32; 2]) {
        let game = self.playing.game.clone();
        self.settings.game.bar_mut(game.as_ref()).place = Some([at[0].round(), at[1].round()]);
        self.unsaved = Some(Instant::now());
    }

    fn arrange_bar(&mut self, ctx: &egui::Context) {
        self.playing.editing = self.playing.game.clone();
        self.leave_bar(ctx, true);
        self.open_settings(SettingsTab::Game);
    }

    /// Things there's no room for in the bar.
    fn open_from_bar(&mut self, ctx: &egui::Context, what: &Piece) {
        if *what == Piece::Arrange {
            self.arrange_bar(ctx);
            return;
        }
        self.leave_bar(ctx, true);
        match what {
            Piece::Unread if self.dm_unread() > 0 => self.open_messages(),
            Piece::Unread => {
                self.page = None;
                self.view = MainView::Text;
            }
            Piece::Soundboard => {
                if self.away.is_some() {
                    self.return_to_call();
                }
                self.page = None;
                if let Some(c) = self.my_call {
                    self.view = MainView::Call(c);
                    self.board_open = Some(true);
                }
            }
            Piece::Music => self.music_win.open = true,
            _ => {}
        }
    }

    /// Someone calls while there's only the bar: answer it there.
    fn bar_ringing(&mut self, ui: &mut Ui, area: Rect) {
        let Some(c) = crate::dm::list().into_iter().find(|c| c.ringing) else { return };
        if self.chimed.elapsed() > Duration::from_secs(3) && self.settings.notify != NotifyMode::Off {
            self.chimed = Instant::now();
            self.cue(Cue::Ring);
        }
        ui.painter().rect(area, corner(12), c_card(), Stroke::new(1.5, c_green()), egui::StrokeKind::Inside);
        let s = (area.height() - 8.0).min(area.width() / 2.0 - 8.0).clamp(18.0, 40.0);
        let mut pressed = None;
        for (i, (icon, fill)) in [("✖", c_live()), ("✆", c_go())].into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(area.right() - (s + 4.0) * (i + 1) as f32, area.bottom() - s - 4.0), Vec2::splat(s));
            let resp = ui.interact(r, egui::Id::unique(("bar-ring", i)), Sense::click());
            ui.painter().rect_filled(r, corner(8), if resp.hovered() { fill.gamma_multiply(0.8) } else { fill });
            ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(s * 0.5), Color32::WHITE);
            if resp.clicked() {
                pressed = Some(i);
            }
        }
        let room = if area.height() < s * 2.0 { area.width() - 2.0 * s - 20.0 } else { area.width() - 12.0 };
        let g = ui.painter().layout(format!("{} is calling", c.profile.name), emoji::people(12.5), c_text(), room.max(20.0));
        ui.painter().with_clip_rect(area).galley(area.min + vec2(8.0, 6.0), g, c_text());
        let Some(i) = pressed else { return };
        crate::dm::stop_ringing(&c.id);
        if i == 1 {
            self.open_chat(&c.id);
            if let Some(client) = self.client.clone().filter(|x| x.is_dm()) {
                self.join_call(&client, crate::dm::CHANNEL);
            }
        }
    }

    /// Draw a bar's pieces into `area` (any size: it's scaled). In the real bar they work, and what
    /// was pressed comes back.
    fn bar_pieces(&mut self, ui: &mut Ui, area: Rect, b: &Bar, live: bool, dragged: &mut bool) -> Option<Piece> {
        let (people, tiles) = self.bar_people(b, live);
        let k = area.width() / b.size[0];
        let mut act = None;
        for (i, (p, r)) in b.pieces.iter().zip(b.places((people.len(), tiles.len()))).enumerate() {
            let r = Rect::from_min_size(area.min + r.min.to_vec2() * k, r.size() * k);
            if r.width() < 2.0 || r.height() < 2.0 {
                continue;
            }
            match p.what {
                Piece::People => self.bar_bubbles(ui, r, b, &people, live, k, dragged),
                Piece::Screens => self.bar_tiles(ui, r, &tiles, live, dragged),
                _ => {
                    let resp = live.then(|| ui.interact(r, egui::Id::unique(("bar-piece", i)), Sense::click_and_drag()));
                    let face = self.face(&p.what, live);
                    paint_button(ui, r, &p.what, &face, resp.as_ref().is_some_and(|r| r.hovered()));
                    if let Some(resp) = resp {
                        *dragged |= resp.drag_started();
                        if resp.clicked() {
                            act = Some(p.what.clone());
                        }
                    }
                }
            }
        }
        act
    }

    /// Who and what is in the call, or a few made-up people to try things with.
    fn bar_people(&self, b: &Bar, live: bool) -> (Vec<Who>, Vec<Tile>) {
        let call = self.client.as_ref().zip(self.my_call);
        let Some((client, call)) = call else {
            if live {
                return Default::default();
            }
            let mut p: Vec<Who> = ["Ada", "Ben", "Cleo"]
                .iter()
                .enumerate()
                .map(|(i, n)| Who { id: i as u32, key: String::new(), profile: Profile { name: n.to_string(), ..Default::default() }, name: n.to_string(), level: if i == 1 { 0.7 } else { 0.0 }, icon: if i == 2 { "🔇" } else { "" }, me: false })
                .collect();
            if b.me {
                p.push(Who { id: 9, key: String::new(), name: self.settings.profile.name.clone(), profile: self.settings.profile.clone(), level: 0.0, icon: "", me: true });
            }
            p.retain(|w| !b.talking || w.level > 0.0);
            return (p, vec![Tile { id: 1, name: "Ben".into(), screen: true, me: false }]);
        };
        let (members, me) = {
            let s = client.shared.lock().unwrap();
            (s.members.values().filter(|m| m.call == Some(call)).cloned().collect::<Vec<_>>(), s.me)
        };
        let mut tiles = Vec::new();
        let mut people = Vec::new();
        for m in members.iter().filter(|m| m.device != crate::music::DEVICE) {
            let mine = m.id == me;
            if m.stream.is_some() && !mine {
                tiles.push(Tile { id: m.id, name: m.name().into(), screen: true, me: false });
            }
            if b.cameras && if mine { self.cam.on && b.me } else { m.camera.is_some() } {
                tiles.push(Tile { id: m.id, name: m.name().into(), screen: false, me: mine });
            }
            let level = self.talk_level(client, m.id, me);
            if (mine && !b.me) || (b.talking && level <= 0.0) {
                continue;
            }
            let key = Self::member_key(m);
            let silent = !mine && self.settings.voice_volumes.get(&key) == Some(&0.0);
            let icon = if silent { "🔈" } else if m.deafened { "🎧" } else if m.muted { "🔇" } else { "" };
            people.push(Who { id: m.id, key, profile: m.profile.clone(), name: m.name().into(), level, icon, me: mine });
        }
        if !live && tiles.is_empty() {
            tiles.push(Tile { id: u32::MAX, name: "Someone".into(), screen: true, me: false });
        }
        (people, tiles)
    }

    fn bar_bubbles(&mut self, ui: &mut Ui, r: Rect, b: &Bar, people: &[Who], live: bool, k: f32, dragged: &mut bool) {
        if people.is_empty() {
            if live && self.my_call.is_none() && r.width() > 80.0 {
                ui.painter().with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER, "Not in a call", FontId::proportional(12.0), c_muted());
            }
            return;
        }
        // (Names nobody could read are left out.)
        let below = if b.names && r.height() >= 40.0 * k { 15.0 * k } else { 0.0 };
        for (w, c) in people.iter().zip(bubbles(r, people.len(), 110.0 * k, below)) {
            self.paint_avatar(ui, c, &w.profile, w.level);
            if !w.icon.is_empty() {
                let s = (c.width() * 0.24).clamp(5.0, 11.0);
                let at = c.right_bottom() - Vec2::splat(s * 0.9);
                ui.painter().circle_filled(at, s, c_side());
                ui.painter().text(at, Align2::CENTER_CENTER, w.icon, FontId::proportional(s * 1.25), c_live());
            }
            if b.names {
                let g = ui.painter().layout_job({
                    let mut j = egui::text::LayoutJob::simple_singleline(w.name.clone(), emoji::people(11.0 * k), c_text());
                    j.wrap = egui::text::TextWrapping::truncate_at_width(c.width() + GAP);
                    j
                });
                ui.painter().galley(pos2(c.center().x - g.size().x / 2.0, c.bottom() + 1.0), g, c_text());
            }
            if !live {
                continue;
            }
            let resp = ui.interact(c, egui::Id::unique(("bar-person", w.id)), Sense::click_and_drag());
            *dragged |= resp.drag_started();
            if w.me {
                if resp.clicked() {
                    if let Some(client) = self.client.clone() {
                        self.toggle_mute(&client);
                    }
                }
                continue;
            }
            let now = *self.settings.voice_volumes.get(&w.key).unwrap_or(&1.0);
            let wheel = if resp.hovered() { ui.input(|i| i.smooth_scroll_delta().y) } else { 0.0 };
            let new = if resp.clicked() {
                if now > 0.0 { 0.0 } else { 1.0 }
            } else {
                (now + wheel / 400.0).clamp(0.0, 2.0)
            };
            if new != now {
                self.settings.voice_volumes.insert(w.key.clone(), new);
                self.unsaved = Some(Instant::now());
            }
            if resp.hovered() {
                ui.painter().rect_filled(c, corner_people(c.width() / 2.0), Color32::from_black_alpha(150));
                ui.painter().text(c.center(), Align2::CENTER_CENTER, format!("{:.0}%", new * 100.0), FontId::proportional((c.width() * 0.3).clamp(7.0, 13.0)), Color32::WHITE);
            }
        }
    }

    fn bar_tiles(&mut self, ui: &mut Ui, r: Rect, tiles: &[Tile], live: bool, dragged: &mut bool) {
        const SHAPE: f32 = 16.0 / 9.0;
        let n = tiles.len();
        let width = |cols: usize| ((r.width() + GAP) / cols as f32 - GAP).min(((r.height() + GAP) / n.div_ceil(cols) as f32 - GAP) * SHAPE);
        let cols = (1..=n).fold(1, |b, c| if width(c) > width(b) { c } else { b });
        let size = vec2(width(cols), width(cols) / SHAPE).max(Vec2::splat(4.0));
        let rows = n.div_ceil(cols);
        let top = r.center().y - (rows as f32 * (size.y + GAP) - GAP) / 2.0;
        for (i, t) in tiles.iter().enumerate() {
            let here = if i / cols == rows - 1 { n - i / cols * cols } else { cols } as f32;
            let left = r.center().x - (here * (size.x + GAP) - GAP) / 2.0;
            let c = Rect::from_min_size(pos2(left + (i % cols) as f32 * (size.x + GAP), top + (i / cols) as f32 * (size.y + GAP)), size);
            ui.painter().rect_filled(c, corner(6), Color32::from_rgb(0x1b, 0x1c, 0x20));
            let resp = live.then(|| ui.interact(c, egui::Id::unique(("bar-tile", t.id, t.screen)), Sense::click_and_drag()));
            let seen = if !t.screen {
                self.paint_camera(ui, c, t.id, if t.me { t.id } else { u32::MAX })
            } else if let Some((frame, ts, _, _)) = self.stream_picture(t.id).filter(|_| live && self.watching.contains(&t.id)) {
                let s = (c.width() / ts.x).min(c.height() / ts.y);
                self.video.paint(&ui.painter_at(c), Rect::from_center_size(c.center(), ts * s), Default::default(), watch::Place::Call, frame);
                true
            } else {
                false
            };
            let hover = resp.as_ref().is_some_and(|r| r.hovered());
            if !seen || hover {
                if seen {
                    ui.painter().rect_filled(c, corner(6), Color32::from_black_alpha(130));
                }
                let big = (c.height() * 0.36).clamp(8.0, 30.0);
                let words = c.height() > 44.0;
                let icon = if !t.screen { "📷" } else if seen { "✖" } else { "🖥" };
                ui.painter().text(c.center() - vec2(0.0, if words { 8.0 } else { 0.0 }), Align2::CENTER_CENTER, icon, FontId::proportional(big), Color32::WHITE);
                if words {
                    ui.painter().with_clip_rect(c).text(c.center() + vec2(0.0, big * 0.5 + 4.0), Align2::CENTER_CENTER, &t.name, emoji::people(11.0), Color32::WHITE);
                }
            }
            if t.screen {
                ui.painter().rect_stroke(c, corner(6), Stroke::new(1.2, c_live()), egui::StrokeKind::Inside);
            }
            if let Some(resp) = resp {
                *dragged |= resp.drag_started();
                if resp.clicked() && t.screen {
                    if self.watching.contains(&t.id) {
                        self.unwatch(t.id);
                    } else {
                        self.watch(t.id);
                    }
                }
            }
        }
    }

    /// What a button looks like now.
    fn face(&self, p: &Piece, live: bool) -> Face {
        let icon = PIECES.iter().find(|x| x.0 == *p).map(|x| x.1).unwrap_or("🎵");
        let f = |text: &str| Face { text: text.into(), fill: None, on: false };
        let shared = |g: &dyn Fn(&crate::client::Shared) -> Option<String>| self.client.as_ref().and_then(|c| g(&c.shared.lock().unwrap()));
        match p {
            Piece::Mic => Face { on: self.muted, ..f(if self.muted { "🔇" } else { "🎤" }) },
            Piece::Deafen => Face { on: self.deafened, ..f(icon) },
            Piece::Camera => Face { on: self.cam.on, ..f(icon) },
            Piece::Share => match self.share.as_ref().map(|s| s.phase()) {
                Some(SharePhase::Live) => Face { fill: Some(c_live()), ..f("⏹") },
                Some(_) => f("✖"),
                None => f(icon),
            },
            Piece::Leave => Face { fill: Some(c_live()), ..f(icon) },
            Piece::PauseSong => {
                let paused = self.client.as_ref().is_some_and(|c| c.shared.lock().unwrap().music.as_ref().is_some_and(|m| m.1.paused));
                f(if paused { "▶" } else { icon })
            }
            Piece::Hush => Face { on: self.settings.notify == NotifyMode::Off, ..f(if self.settings.notify == NotifyMode::Off { "🔕" } else { icon }) },
            Piece::Call => f(&shared(&|s| s.channels.iter().find(|c| Some(c.id) == self.my_call).map(|c| c.name.clone())).unwrap_or(if live { String::new() } else { "Lounge".into() })),
            Piece::Ping => f(&shared(&|s| s.ping_ms.map(|p| format!("{p} ms"))).unwrap_or("– ms".into())),
            Piece::Clock => f(&clock_now()),
            Piece::Unread => {
                let n = self.dm_unread() + shared(&|s| Some(s.unread.values().sum::<u32>().to_string())).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
                if n > 0 { Face { fill: Some(c_accent()), ..f(&format!("💬{}", n.min(99))) } } else { f(icon) }
            }
            Piece::Sound(file) => {
                let name = self.settings.sounds.iter().find(|s| s.file == *file).map(|s| s.name.clone()).unwrap_or("?".into());
                f(&name.chars().take(3).collect::<String>())
            }
            _ => f(icon),
        }
    }

    /// Do what a button is for (on the call's server).
    fn press(&mut self, ctx: &egui::Context, p: &Piece) {
        let client = self.client.clone();
        let song = |o: &dyn Fn(bool) -> crate::music::Order| {
            let Some(c) = &client else { return };
            let at = c.shared.lock().unwrap().music.as_ref().map(|m| (m.0, m.1.paused));
            if let Some((id, paused)) = at {
                c.send(&crate::music::order(id, o(paused)));
            }
        };
        let louder = |v: f32, by: f32| ((v + by).clamp(0.0, 2.0) * 20.0).round() / 20.0;
        match p {
            Piece::Mic => {
                if let Some(c) = &client {
                    self.toggle_mute(c);
                }
            }
            Piece::Deafen => {
                if let Some(c) = &client {
                    self.toggle_deafen(c);
                }
            }
            Piece::Camera if self.my_call.is_some() => self.toggle_camera(),
            Piece::Share => match self.share.take() {
                Some(s) => s.stop(),
                None if self.my_call.is_some() => self.start_share(ctx),
                None => {}
            },
            Piece::Leave => {
                if let Some(c) = client.as_ref().filter(|_| self.my_call.is_some()) {
                    self.leave_call(c);
                }
            }
            Piece::Quieter | Piece::Louder => {
                self.settings.out_volume = louder(self.settings.out_volume, if *p == Piece::Louder { 0.1 } else { -0.1 });
                self.toast(format!("{:.0}%", self.settings.out_volume * 100.0));
                self.unsaved = Some(Instant::now());
            }
            Piece::PauseSong => song(&|paused| crate::music::Order::Pause { on: !paused }),
            Piece::SkipSong => song(&|_| crate::music::Order::Skip),
            Piece::Hush => {
                self.settings.notify = if self.settings.notify == NotifyMode::Off { NotifyMode::All } else { NotifyMode::Off };
                self.unsaved = Some(Instant::now());
            }
            Piece::Sound(file) => {
                if let Some(c) = self.settings.sounds.iter().find(|s| s.file == *file).cloned() {
                    self.play_board_sound(ctx, &c);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ Settings → Game mode

    pub(super) fn tab_game(&mut self, ui: &mut Ui) {
        let before = self.settings.game.clone();
        let small = |ui: &mut Ui, t: &str| {
            ui.label(RichText::new(t).size(12.0).color(c_muted()));
        };
        section_label(ui, "GAME MODE");
        small(ui, "While you play, Hearth shrinks to a small bar over the game. Drag it where you want it, and pull its corner to make it any size. Double-click it to get all of Hearth back.");
        ui.add_space(4.0);
        ui.checkbox(&mut self.settings.game.auto, "Shrink by itself when a game comes to the front");
        ui.add_enabled_ui(self.settings.game.auto, |ui| ui.checkbox(&mut self.settings.game.calls_only, "Only while I'm in a call"));
        ui.checkbox(&mut self.settings.game.locked, "Lock the bar, so it can't be moved or resized by accident");
        ui.checkbox(&mut self.settings.game.through, "Let clicks through to the game (turn it off again here or from the tray icon)");
        ui.add_space(4.0);
        if ui.add(accent_button("Shrink now")).clicked() {
            self.show_settings = false;
            let ctx = ui.ctx().clone();
            self.enter_bar(&ctx, true);
        }

        ui.add_space(12.0);
        section_label(ui, "THE BAR");
        self.pick_game(ui);
        let game = self.playing.editing.clone();
        let mut b = self.settings.game.bar(game.as_ref().map(|g| g.0.as_str())).clone();
        b.clean();
        let was = b.clone();
        ui.horizontal_wrapped(|ui| {
            for (name, ready) in ready_made() {
                if ui.button(name).clicked() {
                    b = Bar { place: b.place, solid: b.solid, ..ready };
                    self.playing.picked = None;
                }
            }
        });
        ui.add_space(6.0);
        self.arrange(ui, &mut b);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            let sounds: Vec<(Piece, String, String)> = self.settings.sounds.iter().map(|s| (Piece::Sound(s.file.clone()), format!("🎵 {}", s.name.chars().take(14).collect::<String>()), format!("Play \"{}\" into the call", s.name))).collect();
            let all = PIECES.iter().map(|(p, i, tip)| (p.clone(), i.to_string(), tip.to_string())).chain(sounds);
            for (p, icon, tip) in all {
                let on = b.has(&p);
                if ui.add(egui::Button::new(RichText::new(icon).size(15.0)).selected(on).min_size(vec2(34.0, 28.0))).on_hover_text(format!("{tip}\n{}", if on { "Click to take it out" } else { "Click to put it in" })).clicked() {
                    self.playing.picked = None;
                    if on {
                        b.pieces.retain(|x| x.what != p);
                    } else {
                        b.add(p);
                    }
                }
            }
        });
        ui.add_space(8.0);
        let mut tidy = !b.by_hand;
        if ui.checkbox(&mut tidy, "Line everything up by itself").on_hover_text("The pieces fit themselves to any size. Dragging one in the picture turns this off.").changed() {
            if tidy {
                b.by_hand = false;
            } else {
                b.fix((4, 1));
            }
        }
        ui.checkbox(&mut b.names, "Names under people");
        ui.checkbox(&mut b.talking, "Only people who are talking");
        ui.checkbox(&mut b.me, "Show me too");
        ui.checkbox(&mut b.cameras, "Cameras among the screens");
        ui.add_space(4.0);
        egui::Grid::new("bar-size").num_columns(2).show(ui, |ui| {
            ui.spacing_mut().slider_width = 200.0;
            for (i, label) in ["Width", "Height"].into_iter().enumerate() {
                ui.label(label);
                ui.add(egui::Slider::new(&mut b.size[i], LEAST[i]..=MOST[i]).step_by(1.0).logarithmic(true).suffix(" px"));
                ui.end_row();
            }
            ui.label("Background");
            ui.add(egui::Slider::new(&mut b.solid, 0..=100).suffix(" %"));
            ui.end_row();
        });
        if b.place.is_some() && ui.button("Back to the top of the screen").clicked() {
            b.place = None;
        }
        b.clean();
        if b != was {
            *self.settings.game.bar_mut(game.as_ref()) = b;
        }

        ui.add_space(12.0);
        self.games_seen(ui);
        if self.settings.game != before {
            self.unsaved = Some(Instant::now());
        }
    }

    /// Whose bar to arrange.
    fn pick_game(&mut self, ui: &mut Ui) {
        let mut list: Vec<(String, String)> = self.settings.game.games.iter().filter(|g| g.bar.is_some()).map(|g| (g.key.clone(), g.name.clone())).collect();
        for g in self.playing.game.iter().chain(self.playing.editing.iter()) {
            if !list.iter().any(|x| x.0 == g.0) {
                list.push(g.clone());
            }
        }
        ui.horizontal(|ui| {
            ui.label("For");
            let now = self.playing.editing.as_ref().map(|g| g.1.clone()).unwrap_or("every game".into());
            egui::ComboBox::from_id_salt("bar-for").width(220.0).selected_text(emoji::person_text(now, 13.5)).show_ui(ui, |ui| {
                let old = self.playing.editing.clone();
                ui.selectable_value(&mut self.playing.editing, None, "every game");
                for g in list {
                    ui.selectable_value(&mut self.playing.editing, Some(g.clone()), &g.1);
                }
                if self.playing.editing != old {
                    self.playing.picked = None;
                }
            });
            let Some((key, _)) = self.playing.editing.clone() else { return };
            if self.settings.game.of(Some(&key)).is_some_and(|g| g.bar.is_some()) {
                if ui.button("Use for every game").clicked() {
                    let b = self.settings.game.bar(Some(&key)).clone();
                    self.settings.game.bar = b;
                }
                if ui.button("Forget").on_hover_text("This game gets the same bar as every game again").clicked() {
                    self.settings.game.games.iter_mut().filter(|g| g.key == key).for_each(|g| g.bar = None);
                    self.settings.game.games.retain(|g| g.bar.is_some() || g.game.is_some());
                }
            }
        });
        let tip = if self.playing.editing.is_some() { "Only this game's bar changes." } else { "Move, resize or change it in one game, and that game keeps its own." };
        ui.label(RichText::new(tip).size(12.0).color(c_muted()));
        ui.add_space(4.0);
    }

    /// The bar as it will be, to drag the pieces around in.
    fn arrange(&mut self, ui: &mut Ui, b: &mut Bar) {
        let most = vec2(ui.available_width() - 16.0, 300.0);
        let k = (most.x / b.size[0]).min(most.y / b.size[1]).min(1.0);
        let (space, _) = ui.allocate_exact_size(vec2(ui.available_width(), b.size[1] * k + 16.0), Sense::hover());
        let area = Rect::from_center_size(space.center(), b.size() * k);
        // A sky to see through to.
        ui.painter().rect_filled(space, corner(8), Color32::from_rgb(0x4d, 0x6b, 0x74));
        ui.painter().rect_filled(Rect::from_min_max(pos2(space.left(), space.center().y), space.max), CornerRadius::ZERO, Color32::from_rgb(0x4a, 0x5a, 0x3c));
        ui.painter().rect_filled(area, corner(12), c_panel().gamma_multiply(b.solid as f32 / 100.0));
        self.on_call_server(|s| s.bar_pieces(ui, area, b, false, &mut false));
        let counts = self.on_call_server(|s| {
            let (p, t) = s.bar_people(b, false);
            (p.len(), t.len())
        });
        let places = b.places(counts);
        let (mut moved, mut out, mut pulled) = (None, None, None);
        for (i, r) in places.iter().enumerate() {
            let r = Rect::from_min_size(area.min + r.min.to_vec2() * k, r.size() * k);
            let resp = ui.interact(r, egui::Id::unique(("arrange", i)), Sense::click_and_drag());
            let picked = self.playing.picked == Some(i);
            if resp.clicked() || resp.drag_started() {
                self.playing.picked = Some(i);
            }
            if resp.dragged() {
                moved = Some((i, resp.drag_delta() / k));
            }
            if picked || resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
                ui.painter().rect_stroke(r, corner(6), Stroke::new(1.5, c_accent()), egui::StrokeKind::Outside);
            }
            if resp.drag_stopped() && b.by_hand {
                // Settle on a grid, so things line up.
                let size = b.size();
                let at = &mut b.pieces[i].at;
                for (v, s) in at.iter_mut().zip([size.x, size.y, size.x, size.y]) {
                    *v = (*v * s / 2.0).round() * 2.0 / s;
                }
            }
        }
        if let Some((i, r)) = self.playing.picked.and_then(|i| Some((i, *places.get(i)?))) {
            let r = Rect::from_min_size(area.min + r.min.to_vec2() * k, r.size() * k);
            let grip = ui.interact(Rect::from_center_size(r.max, Vec2::splat(12.0)), egui::Id::unique("arrange-size"), Sense::drag());
            ui.painter().circle(r.max, 4.5, c_accent(), Stroke::new(1.0, Color32::WHITE));
            if grip.hovered() || grip.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
            }
            if grip.dragged() {
                pulled = Some((i, grip.drag_delta() / k));
            }
        }
        // The whole bar's corner.
        let grip = ui.interact(Rect::from_center_size(area.max + Vec2::splat(4.0), Vec2::splat(12.0)), egui::Id::unique("arrange-bar"), Sense::drag());
        for d in [0.0, 4.0] {
            ui.painter().line_segment([area.max + vec2(6.0, -2.0 - d), area.max + vec2(-2.0 - d, 6.0)], Stroke::new(1.5, Color32::WHITE));
        }
        if grip.hovered() || grip.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
        }
        if grip.dragged() {
            let d = grip.drag_delta() / k;
            b.size = [b.size[0] + d.x, b.size[1] + d.y];
        }
        let size = b.size();
        if let Some((i, d)) = moved.filter(|m| m.1 != Vec2::ZERO) {
            b.fix(counts);
            b.pieces[i].at[0] += d.x / size.x;
            b.pieces[i].at[1] += d.y / size.y;
        }
        if let Some((i, d)) = pulled {
            b.fix(counts);
            let [x, y, w, h] = b.pieces[i].at;
            b.pieces[i].at[2] = (w + d.x / size.x).clamp(12.0 / size.x.max(13.0), 1.0 - x);
            b.pieces[i].at[3] = (h + d.y / size.y).clamp(12.0 / size.y.max(13.0), 1.0 - y);
        }
        ui.horizontal(|ui| {
            let Some(i) = self.playing.picked.filter(|i| *i < b.pieces.len()) else {
                ui.label(RichText::new("Drag the pieces, or click one to change it.").size(12.0).color(c_muted()));
                return;
            };
            let what = match &b.pieces[i].what {
                Piece::Sound(_) => "A sound",
                p => PIECES.iter().find(|x| x.0 == *p).map(|x| x.2.split([':', '.', '(']).next().unwrap_or(x.2)).unwrap_or_default(),
            };
            ui.label(RichText::new(what).size(12.5));
            if !b.by_hand {
                for (label, by, tip) in [("◀", -1i32, "Earlier"), ("▶", 1, "Later")] {
                    let to = i as i32 + by;
                    if ui.add_enabled(to >= 0 && to < b.pieces.len() as i32, egui::Button::new(label).small()).on_hover_text(tip).clicked() {
                        b.pieces.swap(i, to as usize);
                        self.playing.picked = Some(to as usize);
                    }
                }
            }
            if ui.small_button("Take out").clicked() {
                out = Some(i);
            }
        });
        if let Some(i) = out {
            b.pieces.remove(i);
            self.playing.picked = None;
        }
    }

    /// The windows there are, and which of them are games.
    fn games_seen(&mut self, ui: &mut Ui) {
        section_label(ui, "WHAT COUNTS AS A GAME");
        let desk = overlay::desk();
        let mut list: Vec<(String, String, bool)> = self.settings.game.games.iter().filter(|g| g.game.is_some()).map(|g| (g.key.clone(), g.name.clone(), false)).collect();
        for w in desk.windows.values() {
            let key = w.key();
            match list.iter_mut().find(|x| x.0 == key) {
                Some(x) => x.2 |= w.game.is_some(),
                None if !key.is_empty() => list.push((key, w.name(), w.game.is_some())),
                None => {}
            }
        }
        if list.is_empty() {
            ui.label(RichText::new("Hearth knows games from Steam, Lutris and Heroic. The windows you have open show up here.").size(12.0).color(c_muted()));
            return;
        }
        ui.label(RichText::new("Hearth knows most games by itself. Tick a window it missed, or untick one that isn't a game.").size(12.0).color(c_muted()));
        for (key, name, guess) in list {
            let said = self.settings.game.of(Some(&key)).and_then(|g| g.game);
            let mut on = said.unwrap_or(guess);
            if ui.checkbox(&mut on, emoji::person_text(name.clone(), 13.5)).changed() {
                self.settings.game.entry(&key, &name).game = if on == guess && desk.windows.values().any(|w| w.key() == key) { None } else { Some(on) };
                self.settings.game.games.retain(|g| g.bar.is_some() || g.game.is_some());
            }
        }
    }
}

fn clock_now() -> String {
    let t = crate::proto::now_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{}:{:02}", tm.tm_hour, tm.tm_min)
}

fn paint_button(ui: &Ui, r: Rect, p: &Piece, f: &Face, hover: bool) {
    let words = matches!(p, Piece::Call | Piece::Ping | Piece::Clock | Piece::Sound(_)) || f.text.chars().count() > 2;
    let plain = matches!(p, Piece::Call | Piece::Ping | Piece::Clock);
    let fill = match f.fill {
        Some(c) if hover => c.gamma_multiply(0.8),
        Some(c) => c,
        None if f.on => c_accent(),
        None if plain => Color32::TRANSPARENT,
        None if hover => c_hover(),
        None => c_card(),
    };
    ui.painter().rect_filled(r, corner((r.size().min_elem() * 0.25).min(10.0) as u8), fill);
    let color = if f.fill.is_some() { Color32::WHITE } else if f.on { c_on_accent() } else { c_text() };
    let want = if words { (r.height() * 0.42).clamp(6.0, 15.0) } else { r.size().min_elem() * 0.52 };
    let lay = |size: f32| ui.painter().layout_no_wrap(f.text.clone(), FontId::proportional(size), color);
    let g = lay(want);
    let room = r.width() - 3.0;
    let g = if g.size().x > room { lay((want * room / g.size().x).max(5.0)) } else { g };
    ui.painter().with_clip_rect(r).galley(r.center() - g.size() / 2.0, g, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    fn check(b: &Bar, counts: (usize, usize)) {
        let all = Rect::from_min_size(Pos2::ZERO, b.size()).expand(0.6);
        let places = b.places(counts);
        assert_eq!(places.len(), b.pieces.len());
        for (i, r) in places.iter().enumerate() {
            assert!(all.contains_rect(*r), "{:?} at {r:?} outside {:?}", b.pieces[i].what, b.size);
            for o in &places[..i] {
                let both = r.intersect(*o);
                assert!(both.width() < 0.5 || both.height() < 0.5, "{r:?} over {o:?} in {:?}", b.size);
            }
        }
    }

    #[test]
    fn pieces_line_up_in_any_shape() {
        for (name, ready) in ready_made() {
            for size in [ready.size, [400.0, 52.0], [56.0, 400.0], [200.0, 200.0], [700.0, 300.0], [900.0, 40.0], [120.0, 90.0], [300.0, 180.0]] {
                let mut b = Bar { size, ..ready.clone() };
                b.clean();
                for counts in [(0, 0), (2, 0), (4, 1), (9, 5), (1, 8)] {
                    check(&b, counts);
                }
                for p in PIECES.iter().filter(|p| !ready.has(&p.0)) {
                    b.add(p.0.clone());
                }
                if size[0] * size[1] > 15000.0 {
                    check(&b, (4, 2));
                }
                let _ = name;
            }
        }
    }

    #[test]
    fn placed_by_hand_they_stay_where_they_were() {
        let mut b = Bar::default();
        let was = b.places((3, 1));
        b.fix((3, 1));
        for (a, c) in was.iter().zip(b.places((3, 1))) {
            assert!((a.min - c.min).length() < 1.0 && (a.size() - c.size()).length() < 1.0, "{a:?} {c:?}");
        }
        // Twice as large: everything grows with it.
        let small = b.places((3, 1))[0].width();
        b.size = [920.0, 104.0];
        assert!((b.places((3, 1))[0].width() - small * 2.0).abs() < 1.0);
    }

    #[test]
    fn bubbles_fit_their_space() {
        for n in 1..12 {
            for (w, h) in [(200.0, 40.0), (40.0, 300.0), (160.0, 120.0)] {
                let space = Rect::from_min_size(pos2(10.0, 10.0), vec2(w, h));
                let all = bubbles(space, n, 64.0, 0.0);
                assert_eq!(all.len(), n);
                assert!(all.iter().all(|r| space.expand(0.5).contains_rect(*r)), "{n} in {w}x{h}");
            }
        }
    }

    #[test]
    fn a_game_gets_its_own_bar_when_it_changes() {
        let mut g = GameMode::default();
        let game = ("steam:730".to_string(), "CS".to_string());
        assert_eq!(g.bar(Some("steam:730")), &g.bar);
        g.bar_mut(Some(&game)).size = [300.0, 40.0];
        assert_eq!(g.bar(Some("steam:730")).size, [300.0, 40.0]);
        assert_eq!(g.bar(Some("steam:1")).size, Bar::default().size);
        g.entry("x", "X").game = Some(false);
        assert_eq!(g.said(), (vec![], vec!["x".to_string()]));
        // It survives being saved, and nonsense in the file is put right.
        let text = serde_json::to_string(&g).unwrap();
        assert_eq!(serde_json::from_str::<GameMode>(&text).unwrap(), g);
        let mut odd: Bar = serde_json::from_str(r#"{"size":[0,90000],"solid":255,"by_hand":true,"pieces":[{"what":"Mic","at":[5,-3,9,0]}]}"#).unwrap();
        odd.clean();
        assert_eq!((odd.size, odd.solid), ([LEAST[0], MOST[1]], 100));
        check(&odd, (1, 1));
    }
}
