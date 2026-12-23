//! Watching a stream: zooming in and moving around, the buttons on it, and streams in windows of
//! their own.

use super::video::{Look, VideoRenderer};
use super::*;
use crate::media::VideoFrame;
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
pub(super) fn surface(ui: &mut Ui, rect: Rect, id: egui::Id, video: &VideoRenderer, place: Place, picture: Option<(Picture, Vec2)>, zoom: &mut Zoom, sharpen: bool, smooth: bool) -> Response {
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
    video.paint(&ui.painter_at(rect), r, Look { part, sharpen, smooth }, place, frame);
    if smooth {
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
    Sharpen,
    Smooth,
    PopOut,
    PutBack,
    FullScreen,
    /// Show this one big.
    Focus,
    /// Show all streams.
    All,
    Volume(f32),
}

pub(super) struct Buttons<'a> {
    pub zoomed: bool,
    pub sharpen: bool,
    pub smooth: bool,
    pub full: bool,
    pub volume: Option<f32>,
    /// Buttons only some places have, right to left.
    pub extra: &'a [(&'static str, &'static str, Press)],
}

/// The row of buttons at the bottom right of a stream.
pub(super) fn buttons(ui: &mut Ui, rect: Rect, b: &Buttons) -> Option<Press> {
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
        button(
            ui,
            "Smooth",
            "Smooth motion: your graphics card makes extra pictures in between, up to your monitor's refresh rate. Shows the stream one picture later; fast or busy scenes can shimmer a little.",
            b.smooth,
            Press::Smooth,
        );
        button(ui, "Sharpen", "Upscale and sharpen on your graphics card (AMD FSR 1): makes a 720p or 1080p stream look crisper on a bigger window", b.sharpen, Press::Sharpen);
        if let Some(v) = b.volume {
            let mut p = v * 100.0;
            Frame::new().fill(Color32::from_black_alpha(200)).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(6, 2)).show(ui, |ui| {
                ui.label(RichText::new(format!("{p:.0}%")).size(11.0));
                ui.spacing_mut().slider_width = 90.0;
                if ui.add(egui::Slider::new(&mut p, 0.0..=200.0).show_value(false)).changed() {
                    pressed = Some(Press::Volume(p / 100.0));
                }
                ui.label("🔊");
            });
        }
    }
    pressed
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
    sharpen: bool,
    smooth: bool,
    volume: Option<f32>,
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
    let (video, picture, sharpen, smooth) = (p.video.clone(), p.picture.clone(), p.sharpen, p.smooth);
    let mut zoom = p.zoom;
    if picture.is_none() {
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Connecting to the stream…", FontId::proportional(15.0), c_muted());
    }
    let size = picture.as_ref().map(|x| x.1);
    let resp = surface(ui, rect, ui.scope_id().with("surface"), &video, Place::Window, picture, &mut zoom, sharpen, smooth);
    // The controls hide when the mouse rests or leaves.
    let resting = ctx.input(|i| i.pointer.time_since_last_movement()) > 2.5;
    if ctx.input(|i| i.pointer.has_pointer()) && !resting {
        ctx.request_repaint_after(Duration::from_millis(500));
        caption(ui, rect.left_top() + vec2(10.0, 10.0), &p.title);
        caption(ui, rect.left_bottom() + vec2(10.0, -72.0), &p.stats);
        let b = Buttons { zoomed: zoom.is_in(), sharpen, smooth, full: p.full, volume: p.volume, extra: &[("Back to Hearth", "Put the stream back into the main window", Press::PutBack)] };
        match buttons(ui, rect, &b) {
            Some(Press::Zoom) => {
                if let Some(size) = size {
                    zoom.toggle(rect, size, rect.center());
                }
            }
            Some(Press::FullScreen) => p.full = !p.full,
            Some(x) => p.pressed.push(x),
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
        }
        let zoom = self.zooms.remove(&user).unwrap_or_default();
        let pop = Pop {
            title,
            stats: String::new(),
            picture: None,
            video: self.video.clone(),
            zoom,
            sharpen: self.settings.stream_sharpen,
            smooth: self.settings.stream_smooth,
            volume: None,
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
                    Press::Sharpen => self.toggle_sharpen(),
                    Press::Smooth => self.toggle_smooth(),
                    Press::Volume(v) => {
                        if let Some(m) = &member {
                            self.settings.stream_volumes.insert(Self::member_key(m), *v);
                            self.settings.save();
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
                p.sharpen = self.settings.stream_sharpen;
                p.smooth = self.settings.stream_smooth;
                p.volume = info.audio.then(|| *self.settings.stream_volumes.get(&Self::member_key(&m)).unwrap_or(&1.0));
                p.title.clone()
            };
            let builder = ViewportBuilder::default().with_title(title).with_app_id("hearth").with_inner_size([1120.0, 630.0]).with_min_inner_size([360.0, 220.0]);
            ctx.show_viewport_deferred(id, builder, move |ui, _| pop_ui(ui, &pop));
            // Numbers and the small picture on the call screen.
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    pub(super) fn toggle_sharpen(&mut self) {
        self.settings.stream_sharpen = !self.settings.stream_sharpen;
        self.settings.save();
    }

    pub(super) fn toggle_smooth(&mut self) {
        self.settings.stream_smooth = !self.settings.stream_smooth;
        self.settings.save();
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
            if made.is_some() { "smoothed, " } else { "" },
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
