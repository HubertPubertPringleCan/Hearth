//! Watching a stream: zooming in and moving around, the buttons on it, and streams in windows of
//! their own.

use super::video::{Look, VideoRenderer};
use super::*;
use crate::media::VideoFrame;
use crate::settings::{Tune, OWN_SIZE, QUALITIES};
use egui::{pos2, Pos2, Rect, Response, Vec2, ViewportBuilder, ViewportCommand, ViewportId};
use std::sync::Mutex;

pub(super) type Picture = Arc<Mutex<VideoFrame>>;

const ZOOM_MAX: f32 = 12.0;
/// What a double-click or the Zoom button zooms to.
const ZOOM_STEP: f32 = 2.5;

/// How far a stream is zoomed in, and which point of the picture is in the middle (0 to 1).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Zoom {
    by: f32,
    at: Vec2,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom { by: 1.0, at: vec2(0.5, 0.5) }
    }
}

impl Zoom {
    pub(super) fn is_in(&self) -> bool {
        self.by > 1.001
    }

    /// Where the whole picture would be on the screen.
    fn whole(&self, rect: Rect, size: Vec2) -> Rect {
        let s = size * (rect.width() / size.x).min(rect.height() / size.y) * self.by;
        Rect::from_min_size(rect.center() - s * self.at, s)
    }

    /// Never leave a gap at one side while there's more picture at the other.
    fn settle(&mut self, rect: Rect, size: Vec2) {
        let s = self.whole(rect, size).size();
        for i in 0..2 {
            let half = rect.size()[i] / s[i].max(1.0) / 2.0;
            self.at[i] = if half >= 0.5 { 0.5 } else { self.at[i].clamp(half, 1.0 - half) };
        }
    }

    /// Zoom by `factor`, keeping what's under `pointer` there.
    fn zoom(&mut self, rect: Rect, size: Vec2, pointer: Pos2, factor: f32) {
        let w = self.whole(rect, size);
        let under = (pointer - w.min) / w.size();
        self.by = (self.by * factor).clamp(1.0, ZOOM_MAX);
        let s = self.whole(rect, size).size();
        self.at = under - (pointer - rect.center()) / s;
        self.settle(rect, size);
    }

    pub(super) fn toggle(&mut self, rect: Rect, size: Vec2, pointer: Pos2) {
        if self.is_in() {
            *self = Zoom::default();
        } else {
            self.zoom(rect, size, pointer, ZOOM_STEP);
        }
    }

    fn drag(&mut self, rect: Rect, size: Vec2, by: Vec2) {
        self.at -= by / self.whole(rect, size).size();
        self.settle(rect, size);
    }

    /// Where to draw, and which part of the picture goes there.
    fn view(&self, rect: Rect, size: Vec2) -> (Rect, [f32; 4]) {
        let w = self.whole(rect, size);
        let r = w.intersect(rect);
        let a = (r.min - w.min) / w.size();
        let b = r.size() / w.size();
        (r, [a.x, a.y, b.x, b.y])
    }
}

/// One of the places a stream is drawn. Each keeps its own pictures on the graphics card.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    /// The small picture on the call screen.
    Call,
    Stage,
    Window,
}

/// Draw a stream into `rect` and let the mouse zoom and move it: wheel and double-click zoom,
/// dragging with any button moves.
#[allow(clippy::too_many_arguments)]
pub(super) fn surface(ui: &mut Ui, rect: Rect, id: egui::Id, video: &VideoRenderer, place: Place, picture: Option<(Picture, Vec2)>, zoom: &mut Zoom, tune: Tune) -> Response {
    let mut resp = ui.interact(rect, id, Sense::click_and_drag());
    let Some((frame, size)) = picture else { return resp };
    let pointer = resp.hover_pos();
    if let Some(p) = pointer {
        let wheel = ui.input(|i| i.smooth_scroll_delta().y / 240.0 + i.zoom_delta().ln());
        if wheel.abs() > 0.0005 {
            zoom.zoom(rect, size, p, wheel.exp());
        }
    }
    if resp.double_clicked() {
        zoom.toggle(rect, size, resp.interact_pointer_pos().or(pointer).unwrap_or(rect.center()));
    }
    if resp.dragged() && zoom.is_in() {
        zoom.drag(rect, size, resp.drag_delta());
    }
    zoom.settle(rect, size);
    if zoom.is_in() {
        resp = resp.on_hover_and_drag_cursor(if resp_dragging(ui, id) { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
    }
    let (r, part) = zoom.view(rect, size);
    video.paint(&ui.painter_at(rect), r, Look { part, tune }, place, frame);
    if tune.frames {
        // New pictures in between: on every update of the screen.
        ui.ctx().request_repaint();
    }
    resp
}

fn resp_dragging(ui: &Ui, id: egui::Id) -> bool {
    ui.ctx().is_being_dragged(id)
}

/// What the buttons on a stream do.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Press {
    Watch,
    Stop,
    Zoom,
    /// New settings for upscaling and frame generation.
    Tune(Tune),
    PopOut,
    PutBack,
    FullScreen,
    /// Show this one big.
    Focus,
    /// Show all streams.
    All,
    Volume(f32),
}

/// The sound of a stream you watch.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Sound {
    /// Your own stream.
    Mine,
    /// It's shared without sound.
    Silent,
    At(f32),
}

pub(super) struct Buttons<'a> {
    pub zoomed: bool,
    pub tune: Tune,
    /// The size that's received, and as shown.
    pub size: Option<Vec2>,
    pub full: bool,
    pub sound: Sound,
    /// Buttons only some places have, right to left.
    pub extra: &'a [(&'static str, &'static str, Press)],
}

/// The row of buttons at the bottom right of a stream.
pub(super) fn buttons(ui: &mut Ui, rect: Rect, id: egui::Id, b: &Buttons) -> Option<Press> {
    let mut pressed = None;
    let row = Rect::from_min_max(pos2(rect.left() + 8.0, rect.bottom() - 42.0), pos2(rect.right() - 8.0, rect.bottom() - 8.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let ui = &mut ui;
    ui.spacing_mut().item_spacing.x = 5.0;
    // Small tiles only have room for the most useful ones.
    let roomy = rect.width() > 520.0;
    let mut button = |ui: &mut Ui, label: &str, tip: &str, on: bool, press: Press| {
        let fill = if on { c_accent_dark() } else { Color32::from_black_alpha(200) };
        if ui.add(egui::Button::new(RichText::new(label).size(13.0)).fill(fill).min_size(vec2(0.0, 28.0))).on_hover_text(tip).clicked() {
            pressed = Some(press);
        }
    };
    for (label, tip, press) in b.extra {
        button(ui, label, tip, false, *press);
    }
    button(ui, if b.full { "Leave full screen" } else { "Full screen" }, "Esc leaves full screen", b.full, Press::FullScreen);
    if roomy {
        button(ui, if b.zoomed { "Zoom out" } else { "Zoom" }, "Also: double-click or the mouse wheel. Drag to move around.", b.zoomed, Press::Zoom);
    }
    let open = panel_open(ui.ctx(), id);
    let mut now = open;
    if b.sound != Sound::Mine {
        let v = if let Sound::At(v) = b.sound { v } else { 0.0 };
        let (icon, tip) = match b.sound {
            Sound::Silent => ("🔇", "This stream is shared without sound"),
            _ if v <= 0.0 => ("🔇", "Volume (only for you)"),
            _ => ("🔊", "Volume (only for you)"),
        };
        let fill = if open == Some(Panel::Volume) { c_accent_dark() } else { Color32::from_black_alpha(200) };
        let icon = egui::Button::new(RichText::new(icon).size(14.0)).fill(fill).min_size(vec2(30.0, 28.0));
        let r = ui.add_enabled(b.sound != Sound::Silent, icon).on_hover_text(tip).on_disabled_hover_text(tip);
        if r.clicked() {
            now = if open == Some(Panel::Volume) { None } else { Some(Panel::Volume) };
        }
        if open == Some(Panel::Volume) && b.sound != Sound::Silent {
            if let Some(v) = volume_panel(ui.ctx(), rect, r.rect, id, v) {
                pressed = Some(Press::Volume(v));
            }
        }
    }
    if roomy {
        let mut t = b.tune;
        for (label, tip, on, menu, all) in [
            ("Frame gen", "Pictures made in between by your graphics card", b.tune.frames.then(|| times_name(b.tune.times)), Panel::FramesMenu, Panel::Frames),
            ("Upscaling", "Upscaled and sharpened by your graphics card", b.tune.upscale.then(|| quality_name(&b.tune)), Panel::UpscaleMenu, Panel::Upscale),
        ] {
            let is_open = open == Some(menu) || open == Some(all);
            let text = match &on {
                Some(v) if rect.width() > 680.0 => format!("{label}: {v} ⏷"),
                _ => format!("{label} ⏷"),
            };
            let fill = if on.is_some() || is_open { c_accent_dark() } else { Color32::from_black_alpha(200) };
            let r = ui.add(egui::Button::new(RichText::new(text).size(13.0)).fill(fill).min_size(vec2(0.0, 28.0)));
            if open == Some(menu) {
                match tune_menu(ui.ctx(), rect, r.rect, id, menu, &mut t) {
                    Menu::Open => {}
                    Menu::Close => now = None,
                    Menu::More => now = Some(all),
                }
            }
            if r.clicked() {
                now = if is_open { None } else { Some(menu) };
            }
            if !is_open {
                r.on_hover_text(tip);
            }
        }
        if let Some(which) = open {
            if matches!(which, Panel::Upscale | Panel::Frames) && tune_panel(ui.ctx(), rect, id, which, &mut t, b.size) {
                now = None;
            }
            if t != b.tune {
                pressed = Some(Press::Tune(t));
            }
        }
    }
    if now != open {
        ui.ctx().data_mut(|d| d.insert_temp(id.with("panel"), now));
    }
    pressed
}

/// The volume slider above its icon.
fn volume_panel(ctx: &egui::Context, within: Rect, icon: Rect, id: egui::Id, v: f32) -> Option<f32> {
    let mut new = None;
    egui::Area::new(id.with("volume")).order(egui::Order::Foreground).pivot(Align2::CENTER_BOTTOM).fixed_pos(icon.center_top() - vec2(0.0, 6.0)).constrain_to(within).show(ctx, |ui| {
        Frame::new().fill(ui.visuals().window_fill).stroke(Stroke::new(1.0, c_hover())).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = 130.0;
                let mut p = v * 100.0;
                if ui.add(egui::Slider::new(&mut p, 0.0..=200.0).show_value(false)).changed() {
                    new = Some(p / 100.0);
                }
                ui.add_sized([42.0, 18.0], egui::Label::new(format!("{p:.0} %")));
                let off = v <= 0.0;
                if ui.small_button(if off { "Unmute" } else { "Mute" }).clicked() {
                    new = Some(if off { 1.0 } else { 0.0 });
                }
            });
        });
    });
    new
}

/// The settings open on a stream.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Panel {
    /// The dropdowns, and all settings of each.
    UpscaleMenu,
    FramesMenu,
    Upscale,
    Frames,
    Volume,
}

pub(super) fn panel_open(ctx: &egui::Context, id: egui::Id) -> Option<Panel> {
    // Test hook: HEARTH_TEST_PANEL=upscale|frames|upscale-menu|frames-menu|volume has it open.
    match std::env::var("HEARTH_TEST_PANEL").as_deref() {
        Ok("upscale") => return Some(Panel::Upscale),
        Ok("frames") => return Some(Panel::Frames),
        Ok("upscale-menu") => return Some(Panel::UpscaleMenu),
        Ok("frames-menu") => return Some(Panel::FramesMenu),
        Ok("volume") => return Some(Panel::Volume),
        _ => {}
    }
    ctx.data(|d| d.get_temp::<Option<Panel>>(id.with("panel"))).flatten()
}

fn times_name(times: u8) -> String {
    if times == 0 { "Max".into() } else { format!("{times}×") }
}

fn quality_name(t: &Tune) -> String {
    QUALITIES.get(t.quality as usize).map_or_else(|| format!("{:.2}×", t.scale), |q| q.0.to_string())
}

enum Menu {
    Open,
    Close,
    More,
}

/// The dropdown above a button: off, the levels, and the way to all settings.
fn tune_menu(ctx: &egui::Context, within: Rect, button: Rect, id: egui::Id, which: Panel, t: &mut Tune) -> Menu {
    let mut then = Menu::Open;
    let frames = which == Panel::FramesMenu;
    // (Name, what it says beside it, the settings with it chosen.)
    let mut rows: Vec<(String, &str, Tune)> = Vec::new();
    if frames {
        rows.push(("Off".into(), "", Tune { frames: false, ..*t }));
        rows.extend((2..=6).map(|n| (times_name(n), "", Tune { frames: true, times: n, ..*t })));
        rows.push((times_name(0), "all your screen can show", Tune { frames: true, times: 0, ..*t }));
    } else {
        rows.push(("Off".into(), "", Tune { upscale: false, ..*t }));
        let says = ["lightest", "", "best picture"];
        rows.extend(QUALITIES.iter().zip(says).enumerate().map(|(i, (q, s))| (q.0.to_string(), s, Tune { upscale: true, quality: i as u8, ..*t })));
        if t.quality >= OWN_SIZE {
            rows.push((quality_name(t), "your own size", Tune { upscale: true, ..*t }));
        }
    }
    let area = egui::Area::new(id.with("tune menu")).order(egui::Order::Foreground).pivot(Align2::CENTER_BOTTOM).fixed_pos(button.center_top() - vec2(0.0, 6.0)).constrain_to(within).show(ctx, |ui| {
        Frame::new().fill(ui.visuals().window_fill).stroke(Stroke::new(1.0, c_hover())).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(if frames { 206.0 } else { 186.0 });
            ui.spacing_mut().item_spacing.y = 2.0;
            let before = *t;
            for (name, says, with) in &rows {
                let row = egui::Button::selectable(before == *with, RichText::new(name).size(13.5).color(ui.visuals().strong_text_color()));
                let r = ui.add(row.right_text(RichText::new(*says).size(11.0).color(c_muted())).min_size(vec2(ui.available_width(), 25.0)));
                if r.clicked() {
                    *t = *with;
                    then = Menu::Close;
                }
            }
            ui.separator();
            if ui.add_sized([ui.available_width(), 25.0], egui::Button::new(RichText::new("More settings…").size(12.5)).frame(false)).clicked() {
                then = Menu::More;
            }
        });
    });
    // A press anywhere else closes it (the button does that itself).
    let away = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten()).is_some_and(|p| !area.response.rect.contains(p) && !button.contains(p));
    if away && matches!(then, Menu::Open) {
        then = Menu::Close;
    }
    then
}

/// The sliders. True: close it.
fn tune_panel(ctx: &egui::Context, rect: Rect, id: egui::Id, which: Panel, t: &mut Tune, size: Option<Vec2>) -> bool {
    let mut close = false;
    let note = |ui: &mut Ui, text: &str| {
        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(c_muted())).wrap());
    };
    egui::Area::new(id.with("tune")).order(egui::Order::Foreground).pivot(Align2::RIGHT_BOTTOM).fixed_pos(rect.right_bottom() + vec2(-8.0, -50.0)).constrain_to(rect).show(ctx, |ui| {
        Frame::new().fill(ui.visuals().window_fill).stroke(Stroke::new(1.0, c_hover())).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(300.0);
            ui.spacing_mut().slider_width = 170.0;
            ui.horizontal(|ui| {
                let (on, name) = match which {
                    Panel::Upscale => (&mut t.upscale, "Upscaling"),
                    _ => (&mut t.frames, "Frame generation"),
                };
                ui.label(RichText::new(name).strong());
                ui.selectable_value(on, true, "On");
                ui.selectable_value(on, false, "Off");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.small_button("✖").on_hover_text("Close").clicked();
                    if ui.small_button("Reset").on_hover_text("Back to how these settings came").clicked() {
                        let d = Tune::default();
                        *t = match which {
                            Panel::Upscale => Tune { quality: d.quality, scale: d.scale, sharpness: d.sharpness, ..*t },
                            _ => Tune { times: d.times, blocks: d.blocks, blend: d.blend, keep_still: d.keep_still, ..*t },
                        };
                    }
                });
            });
            ui.add_space(4.0);
            match which {
                Panel::Upscale => ui.add_enabled_ui(t.upscale, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (i, q) in QUALITIES.iter().enumerate() {
                            ui.selectable_value(&mut t.quality, i as u8, q.0);
                        }
                        ui.selectable_value(&mut t.quality, OWN_SIZE, "Own size");
                    });
                    let own = t.quality >= OWN_SIZE;
                    if let Some(q) = QUALITIES.get(t.quality as usize) {
                        note(ui, &format!("Upscales to {:.0} % of the size it's shown at{}", q.1 * 100.0, if q.1 < 1.0 { ", then stretches. Less work for your graphics card." } else { "." }));
                    }
                    ui.add_enabled_ui(own, |ui| {
                        ui.add(egui::Slider::new(&mut t.scale, 1.0..=4.0).step_by(0.05).fixed_decimals(2).suffix("×"));
                    });
                    if let (Some(s), true) = (size, own) {
                        note(ui, &format!("{:.0}×{:.0} becomes {:.0}×{:.0}, then it's fitted to the window. At most twice the size it's shown at.", s.x, s.y, s.x * t.scale, s.y * t.scale));
                    }
                    ui.add_space(6.0);
                    ui.label("Sharpness");
                    let mut p = t.sharpness * 100.0;
                    if ui.add(egui::Slider::new(&mut p, 0.0..=100.0).fixed_decimals(0).suffix(" %")).changed() {
                        t.sharpness = p / 100.0;
                    }
                    note(ui, "High values also bring out blocks and noise in low-bitrate streams.");
                }),
                _ => ui.add_enabled_ui(t.frames, |ui| {
                    ui.label("Pictures shown for each real one");
                    let mut max = t.times == 0;
                    if ui.checkbox(&mut max, "As many as your screen can show").changed() {
                        t.times = if max { 0 } else { 2 };
                    }
                    ui.add_enabled_ui(!max, |ui| {
                        let mut n = if max { 2 } else { t.times };
                        if ui.add(egui::Slider::new(&mut n, 2..=6).suffix("×")).changed() {
                            t.times = n;
                        }
                    });
                    note(ui, "Never more than your screen's refresh rate. The stream is shown one picture later.");
                    ui.add_space(6.0);
                    ui.label("Motion detail");
                    ui.add(egui::Slider::new(&mut t.blocks, 0..=3).show_value(false));
                    note(ui, &format!("Follows pieces of {0}×{0} pixels. Smaller (left) catches small things and costs more; bigger (right) is steadier.", 4 << t.blocks));
                    ui.add_space(6.0);
                    ui.label("Blending");
                    let mut p = t.blend * 100.0;
                    if ui.add(egui::Slider::new(&mut p, 0.0..=100.0).fixed_decimals(0).suffix(" %")).changed() {
                        t.blend = p / 100.0;
                    }
                    note(ui, "Low: crisp, but edges can jump. High: softer, but can leave ghosts.");
                    ui.add_space(6.0);
                    ui.checkbox(&mut t.keep_still, "Keep still text and gauges sharp");
                }),
            };
        });
    });
    close
}

/// A line of small text on a dark box.
pub(super) fn caption(ui: &Ui, at: Pos2, text: &str) {
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(11.5), Color32::WHITE);
    let r = Rect::from_min_size(at, g.size() + vec2(12.0, 6.0));
    ui.painter().rect_filled(r, CornerRadius::same(4), Color32::from_black_alpha(160));
    ui.painter().galley(r.min + vec2(6.0, 3.0), g, Color32::WHITE);
}

/// A stream in its own window. The window draws itself, so it keeps going at full speed whatever
/// the main window is doing; they talk through this.
pub(super) struct Pop {
    title: String,
    stats: String,
    picture: Option<(Picture, Vec2)>,
    video: VideoRenderer,
    zoom: Zoom,
    tune: Tune,
    sound: Sound,
    full: bool,
    pressed: Vec<Press>,
    drawn: u32,
}

impl Pop {
    pub(super) fn press(&mut self, p: Press) {
        self.pressed.push(p);
    }
}

fn pop_ui(ui: &mut Ui, pop: &Mutex<Pop>) {
    let ctx = ui.ctx().clone();
    let mut p = pop.lock().unwrap();
    let rect = ctx.content_rect();
    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::BLACK);
    let (video, picture, tune) = (p.video.clone(), p.picture.clone(), p.tune);
    let mut zoom = p.zoom;
    if picture.is_none() {
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Connecting to the stream…", FontId::proportional(15.0), c_muted());
    }
    let size = picture.as_ref().map(|x| x.1);
    let id = ui.scope_id().with("surface");
    let resp = surface(ui, rect, id, &video, Place::Window, picture, &mut zoom, tune);
    // The controls hide when the mouse rests or leaves.
    let resting = ctx.input(|i| i.pointer.time_since_last_movement()) > 2.5;
    if panel_open(&ctx, id).is_some() || (ctx.input(|i| i.pointer.has_pointer()) && !resting) {
        ctx.request_repaint_after(Duration::from_millis(500));
        caption(ui, rect.left_top() + vec2(10.0, 10.0), &p.title);
        caption(ui, rect.left_bottom() + vec2(10.0, -72.0), &p.stats);
        let b = Buttons { zoomed: zoom.is_in(), tune, size, full: p.full, sound: p.sound, extra: &[("Back to Hearth", "Put the stream back into the main window", Press::PutBack)] };
        match buttons(ui, rect, id, &b) {
            Some(Press::Zoom) => {
                if let Some(size) = size {
                    zoom.toggle(rect, size, rect.center());
                }
            }
            Some(Press::FullScreen) => p.full = !p.full,
            Some(x) => {
                if let Press::Tune(t) = x {
                    p.tune = t;
                }
                p.pressed.push(x);
            }
            None => {}
        }
    } else if resp.hovered() && resting && p.full {
        ctx.set_cursor_icon(egui::CursorIcon::None);
    }
    p.zoom = zoom;
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        p.full = false;
    }
    if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) != p.full {
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(p.full));
    }
    // Test hook: HEARTH_TEST_POP_SHOT=FILE:N saves this window's Nth picture.
    p.drawn += 1;
    if let Some((file, n)) = std::env::var("HEARTH_TEST_POP_SHOT").ok().as_ref().and_then(|v| v.rsplit_once(':')) {
        if n.parse() == Ok(p.drawn) {
            let file = file.to_string();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.resolution();
                let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
                let _ = image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|i| i.save(file));
            });
        }
    }
    if ctx.input(|i| i.viewport().close_requested()) {
        p.pressed.push(Press::Stop);
    }
    if !p.pressed.is_empty() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

impl HearthApp {
    /// Move a stream into its own window; the main window goes back to the call.
    pub(super) fn pop_out(&mut self, user: u32) {
        let Some(client) = self.client.clone() else { return };
        let (title, call) = {
            let s = client.shared.lock().unwrap();
            let Some(m) = s.members.get(&user) else { return };
            (format!("{}'s screen · {}", m.name(), s.server_name), m.call)
        };
        if self.watching.insert(user) {
            self.decoder_attempts.remove(&user);
            client.send(&C2S::Watch { user });
            self.cue(crate::cues::Cue::StreamJoin);
        }
        let zoom = self.zooms.remove(&user).unwrap_or_default();
        let pop = Pop {
            title,
            stats: String::new(),
            picture: None,
            video: self.video.clone(),
            zoom,
            tune: self.settings.stream,
            sound: Sound::Silent,
            full: false,
            pressed: Vec::new(),
            drawn: 0,
        };
        self.pops.insert(user, Arc::new(Mutex::new(pop)));
        self.focus_stream = None;
        self.leave_full_screen();
        self.view = match self.my_call.or(call) {
            Some(ch) => MainView::Call(ch),
            None => MainView::Text,
        };
    }

    pub(super) fn leave_full_screen(&mut self) {
        if std::mem::take(&mut self.theater) {
            self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        }
    }

    /// Keep the streams' own windows open and up to date (for the server `self` is on right now).
    pub(super) fn pops_upkeep(&mut self, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else { return };
        let list: Vec<_> = self.pops.iter().map(|(u, p)| (*u, p.clone())).collect();
        for (user, pop) in list {
            let id = ViewportId::from_hash_of(("stream", &client.addr, user));
            let member = client.shared.lock().unwrap().members.get(&user).cloned();
            let pressed = std::mem::take(&mut pop.lock().unwrap().pressed);
            let mut back = false;
            for press in &pressed {
                match press {
                    Press::Stop => self.unwatch(user),
                    Press::PutBack => back = true,
                    Press::Tune(t) => self.set_tune(*t),
                    Press::Volume(v) => {
                        if let Some(m) = &member {
                            self.settings.stream_volumes.insert(Self::member_key(m), *v);
                            self.unsaved = Some(Instant::now());
                        }
                    }
                    _ => {}
                }
            }
            let info = member.as_ref().and_then(|m| m.stream.clone());
            let (Some(m), Some(info), true) = (member, info, self.watching.contains(&user)) else {
                // The stream ended, or the window was closed.
                self.pops.remove(&user);
                continue;
            };
            if back {
                self.zooms.insert(user, pop.lock().unwrap().zoom);
                self.pops.remove(&user);
                self.focus_stream = Some(user);
                self.view = MainView::Stage;
                if self.in_away {
                    self.want_call = true;
                }
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
                continue;
            }
            // New pictures wake that window directly.
            if let Some(d) = client.video.lock().unwrap().get(&user) {
                *d.wake.lock().unwrap() = Some(id);
            }
            let title = {
                let mut p = pop.lock().unwrap();
                p.picture = self.stream_picture(user).map(|(f, size, _, _)| (f, size));
                p.stats = self.stream_stats(user, &info);
                p.tune = self.settings.stream;
                p.sound = self.stream_sound(&m, &info);
                p.title.clone()
            };
            let builder = ViewportBuilder::default().with_title(title).with_app_id("hearth").with_inner_size([1120.0, 630.0]).with_min_inner_size([360.0, 220.0]);
            ctx.show_viewport_deferred(id, builder, move |ui, _| pop_ui(ui, &pop));
            // Numbers and the small picture on the call screen.
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    pub(super) fn stream_sound(&self, m: &Member, info: &StreamInfo) -> Sound {
        if !info.audio {
            return Sound::Silent;
        }
        Sound::At(*self.settings.stream_volumes.get(&Self::member_key(m)).unwrap_or(&1.0))
    }

    pub(super) fn set_tune(&mut self, t: Tune) {
        self.settings.stream = t.clean();
        self.unsaved = Some(Instant::now());
    }

    /// "1920×1080 · showing 60 fps (receiving 60) · 8.0 Mbps".
    pub(super) fn stream_stats(&self, user: u32, info: &StreamInfo) -> String {
        let Some((frame, _, fps, kbps)) = self.stream_picture(user) else { return String::new() };
        let made = self.video.smoothed(&frame);
        let (recv, lost) = {
            let f = frame.lock().unwrap();
            (f.fps_received, f.lost)
        };
        format!(
            "{}×{} · showing {:.0} fps ({}receiving {:.0}) · {:.1} Mbps{}{}",
            info.width,
            info.height,
            made.unwrap_or(fps),
            if made.is_some() { "frame gen, " } else { "" },
            recv,
            kbps / 1000.0,
            if lost > 0 { format!(" · {lost} skipped here") } else { String::new() },
            self.path_label().map(|p| format!(" · {p}")).unwrap_or_default()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_keeps_the_spot_and_never_shows_a_gap() {
        let rect = Rect::from_min_size(pos2(100.0, 50.0), vec2(1000.0, 800.0));
        let size = vec2(1920.0, 1080.0);
        let mut z = Zoom::default();
        // Whole picture: full width, black above and below.
        let (r, part) = z.view(rect, size);
        assert!((r.width() - 1000.0).abs() < 0.01 && (r.height() - 562.5).abs() < 0.01);
        assert_eq!(part.map(|v| (v * 1000.0).round()), [0.0, 0.0, 1000.0, 1000.0]);
        let spot = |z: &Zoom, p: Pos2| {
            let w = z.whole(rect, size);
            (p - w.min) / w.size()
        };
        let p = pos2(700.0, 500.0);
        let before = spot(&z, p);
        z.zoom(rect, size, p, 3.0);
        assert!((spot(&z, p) - before).length() < 0.001);
        let (r, part) = z.view(rect, size);
        assert!((r.width() - 1000.0).abs() < 0.1 && (r.height() - 800.0).abs() < 0.1);
        assert!((part[2] - 1.0 / 3.0).abs() < 0.001);
        // Dragging right shows what's to the left, and stops at the edge.
        let left = part[0];
        z.drag(rect, size, vec2(50.0, 0.0));
        assert!(z.view(rect, size).1[0] < left);
        z.drag(rect, size, vec2(9000.0, 9000.0));
        let part = z.view(rect, size).1;
        assert!(part[0].abs() < 0.001 && part[1].abs() < 0.001, "{part:?}");
        // A double-click goes back to the whole picture.
        z.toggle(rect, size, p);
        assert_eq!(z, Zoom::default());
    }
}
