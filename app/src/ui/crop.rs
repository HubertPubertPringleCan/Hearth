//! The crop editor: shows a sound's waveform and lets you pick exactly the part you want. The
//! original is kept next to the cropped copy, so a crop can be changed (or undone) any time.

use super::soundboard::{sounds_dir, stamp};
use super::*;
use crate::media::{SoundPlayer, Unpacked, SOUND_RATE, WAVE_STEP};
use crate::settings::SoundClip;
use egui::{pos2, Key, Rect};

/// Shortest crop, in seconds.
const SHORTEST: f64 = 0.05;
/// Closest zoom: this many seconds across the whole width.
const CLOSEST: f64 = 0.3;
/// Above this many seconds, say what a sound costs in memory.
const LONG: f64 = 600.0;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Start,
    End,
    /// Marking a new part, from this second.
    New(f64),
}

pub(super) struct Crop {
    clip: SoundClip,
    /// Not on the soundboard yet (just added, or fetched from a link).
    new: bool,
    sound: Arc<Unpacked>,
    start: f64,
    end: f64,
    /// The seconds shown, left and right edge.
    view: (f64, f64),
    drag: Option<Drag>,
    /// What's playing, and the second it started from.
    player: Option<(SoundPlayer, f64)>,
    /// Where listening last was.
    cursor: Option<f64>,
}

impl Crop {
    /// `hint`: where a link said to start.
    pub(super) fn new(clip: SoundClip, new: bool, sound: Arc<Unpacked>, hint: f64) -> Self {
        let len = sound.seconds();
        let (mut start, mut end) = (clip.start.clamp(0.0, len), clip.end.unwrap_or(len).clamp(0.0, len));
        if hint > 0.0 && hint < len {
            (start, end) = (hint, (hint + 10.0).min(len));
        }
        if end - start < SHORTEST {
            (start, end) = (0.0, len);
        }
        let mut c = Crop { clip, new, sound, start, end, view: (0.0, len), drag: None, player: None, cursor: None };
        if end - start < len * 0.5 {
            c.show_part(start, end);
        }
        c
    }

    fn len(&self) -> f64 {
        self.sound.seconds()
    }

    fn whole(&self) -> bool {
        self.start < 0.005 && self.end > self.len() - 0.005
    }

    /// Zoom so the part from `a` to `b` fills most of the width.
    fn show_part(&mut self, a: f64, b: f64) {
        let pad = ((b - a) * 0.25).max(0.1);
        self.set_view(a - pad, b + pad);
    }

    fn set_view(&mut self, a: f64, b: f64) {
        let len = self.len();
        let span = (b - a).clamp(CLOSEST.min(len), len);
        let a = ((a + b) / 2.0 - span / 2.0).clamp(0.0, len - span);
        self.view = (a, a + span);
    }

    /// Zoom by `factor` around the second `at`.
    fn zoom(&mut self, factor: f64, at: f64) {
        let (a, b) = self.view;
        let span = ((b - a) * factor).clamp(CLOSEST.min(self.len()), self.len());
        let left = (at - a) / (b - a);
        let a = (at - span * left).clamp(0.0, self.len() - span);
        self.view = (a, a + span);
    }

    fn set_start(&mut self, s: f64) {
        self.start = s.clamp(0.0, (self.end - SHORTEST).max(0.0));
    }

    fn set_end(&mut self, s: f64) {
        self.end = s.clamp((self.start + SHORTEST).min(self.len()), self.len());
    }

    fn position(&self) -> Option<f64> {
        self.player.as_ref().map(|(p, from)| from + p.position()).or(self.cursor)
    }

    fn play(&mut self, from: f64, to: f64, volume: f32) -> Result<(), String> {
        self.player = None;
        let pcm = Arc::new(self.sound.part(from, to)?);
        self.player = Some((SoundPlayer::start(pcm, volume).map_err(|e| e.to_string())?, from));
        self.cursor = None;
        Ok(())
    }

    fn stop(&mut self) {
        self.cursor = self.position();
        self.player = None;
    }
}

/// "1:23.45"
pub(super) fn clock(s: f64) -> String {
    let c = (s.max(0.0) * 100.0).round() as u64;
    let (h, m, s, c) = (c / 360_000, c / 6000 % 60, c / 100 % 60, c % 100);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{c:02}")
    } else {
        format!("{m}:{s:02}.{c:02}")
    }
}

/// Seconds from "83.45", "1:23.45" or "1:02:03".
fn parse_clock(t: &str) -> Option<f64> {
    let mut total = 0.0;
    for p in t.trim().split(':') {
        let v: f64 = p.trim().parse().ok().filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
        total = total * 60.0 + v;
    }
    Some(total)
}

/// A time you can drag or type.
fn time(v: &mut f64, max: f64) -> egui::DragValue<'_> {
    egui::DragValue::new(v).speed(0.01).range(0.0..=max).custom_formatter(|n, _| clock(n)).custom_parser(parse_clock).update_while_editing(false)
}

/// Draw the seconds `view` of a waveform into `r`: `inside` coloured, the rest grey.
fn draw_wave(p: &egui::Painter, r: Rect, wave: &[u8], view: (f64, f64), inside: (f64, f64)) {
    let per_second = SOUND_RATE as f64 / WAVE_STEP as f64;
    let cols = r.width().round().max(1.0) as usize;
    let span = view.1 - view.0;
    for x in 0..cols {
        let (a, b) = (view.0 + span * x as f64 / cols as f64, view.0 + span * (x + 1) as f64 / cols as f64);
        let i = (a * per_second) as usize;
        let j = ((b * per_second).ceil() as usize).max(i + 1).min(wave.len());
        if i >= wave.len() {
            break;
        }
        let peak = wave[i..j].iter().copied().max().unwrap_or(0) as f32 / 255.0;
        let h = (peak * r.height() * 0.46).max(0.75);
        let sx = r.left() + x as f32 + 0.5;
        let mid = (a + b) / 2.0;
        let color = if mid >= inside.0 && mid <= inside.1 { c_accent() } else { Color32::from_rgb(0x5c, 0x5e, 0x68) };
        p.line_segment([pos2(sx, r.center().y - h), pos2(sx, r.center().y + h)], Stroke::new(1.0, color));
    }
}

impl HearthApp {
    pub(super) fn crop_window(&mut self, ctx: &egui::Context) {
        let Some(mut c) = self.crop.take() else { return };
        if let Some((p, _)) = &c.player {
            if p.finished() {
                c.player = None;
                c.cursor = None;
            } else {
                ctx.request_repaint();
            }
        }
        let (mut save, mut cancel) = (false, false);
        let volume = self.settings.sound_volume;
        let mut error = None;
        let width = (ctx.content_rect().width() - 80.0).clamp(420.0, 760.0);
        egui::Modal::new(egui::Id::unique("crop-sound")).frame(Frame::window(&ctx.global_style()).inner_margin(Margin::same(18))).show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(if c.new { "Pick the part you want" } else { "Crop sound" }).size(20.0).strong());
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut c.clip.name).char_limit(32).desired_width(260.0));
            });
            ui.add_space(6.0);
            self.crop_wave(ui, &mut c, volume, &mut error);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let len = c.len();
                let (mut s, mut e) = (c.start, c.end);
                ui.label("Start");
                if ui.add(time(&mut s, len)).on_hover_text("Drag, or click to type a time like 1:23.45").changed() {
                    c.set_start(s);
                }
                ui.label("End");
                if ui.add(time(&mut e, len)).on_hover_text("Drag, or click to type a time like 1:23.45").changed() {
                    c.set_end(e);
                }
                ui.label(RichText::new(if c.end - c.start < 60.0 { format!("{:.2} seconds long", c.end - c.start) } else { format!("{} long", clock(c.end - c.start)) }).strong().color(c_accent()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Show all").clicked() {
                        c.view = (0.0, len);
                    }
                    if ui.small_button("Zoom to part").clicked() {
                        c.show_part(c.start, c.end);
                    }
                    let mid = (c.view.0 + c.view.1) / 2.0;
                    if ui.small_button(" + ").on_hover_text("Zoom in (or use the mouse wheel)").clicked() {
                        c.zoom(0.5, mid);
                    }
                    if ui.small_button(" - ").on_hover_text("Zoom out").clicked() {
                        c.zoom(2.0, mid);
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let typing = ui.ctx().memory(|m| m.focused().is_some());
                let space = !typing && ui.input(|i| i.key_pressed(Key::Space));
                if c.player.is_some() {
                    if ui.button("⏹ Stop").clicked() || space {
                        c.stop();
                    }
                } else if ui.button("▶ Play this part").on_hover_text("Only you hear it (space bar)").clicked() || space {
                    error = c.play(c.start, c.end, volume).err();
                }
                if let Some(at) = c.position() {
                    ui.separator();
                    ui.label(RichText::new(clock(at)).monospace().color(c_muted()));
                    if ui.add_enabled(at < c.end - SHORTEST, egui::Button::new("Start here")).on_hover_text("Begin the sound where you're listening").clicked() {
                        c.set_start(at);
                    }
                    if ui.add_enabled(at > c.start + SHORTEST, egui::Button::new("End here")).on_hover_text("Finish the sound where you're listening").clicked() {
                        c.set_end(at);
                        c.stop();
                    }
                }
            });
            ui.label(RichText::new("Drag across the sound to mark a part, or drag its edges. Click anywhere to listen from there. Mouse wheel zooms.").size(12.0).color(c_muted()));
            let long = c.end - c.start;
            if long > LONG {
                let mb = long * SOUND_RATE as f64 * 2.0 / 1e6;
                ui.label(RichText::new(format!("That's a long one: it uses about {mb:.0} MB of memory while Hearth is open.")).size(12.0).color(c_accent()));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                save = ui.add(accent_button(if c.new { "Add to soundboard" } else { "Save" }).min_size(vec2(0.0, 32.0))).clicked();
                cancel = ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 32.0))).clicked();
            });
        });
        if let Some(e) = error {
            self.toast(format!("Couldn't play it: {e}"));
        }
        if cancel || ctx.input(|i| i.key_pressed(Key::Escape)) {
            if c.new {
                let _ = std::fs::remove_file(sounds_dir().join(&c.clip.file));
            }
        } else if save {
            match self.save_crop(ctx, &c) {
                Ok(()) => {}
                Err(e) => {
                    self.toast(format!("Couldn't save the crop: {e}"));
                    self.crop = Some(c);
                }
            }
        } else {
            self.crop = Some(c);
        }
    }

    /// The overview strip and the big waveform, with everything the mouse does to them.
    fn crop_wave(&mut self, ui: &mut Ui, c: &mut Crop, volume: f32, error: &mut Option<String>) {
        let w = ui.available_width();
        let sound = c.sound.clone();
        let len = c.len();
        let part = (c.start, c.end);
        // Overview: the whole sound, with the part shown below outlined.
        let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click_and_drag());
        let resp = resp.on_hover_text("The whole sound: click or drag to move around in it");
        let p = ui.painter_at(r);
        p.rect_filled(r, CornerRadius::same(4), c_main());
        draw_wave(&p, r, &sound.wave, (0.0, len), part);
        let ox = |s: f64| r.left() + (s / len) as f32 * r.width();
        let window = Rect::from_min_max(pos2(ox(c.view.0), r.top()), pos2(ox(c.view.1).max(ox(c.view.0) + 3.0), r.bottom()));
        p.rect(window, CornerRadius::same(3), Color32::from_white_alpha(14), Stroke::new(1.0, c_text()), egui::StrokeKind::Inside);
        if resp.clicked() || resp.dragged() {
            if let Some(m) = resp.interact_pointer_pos() {
                let at = ((m.x - r.left()) / r.width()) as f64 * len;
                let half = (c.view.1 - c.view.0) / 2.0;
                c.set_view(at - half, at + half);
            }
        }
        ui.add_space(2.0);

        let (r, resp) = ui.allocate_exact_size(vec2(w, 150.0), Sense::click_and_drag());
        let p = ui.painter_at(r);
        p.rect_filled(r, CornerRadius::same(6), c_main());
        // Zoom and sideways scroll.
        if resp.hovered() {
            let (scroll, pinch, hover) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta(), i.pointer.hover_pos()));
            let span = c.view.1 - c.view.0;
            if let Some(h) = hover {
                let at = c.view.0 + ((h.x - r.left()) / r.width()) as f64 * span;
                let f = (-scroll.y as f64 * 0.005).exp() / pinch as f64;
                if (f - 1.0).abs() > 1e-4 {
                    c.zoom(f, at);
                }
            }
            if scroll.x != 0.0 {
                let d = -(scroll.x / r.width()) as f64 * span;
                c.set_view(c.view.0 + d, c.view.1 + d);
            }
        }
        let view = c.view;
        let span = view.1 - view.0;
        let sx = |s: f64| r.left() + ((s - view.0) / span) as f32 * r.width();
        let at = |x: f32| (view.0 + ((x - r.left()) / r.width()) as f64 * span).clamp(0.0, len);
        // Which edge the mouse is on.
        let near = |x: f32| {
            let (ds, de) = ((x - sx(c.start)).abs(), (x - sx(c.end)).abs());
            // Close together (or both off the edge), take the one that can move that way.
            if ds.min(de) > 9.0 {
                None
            } else if ds < de || (ds == de && x < sx(c.start)) {
                Some(Drag::Start)
            } else {
                Some(Drag::End)
            }
        };
        if let Some(h) = resp.hover_pos() {
            if c.drag.is_some_and(|d| !matches!(d, Drag::New(_))) || (c.drag.is_none() && near(h.x).is_some()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        if resp.drag_started() {
            if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
                c.drag = Some(near(o.x).unwrap_or_else(|| Drag::New(at(o.x))));
            }
        }
        if let (Some(d), Some(m)) = (c.drag, resp.interact_pointer_pos()) {
            let t = at(m.x);
            match d {
                Drag::Start => c.set_start(t),
                Drag::End => c.set_end(t),
                Drag::New(from) if (t - from).abs() >= SHORTEST => (c.start, c.end) = (from.min(t), from.max(t)),
                Drag::New(_) => {}
            }
        }
        if resp.drag_stopped() {
            c.drag = None;
        }
        if resp.clicked() {
            if let Some(m) = resp.interact_pointer_pos() {
                *error = c.play(at(m.x), len, volume).err();
            }
        }
        // The part, the waveform on it, the two edges and the playing position.
        let shade = Rect::from_min_max(pos2(sx(c.start).max(r.left()), r.top()), pos2(sx(c.end).min(r.right()), r.bottom()));
        if shade.is_positive() {
            p.rect_filled(shade, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(0xf0, 0x8a, 0x3c, 30));
        }
        draw_wave(&p, r, &sound.wave, view, (c.start, c.end));
        for (s, dir) in [(c.start, 1.0), (c.end, -1.0)] {
            // Fully inside, so an edge at the very start or end can still be seen and grabbed.
            let x = sx(s) + dir * 1.5;
            if x < r.left() - 2.0 || x > r.right() + 2.0 {
                continue;
            }
            p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(3.0, c_accent()));
            let grip = Rect::from_center_size(pos2(x + dir * 4.0, r.center().y), vec2(10.0, 34.0));
            p.rect_filled(grip, CornerRadius::same(3), c_accent());
            p.line_segment([grip.center() - vec2(0.0, 8.0), grip.center() + vec2(0.0, 8.0)], Stroke::new(1.5, Color32::WHITE));
        }
        if let Some(now) = c.position() {
            p.line_segment([pos2(sx(now), r.top()), pos2(sx(now), r.bottom())], Stroke::new(1.5, Color32::WHITE));
        }
        let small = FontId::proportional(11.0);
        p.text(r.left_bottom() + vec2(6.0, -4.0), Align2::LEFT_BOTTOM, clock(view.0), small.clone(), c_muted());
        p.text(r.right_bottom() + vec2(-6.0, -4.0), Align2::RIGHT_BOTTOM, clock(view.1), small, c_muted());
    }

    /// Put the crop on the soundboard: the chosen part becomes its own small file and the
    /// original stays for later changes. The whole sound just uses the original.
    fn save_crop(&mut self, ctx: &egui::Context, c: &Crop) -> Result<(), String> {
        let dir = sounds_dir();
        let old_file = c.clip.file.clone();
        let original = c.clip.source.clone().unwrap_or_else(|| old_file.clone());
        let mut clip = c.clip.clone();
        clip.name = clip.name.trim().to_string();
        if clip.name.is_empty() {
            clip.name = "Sound".into();
        }
        if c.whole() {
            (clip.file, clip.source, clip.start, clip.end) = (original.clone(), None, 0.0, None);
        } else {
            let mut pcm = c.sound.part(c.start, c.end)?;
            media::soften_edges(&mut pcm, c.start > 0.005, c.end < c.len() - 0.005);
            let file = format!("crop-{}.wav", stamp());
            media::write_wav(&dir.join(&file), &pcm).map_err(|e| e.to_string())?;
            (clip.file, clip.source, clip.start, clip.end) = (file, Some(original.clone()), c.start, Some(c.end));
        }
        match self.settings.sounds.iter_mut().find(|s| s.file == old_file) {
            Some(s) => *s = clip.clone(),
            None if c.new => self.settings.sounds.push(clip.clone()),
            // Removed while the editor was open.
            None => return Err("this sound isn't on the soundboard any more".into()),
        }
        self.settings.save();
        self.sounds.remove(&old_file);
        if old_file != original && old_file != clip.file {
            let _ = std::fs::remove_file(dir.join(&old_file));
        }
        self.sound(ctx, &clip);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(clock(83.456), "1:23.46");
        assert_eq!(clock(3723.0), "1:02:03.00");
        assert_eq!(clock(59.999), "1:00.00");
        assert_eq!(parse_clock("1:23.45"), Some(83.45));
        assert_eq!(parse_clock(" 7.5 "), Some(7.5));
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock("abc"), None);
        assert_eq!(parse_clock("-3"), None);
    }
}
