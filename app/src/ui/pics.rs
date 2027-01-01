//! Pictures of looks, emojis and stickers on screen: fetched when missing, decoded in the
//! background, moving ones played, and forgotten again when they haven't been shown for a while.

use super::*;
use crate::anim::Frame as PicFrame;
use egui::{pos2, Rect, Shape};
use std::sync::Mutex;

/// Largest size a picture is kept at in memory: stills, and moving ones.
const STILL: u32 = 1920;
const MOVING_FRAMES: usize = 200;

pub(super) enum Pic {
    Loading(Arc<Mutex<Option<Result<Vec<PicFrame>, String>>>>),
    Ready(Shown),
    /// It can't be read.
    Bad,
}

pub(super) struct Shown {
    frames: Vec<(Arc<ColorImage>, u32)>,
    total: u64,
    now: usize,
    tex: TextureHandle,
    used: Instant,
}

/// Everything about pictures the window keeps.
#[derive(Default)]
pub(super) struct Pics {
    all: HashMap<String, Pic>,
    swept: Option<Instant>,
}

/// Something being made from a picked picture, and what it's for.
pub(super) struct PicJob {
    pub target: Target,
    pub rx: Receiver<Result<Option<String>, String>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Target {
    ProfileBackground,
    ServerBackground,
    ServerIcon,
    /// Behind everything, in the Classic look.
    AppBackground,
    /// Behind you on camera, and something to wear there.
    CameraBackground,
    Prop,
}

fn to_color(img: &image::RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

impl HearthApp {
    /// Whether things may move: switched on, and the window is being looked at.
    pub(super) fn moving(&self, ctx: &egui::Context) -> bool {
        self.settings.show_effects && (self.screenshot.is_some() || ctx.input(|i| i.viewport().focused.unwrap_or(true)))
    }

    /// A picture by its id, as it looks right now. None while it isn't here yet.
    pub(super) fn pic(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        let moving = self.moving(ctx);
        let p = match self.pics.all.get_mut(id) {
            Some(p) => p,
            None => {
                if crate::pictures::path(id).is_none() {
                    // Ask whoever is on screen; it's looked for again when something arrives.
                    if let Some(c) = &self.client {
                        c.want_picture(id);
                        ctx.request_repaint_after(Duration::from_secs(2));
                    }
                    return None;
                }
                let cell = Arc::new(Mutex::new(None));
                let (c2, id2, ctx2) = (cell.clone(), id.to_string(), ctx.clone());
                std::thread::spawn(move || {
                    let r = crate::pictures::read(&id2).ok_or_else(|| "it's gone".to_string()).and_then(|b| crate::anim::load(&b, STILL, MOVING_FRAMES));
                    *c2.lock().unwrap() = Some(r);
                    ctx2.request_repaint();
                });
                self.pics.all.entry(id.to_string()).or_insert(Pic::Loading(cell))
            }
        };
        if let Pic::Loading(cell) = p {
            let done = cell.lock().unwrap().take()?;
            *p = match done {
                Ok(f) if !f.is_empty() => {
                    let frames: Vec<_> = f.iter().map(|f| (Arc::new(to_color(&f.img)), f.ms)).collect();
                    Pic::Ready(Shown {
                        total: frames.iter().map(|f| f.1 as u64).sum(),
                        now: 0,
                        tex: ctx.load_texture(format!("pic-{id}"), frames[0].0.clone(), TextureOptions::LINEAR),
                        frames,
                        used: Instant::now(),
                    })
                }
                _ => Pic::Bad,
            };
        }
        let Pic::Ready(s) = p else { return None };
        s.used = Instant::now();
        if s.frames.len() > 1 && s.total > 0 && moving {
            let mut t = (ctx.input(|i| i.time) * 1000.0) as u64 % s.total;
            let mut i = 0;
            while t >= s.frames[i].1 as u64 && i + 1 < s.frames.len() {
                t -= s.frames[i].1 as u64;
                i += 1;
            }
            if i != s.now {
                s.now = i;
                s.tex.set(s.frames[i].0.clone(), TextureOptions::LINEAR);
            }
            ctx.request_repaint_after(Duration::from_millis((s.frames[i].1 as u64).saturating_sub(t).max(5)));
        }
        Some(s.tex.clone())
    }

    /// Whether a picture turned out to be unreadable.
    pub(super) fn pic_bad(&self, id: &str) -> bool {
        matches!(self.pics.all.get(id), Some(Pic::Bad))
    }

    pub(super) fn pics_upkeep(&mut self, ctx: &egui::Context) {
        if self.pics.swept.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) {
            self.pics.swept = Some(Instant::now());
            self.pics.all.retain(|_, p| !matches!(p, Pic::Ready(s) if s.used.elapsed() > Duration::from_secs(90)));
        }
        let done = self.pic_job.as_ref().and_then(|j| Some((j.target, j.rx.try_recv().ok()?)));
        if let Some((target, r)) = done {
            self.pic_job = None;
            match r {
                Ok(Some(id)) => match target {
                    Target::ProfileBackground => self.profile_draft.look.picture = Some(id),
                    Target::AppBackground => {
                        self.settings.classic.look.picture = Some(id);
                        self.settings.save();
                    }
                    Target::ServerBackground => {
                        if let Some(d) = &mut self.look_draft {
                            d.look.picture = Some(id);
                        }
                    }
                    Target::CameraBackground | Target::Prop => self.use_camera_picture(target, id),
                    Target::ServerIcon => {
                        if let Some(d) = &mut self.look_draft {
                            d.icon = Some(id);
                        }
                    }
                },
                Ok(None) => {}
                Err(e) => self.toast(e),
            }
            ctx.request_repaint();
        }
    }

    /// Let the user pick a picture for something, and get it ready.
    pub(super) fn choose_picture(&mut self, ctx: &egui::Context, target: Target) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, parent) = (ctx.clone(), self.parent_window());
        std::thread::spawn(move || {
            let r = crate::client::pick_files("Choose a picture or GIF", parent, crate::client::Pick::Image).and_then(|f| match f.first() {
                None => Ok(None),
                Some(p) => make_picture(p, target).map(Some),
            });
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.pic_job = Some(PicJob { target, rx });
    }

    // ------------------------------------------------------------ backgrounds

    /// Draw a look's background and effect into `rect`.
    pub(super) fn paint_look(&mut self, ui: &Ui, rect: Rect, look: &Look, radius: f32) {
        if look.is_plain() && theme::theme().styled && radius == 0.0 {
            return; // the app's own style is there already
        }
        let ctx = ui.ctx().clone();
        let p = ui.painter_at(rect);
        let theme = theme::Theme::from_look(look);
        p.add(rounded(rect, radius, None, |_| (pos2(0.0, 0.0), theme.main)));
        let mut drawn = false;
        if let Some(tex) = look.picture.as_ref().and_then(|id| self.pic(&ctx, id)) {
            // Fill the whole area, cutting off what sticks out.
            let s = tex.resolution_vec2();
            let k = (rect.width() / s.x).max(rect.height() / s.y);
            let part = rect.size() / (s * k);
            let uv = |q: egui::Pos2| {
                let r = (q - rect.min) / rect.size();
                pos2(0.5 + (r.x - 0.5) * part.x, 0.5 + (r.y - 0.5) * part.y)
            };
            p.add(rounded(rect, radius, Some(tex.id()), |q| (uv(q), Color32::WHITE)));
            drawn = true;
        } else if let Some([a, b]) = look.gradient {
            let (a, b) = (theme::from_rgb(a), theme::from_rgb(b));
            p.add(rounded(rect, radius, None, |q| {
                let r = (q - rect.min) / rect.size();
                (pos2(0.0, 0.0), theme::mix(a, b, (r.x * 0.35 + r.y * 0.65).clamp(0.0, 1.0)))
            }));
            drawn = true;
        }
        if drawn && look.dim > 0 {
            let c = theme.main.gamma_multiply(look.dim.min(100) as f32 / 100.0);
            p.add(rounded(rect, radius, None, |_| (pos2(0.0, 0.0), c)));
        }
        if effects::known(&look.effect) && self.settings.show_effects {
            let t = ctx.input(|i| i.time);
            let color = look.effect_color.unwrap_or(effects::usual_color(&look.effect));
            p.extend(effects::shapes(rect, &look.effect, color, look.amount, t));
            if self.moving(&ctx) {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
    }
}

/// Read a picked picture file and make what it's for out of it. Returns its id.
pub(super) fn make_picture(p: &std::path::Path, target: Target) -> Result<String, String> {
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if size > 200 * 1024 * 1024 {
        return Err("That file is too big to use as a picture.".into());
    }
    let bytes = std::fs::read(p).map_err(|e| format!("Couldn't read that file: {e}"))?;
    let out = match target {
        Target::ServerIcon => crate::anim::icon(&bytes)?,
        // See-through parts stay.
        Target::Prop => image::load_from_memory(&bytes).map_err(|_| "That isn't a picture Hearth can read.".to_string()).and_then(|i| {
            let mut out = std::io::Cursor::new(Vec::new());
            i.thumbnail(512, 512).write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
            Ok(out.into_inner())
        })?,
        _ => crate::anim::background(&bytes)?,
    };
    crate::pictures::keep(&out)
}

/// A filled rectangle with round corners whose colour (or place in a picture) is given for every
/// point of it.
pub(super) fn rounded(rect: Rect, radius: f32, tex: Option<egui::TextureId>, at: impl Fn(egui::Pos2) -> (egui::Pos2, Color32)) -> Shape {
    let mut m = egui::Mesh::with_texture(tex.unwrap_or_default());
    let mut vertex = |p: egui::Pos2| {
        let (uv, color) = at(p);
        m.vertices.push(egui::epaint::Vertex { pos: p, uv: if tex.is_some() { uv } else { egui::epaint::WHITE_UV }, color });
    };
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    vertex(rect.center());
    let mut n = 0u32;
    for (corner, from) in [
        (rect.left_top() + vec2(r, r), 180.0f32),
        (rect.right_top() + vec2(-r, r), 270.0),
        (rect.right_bottom() + vec2(-r, -r), 0.0),
        (rect.left_bottom() + vec2(r, -r), 90.0),
    ] {
        for i in 0..=8 {
            let a = (from + i as f32 * 90.0 / 8.0).to_radians();
            vertex(corner + vec2(a.cos(), a.sin()) * r);
            n += 1;
        }
    }
    for i in 0..n {
        m.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    Shape::mesh(m)
}
