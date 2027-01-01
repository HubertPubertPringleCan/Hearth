//! Making custom emojis and stickers out of pictures and GIFs: pick the part to show, cut a
//! GIF's length, take away a plain background, give it a name.

use super::*;
use crate::anim::{self, Frame as PicFrame};
use egui::{pos2, Rect, TextEdit};
use image::RgbaImage;

const EMOJI_SIDE: u32 = 128;
const STICKER_SIDE: u32 = 320;
/// Largest finished emoji and sticker, in bytes.
const EMOJI_MAX: usize = 1024 * 1024;
const STICKER_MAX: usize = 3 * 1024 * 1024;
const VIEW: f32 = 280.0;

pub(super) struct Maker {
    picking: Option<Receiver<Result<Option<(String, Vec<PicFrame>)>, String>>>,
    frames: Arc<Vec<PicFrame>>,
    tex: Option<(TextureHandle, (usize, bool, u32))>,
    name: String,
    sticker: bool,
    edit: Edit,
    to_server: bool,
    saving: Option<Receiver<Result<String, String>>>,
    error: Option<String>,
}

/// What's done to the picture.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Edit {
    /// 1: the largest square that fits in the picture; smaller shows more, larger less.
    zoom: f32,
    /// Middle of the square, as a part of the picture.
    at: (f32, f32),
    first: usize,
    last: usize,
    cut_out: bool,
    tolerance: u32,
}

impl Edit {
    /// The square shown, in the picture's pixels: (left, top, side).
    fn square(&self, w: f32, h: f32) -> (f32, f32, f32) {
        let s = w.min(h) / self.zoom;
        let mid = |c: f32, len: f32| if s >= len { len / 2.0 } else { (c * len).clamp(s / 2.0, len - s / 2.0) };
        (mid(self.at.0, w) - s / 2.0, mid(self.at.1, h) - s / 2.0, s)
    }
}

/// The part of a picture inside a square, `side` pixels wide. Outside the picture it's see-through.
fn cut(img: &RgbaImage, sq: (f32, f32, f32), side: u32) -> RgbaImage {
    let (x, y, s) = (sq.0.round() as i64, sq.1.round() as i64, (sq.2.round() as u32).max(1));
    let mut out = RgbaImage::new(s, s);
    image::imageops::replace(&mut out, img, -x, -y);
    anim::resize(&out, side, side)
}

/// The finished picture.
fn make(frames: &[PicFrame], e: &Edit, sticker: bool) -> Result<Vec<u8>, String> {
    let (mut side, max) = if sticker { (STICKER_SIDE, STICKER_MAX) } else { (EMOJI_SIDE, EMOJI_MAX) };
    let part = &frames[e.first.min(frames.len() - 1)..=e.last.min(frames.len() - 1)];
    let ready: Vec<PicFrame> = part
        .iter()
        .map(|f| {
            let mut img = f.img.clone();
            if e.cut_out {
                anim::cut_out(&mut img, e.tolerance);
            }
            let sq = e.square(img.width() as f32, img.height() as f32);
            PicFrame { img: cut(&img, sq, side), ms: f.ms }
        })
        .collect();
    loop {
        let small: Vec<PicFrame> = ready.iter().map(|f| PicFrame { img: anim::resize(&f.img, side, side), ms: f.ms }).collect();
        let bytes = anim::save(&small)?;
        if bytes.len() <= max {
            return Ok(bytes);
        }
        side = side * 4 / 5;
        if side < 48 {
            return Err("This GIF is too long. Use a shorter part of it.".into());
        }
    }
}

impl HearthApp {
    pub(super) fn open_maker(&mut self, ctx: &egui::Context, sticker: bool) {
        self.maker = Some(Maker {
            picking: None,
            frames: Default::default(),
            tex: None,
            name: String::new(),
            sticker,
            edit: Edit { zoom: 1.0, at: (0.5, 0.5), first: 0, last: 0, cut_out: false, tolerance: 25 },
            to_server: self.client.as_ref().is_some_and(|c| !c.is_dm() && c.modern()),
            saving: None,
            error: None,
        });
        // Test hook: a picture that's picked already.
        match std::env::var("HEARTH_TEST_MAKER").ok().filter(|_| self.screenshot.is_some()) {
            Some(f) => self.load_maker(ctx, Some(PathBuf::from(f))),
            None => self.load_maker(ctx, None),
        }
    }

    fn load_maker(&mut self, ctx: &egui::Context, file: Option<PathBuf>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, parent) = (ctx.clone(), if file.is_none() { self.parent_window() } else { None });
        std::thread::spawn(move || {
            let picked = match file {
                Some(f) => Ok(vec![f]),
                None => crate::client::pick_files("Choose a picture or GIF", parent, crate::client::Pick::Image),
            };
            let r = picked.and_then(|f| {
                let Some(p) = f.first() else { return Ok(None) };
                if std::fs::metadata(p).is_ok_and(|m| m.len() > 200 * 1024 * 1024) {
                    return Err("That file is too big.".into());
                }
                let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
                let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                Ok(Some((name, anim::load(&bytes, 512, 400)?)))
            });
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        if let Some(m) = &mut self.maker {
            m.picking = Some(rx);
            m.error = None;
        }
    }

    pub(super) fn maker_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.maker.take() else { return };
        if let Some(r) = m.picking.as_ref().and_then(|rx| rx.try_recv().ok()) {
            m.picking = None;
            match r {
                Ok(Some((name, frames))) => {
                    if m.name.is_empty() {
                        m.name = clean_emoji_name(&name);
                    }
                    m.edit = Edit { zoom: 1.0, at: (0.5, 0.5), first: 0, last: frames.len().saturating_sub(1), ..m.edit };
                    if let Some(f) = frames.first().filter(|_| m.sticker) {
                        // A sticker shows the whole picture to begin with.
                        let (w, h) = (f.img.width() as f32, f.img.height() as f32);
                        m.edit.zoom = w.min(h) / w.max(h);
                    }
                    m.frames = Arc::new(frames);
                    m.tex = None;
                }
                // Nothing picked, and nothing there: never mind.
                Ok(None) if m.frames.is_empty() => return,
                Ok(None) => {}
                Err(e) => m.error = Some(e),
            }
        }
        if let Some(r) = m.saving.as_ref().and_then(|rx| rx.try_recv().ok()) {
            m.saving = None;
            match r {
                Ok(id) => {
                    let e = CustomEmoji { name: m.name.clone(), id, sticker: m.sticker, by: String::new(), by_name: String::new() };
                    self.keep_emoji(e.clone());
                    if let Some(c) = self.client.as_ref().filter(|c| m.to_server && !c.is_dm()) {
                        c.send(&C2S::AddEmoji { emoji: e });
                    }
                    self.toast(if m.sticker { format!("Sticker \"{}\" is ready", m.name) } else { format!("Emoji :{}: is ready", m.name) });
                    return;
                }
                Err(e) => m.error = Some(e),
            }
        }
        let (mut open, mut other) = (true, false);
        egui::Window::new(if m.sticker { "New sticker" } else { "New emoji" })
            .id(egui::Id::unique("maker"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                if m.frames.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(40.0);
                        if m.picking.is_some() {
                            ui.spinner();
                            ui.label("Choose a picture or GIF in the window your desktop opened.");
                        }
                        if let Some(e) = &m.error {
                            ui.label(RichText::new(e).color(c_live()));
                        }
                        ui.add_space(8.0);
                        other = ui.button("Choose a picture or GIF…").clicked();
                        ui.add_space(40.0);
                    });
                    return;
                }
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        self.maker_view(ui, &mut m);
                        ui.label(RichText::new("Drag to move, scroll to zoom").size(11.5).color(c_muted()));
                    });
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().slider_width = 190.0;
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut m.sticker, false, "Emoji");
                            ui.selectable_value(&mut m.sticker, true, "Sticker");
                            other = ui.button("Other picture…").clicked();
                        });
                        ui.add_space(6.0);
                        section_label(ui, "NAME");
                        ui.add(TextEdit::singleline(&mut m.name).hint_text("party_cat").char_limit(32).desired_width(f32::INFINITY));
                        let clean = clean_emoji_name(&m.name);
                        if !m.sticker && !clean.is_empty() {
                            ui.label(RichText::new(format!("Type :{clean}: to use it")).size(11.5).color(c_muted()));
                        }
                        ui.add_space(6.0);
                        section_label(ui, "SIZE");
                        let f = &m.frames[0].img;
                        let least = f.width().min(f.height()) as f32 / f.width().max(f.height()) as f32;
                        ui.add(egui::Slider::new(&mut m.edit.zoom, least..=8.0).logarithmic(true).show_value(false));
                        if m.frames.len() > 1 {
                            ui.add_space(6.0);
                            section_label(ui, "PART OF THE GIF");
                            let top = m.frames.len() - 1;
                            let secs = |a: usize, b: usize| m.frames[a..b].iter().map(|f| f.ms as f32).sum::<f32>() / 1000.0;
                            ui.add(egui::Slider::new(&mut m.edit.first, 0..=top).show_value(false).text("Start"));
                            ui.add(egui::Slider::new(&mut m.edit.last, 0..=top).show_value(false).text("End"));
                            m.edit.last = m.edit.last.max(m.edit.first);
                            ui.label(RichText::new(format!("{:.1} of {:.1} seconds", secs(m.edit.first, m.edit.last + 1), secs(0, top + 1))).size(11.5).color(c_muted()));
                        }
                        ui.add_space(6.0);
                        ui.checkbox(&mut m.edit.cut_out, "Remove a plain background");
                        if m.edit.cut_out {
                            ui.add(egui::Slider::new(&mut m.edit.tolerance, 2..=100).show_value(false).text("How much"));
                        }
                    });
                });
                ui.add_space(10.0);
                if let Some(e) = &m.error {
                    ui.label(RichText::new(e).color(c_live()));
                }
                ui.horizontal(|ui| {
                    let name = clean_emoji_name(&m.name);
                    let ready = !name.is_empty() && m.saving.is_none();
                    if ui.add_enabled(ready, accent_button("Save").min_size(vec2(110.0, 32.0))).on_disabled_hover_text("Give it a name first (letters and numbers)").clicked() {
                        m.name = name;
                        let (tx, rx) = std::sync::mpsc::channel();
                        let (frames, edit, sticker, ctx2) = (m.frames.clone(), m.edit, m.sticker, ui.ctx().clone());
                        std::thread::spawn(move || {
                            let _ = tx.send(make(&frames, &edit, sticker).and_then(|b| crate::pictures::keep(&b)));
                            ctx2.request_repaint();
                        });
                        m.saving = Some(rx);
                        m.error = None;
                    }
                    if m.saving.is_some() {
                        ui.spinner();
                    }
                    if let Some(c) = self.client.as_ref().filter(|c| !c.is_dm() && c.modern()) {
                        let server = c.shared.lock().unwrap().server_name.clone();
                        ui.checkbox(&mut m.to_server, format!("Everyone on {server} can use it"));
                    }
                });
            });
        if open {
            self.maker = Some(m);
        }
        if other {
            self.load_maker(ctx, None);
        }
    }

    /// The picture with the chosen square, and how it looks small.
    fn maker_view(&mut self, ui: &mut Ui, m: &mut Maker) {
        let e = m.edit;
        // Which picture of the GIF is due.
        let part = &m.frames[e.first..=e.last];
        let total: u64 = part.iter().map(|f| f.ms as u64).sum::<u64>().max(1);
        let mut t = (ui.input(|i| i.time) * 1000.0) as u64 % total;
        let mut i = 0;
        while i + 1 < part.len() && t >= part[i].ms as u64 {
            t -= part[i].ms as u64;
            i += 1;
        }
        if part.len() > 1 {
            ui.ctx().request_repaint_after(Duration::from_millis((part[i].ms as u64).saturating_sub(t).max(5)));
        }
        let state = (e.first + i, e.cut_out, e.tolerance);
        if m.tex.as_ref().is_none_or(|x| x.1 != state) {
            let mut img = part[i].img.clone();
            if e.cut_out {
                anim::cut_out(&mut img, e.tolerance);
            }
            let ci = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            match &mut m.tex {
                Some((t, s)) => {
                    t.set(ci, TextureOptions::LINEAR);
                    *s = state;
                }
                None => m.tex = Some((ui.ctx().load_texture("maker", ci, TextureOptions::LINEAR), state)),
            }
        }
        let Some((tex, _)) = &m.tex else { return };
        let size = tex.resolution_vec2();
        let (rect, resp) = ui.allocate_exact_size(vec2(VIEW, VIEW), Sense::drag());
        let draw = |ui: &Ui, rect: Rect| {
            let p = ui.painter_at(rect);
            let (x, y, s) = e.square(size.x, size.y);
            let k = rect.width() / s;
            let r = Rect::from_min_size(rect.min - vec2(x, y) * k, size * k);
            p.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        };
        // Squares behind show what's see-through.
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(70));
        let n = 14;
        let c = VIEW / n as f32;
        for i in 0..n * n {
            if (i / n + i % n) % 2 == 0 {
                p.rect_filled(Rect::from_min_size(rect.min + vec2((i % n) as f32 * c, (i / n) as f32 * c), vec2(c, c)), CornerRadius::ZERO, Color32::from_gray(90));
            }
        }
        draw(ui, rect);
        ui.horizontal(|ui| {
            for s in if m.sticker { [96.0, 48.0] } else { [44.0, 22.0] } {
                let (r, _) = ui.allocate_exact_size(vec2(s, s), Sense::hover());
                draw(ui, r);
            }
        });
        let (_, _, s) = e.square(size.x, size.y);
        if resp.dragged() {
            let d = resp.drag_delta() * s / VIEW;
            let (x, y, _) = e.square(size.x, size.y);
            m.edit.at = (((x + s / 2.0 - d.x) / size.x).clamp(0.0, 1.0), ((y + s / 2.0 - d.y) / size.y).clamp(0.0, 1.0));
        }
        if ui.rect_contains_pointer(rect) {
            let w = ui.input(|i| i.smooth_scroll_delta().y);
            if w != 0.0 {
                let least = size.x.min(size.y) / size.x.max(size.y);
                m.edit.zoom = (m.edit.zoom * (w * 0.004).exp()).clamp(least, 8.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn emojis_are_square_small_and_keep_moving() {
        // A wide GIF: red ball on white, moving.
        let frames: Vec<PicFrame> = (0..12)
            .map(|i| {
                let mut img = RgbaImage::from_pixel(400, 200, Rgba([255, 255, 255, 255]));
                for y in 60..140 {
                    for x in 150 + i * 4..230 + i * 4 {
                        img.put_pixel(x, y, Rgba([220, 30, 30, 255]));
                    }
                }
                PicFrame { img, ms: 80 }
            })
            .collect();
        let e = Edit { zoom: 1.0, at: (0.5, 0.5), first: 2, last: 9, cut_out: true, tolerance: 25 };
        let out = make(&frames, &e, false).unwrap();
        assert!(out.starts_with(b"GIF8") && out.len() < EMOJI_MAX);
        let back = anim::load(&out, 1000, 100).unwrap();
        assert_eq!((back.len(), back[0].img.dimensions()), (8, (EMOJI_SIDE, EMOJI_SIDE)));
        assert_eq!(back[0].img.get_pixel(2, 2).0[3], 0, "the white is gone");
        assert!(back[0].img.get_pixel(64, 64).0[0] > 180);
        // The whole wide picture as a sticker: see-through above and below.
        let e = Edit { zoom: 0.5, cut_out: false, first: 0, last: 0, ..e };
        let one = anim::load(&make(&frames, &e, true).unwrap(), 1000, 100).unwrap();
        assert_eq!((one.len(), one[0].img.dimensions()), (1, (STICKER_SIDE, STICKER_SIDE)));
        assert_eq!((one[0].img.get_pixel(160, 10).0[3], one[0].img.get_pixel(10, 160).0[3]), (0, 255));
    }
}
