//! Styles that are more than colours. A scene is drawn behind everything; after a frame has been laid
//! out, its panels, cards, buttons and text boxes are found by their colours (see `theme::Theme::visuals`)
//! and drawn in the style's material instead, which looks through to the scene. So nothing else in
//! the program has to know about styles.

use super::scenes;
use super::theme::{self, Theme};
use super::toys::{self, Hand, Packed, Toys};
use super::video::{program, Canvas};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use egui::{epaint::RectShape, pos2, Color32, Context, LayerId, PointerButton, Pos2, Rect, Shape};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Aero = 1,
    Liquid = 2,
    Chrome = 3,
    Retro = 4,
    Lava = 5,
    Koi = 6,
}

impl Style {
    #[cfg(test)]
    pub const ALL: [Style; 6] = [Style::Aero, Style::Liquid, Style::Chrome, Style::Retro, Style::Lava, Style::Koi];

    fn scene(self) -> &'static str {
        match self {
            Style::Aero => scenes::AERO,
            Style::Liquid => scenes::LIQUID,
            Style::Chrome => scenes::CHROME,
            Style::Retro => scenes::RETRO,
            Style::Lava => scenes::LAVA,
            Style::Koi => scenes::KOI,
        }
    }
}

/// What a box is; the numbers are those in the shader.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Panel = 0,
    Card = 1,
    Button = 2,
    Field = 3,
    /// A button in a strong colour.
    Vivid = 4,
    Row = 5,
    Title = 6,
    /// What's read: chats, the setup page.
    Page = 7,
}

struct Gl {
    vao: glow::VertexArray,
    scenes: HashMap<usize, glow::Program>,
    surfaces: HashMap<usize, glow::Program>,
    canvas: Option<(Style, Canvas)>,
    /// What never moves in a scene, painted once per size: for the window and for the small picture.
    still: HashMap<bool, [Canvas; 2]>,
    still_program: Option<glow::Program>,
}

/// How things are this frame.
#[derive(Clone, Copy)]
struct Moment {
    time: f32,
    mouse: Pos2,
    click: Pos2,
    since_click: f32,
}

#[derive(Default)]
pub struct Material {
    gl: Arc<Mutex<Option<Gl>>>,
    /// This computer can't do it: the styles are plain colours then.
    broken: Arc<AtomicBool>,
    /// How far each button is into its hover and press animation.
    lively: HashMap<(LayerId, [i32; 4]), (f32, f32)>,
    clicked: Option<(Pos2, f64)>,
    mouse: Option<Pos2>,
    toys: Toys,
    /// What lay over the scene in the last frame.
    solid: Vec<Rect>,
}

/// Give the GL state back as egui had it, whatever happened in between.
unsafe fn give_back(gl: &glow::Context, fbo: Option<glow::Framebuffer>) {
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
        gl.enable(glow::SCISSOR_TEST);
        gl.enable(glow::BLEND);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_vertex_array(None);
    }
}

unsafe fn set(gl: &glow::Context, p: glow::Program, values: &[(&str, &[f32])]) {
    unsafe {
        for (name, v) in values {
            let at = gl.get_uniform_location(p, name);
            match v {
                [a] => gl.uniform_1_f32(at.as_ref(), *a),
                [a, b] => gl.uniform_2_f32(at.as_ref(), *a, *b),
                [a, b, c] => gl.uniform_3_f32(at.as_ref(), *a, *b, *c),
                [a, b, c, d] => gl.uniform_4_f32(at.as_ref(), *a, *b, *c, *d),
                _ => {}
            }
        }
    }
}

impl Gl {
    fn header(gl: &glow::Context) -> Result<&'static str, String> {
        let v = egui_glow::ShaderVersion::get(gl);
        if v.is_new_shader_interface() { Ok(v.version_declaration()) } else { Err("this graphics driver only offers OpenGL 2".into()) }
    }

    unsafe fn scene(&mut self, gl: &glow::Context, s: Style) -> Result<glow::Program, String> {
        if let Some(p) = self.scenes.get(&(s as usize)) {
            return Ok(*p);
        }
        let p = unsafe { program(gl, Self::header(gl)?, "scene", &format!("{}{}{}", scenes::COMMON, scenes::MAIN, s.scene()))? };
        self.scenes.insert(s as usize, p);
        Ok(p)
    }

    unsafe fn surface(&mut self, gl: &glow::Context, s: Style) -> Result<glow::Program, String> {
        if let Some(p) = self.surfaces.get(&(s as usize)) {
            return Ok(*p);
        }
        let p = unsafe { program(gl, Self::header(gl)?, "surface", &format!("#define STYLE {}\n{}", s as usize, scenes::SURFACE))? };
        self.surfaces.insert(s as usize, p);
        Ok(p)
    }

    /// The koi pond's bottom, rocks and path, ready to be looked up.
    unsafe fn paint_still(&mut self, gl: &glow::Context, size: (i32, i32), small: bool) -> Result<(), String> {
        unsafe {
            if self.still.get(&small).is_none_or(|c| c[0].size != size) {
                for c in self.still.remove(&small).into_iter().flatten() {
                    c.delete(gl);
                }
                let p = match self.still_program {
                    Some(p) => p,
                    None => *self.still_program.insert(program(gl, Self::header(gl)?, "still", &format!("{}{}", scenes::COMMON, scenes::KOI_STILL))?),
                };
                let to = [Canvas::new(gl, size, false)?, Canvas::new(gl, size, false)?];
                gl.use_program(Some(p));
                gl.bind_vertex_array(Some(self.vao));
                gl.viewport(0, 0, size.0, size.1);
                gl.disable(glow::BLEND);
                gl.disable(glow::SCISSOR_TEST);
                for (i, c) in to.iter().enumerate() {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(c.fbo));
                    set(gl, p, &[("u_flip", &[1.0]), ("u_aspect", &[size.0 as f32 / size.1 as f32]), ("u_part", &[i as f32])]);
                    gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                }
                self.still.insert(small, to);
            }
            Ok(())
        }
    }

    /// Draw a style's scene to where it's bound: the whole of `viewport`.
    unsafe fn draw_scene(&mut self, gl: &glow::Context, s: Style, viewport: [i32; 4], all: Rect, m: Moment, toys: &Packed, flip: f32) -> Result<(), String> {
        unsafe {
            let p = self.scene(gl, s)?;
            let part = |q: Pos2| [(q.x - all.left()) / all.width(), (q.y - all.top()) / all.height()];
            let c = part(m.click);
            gl.use_program(Some(p));
            gl.bind_vertex_array(Some(self.vao));
            gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            set(gl, p, &[("u_flip", &[flip]), ("u_time", &[m.time]), ("u_mouse", &part(m.mouse)), ("u_click", &[c[0], c[1], m.since_click]), ("u_aspect", &[all.width() / all.height()])]);
            if !toys.a.is_empty() {
                gl.uniform_4_f32_slice(gl.get_uniform_location(p, "u_toy").as_ref(), &toys.a);
                gl.uniform_4_f32_slice(gl.get_uniform_location(p, "u_toy2").as_ref(), &toys.b);
            }
            set(gl, p, &[("u_count", &[(toys.a.len() / 4) as f32])]);
            if let (Style::Koi, Some(still)) = (s, self.still.get(&(flip < 0.0))) {
                for (i, c) in still.iter().enumerate() {
                    gl.active_texture(glow::TEXTURE0 + i as u32);
                    gl.bind_texture(glow::TEXTURE_2D, Some(c.tex));
                }
            }
            gl.disable(glow::BLEND);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            Ok(())
        }
    }
}

/// How close two fills are to being the same colour, when one may have been faded as a whole.
/// Returns how faded it is.
fn same(fill: Color32, want: Color32) -> Option<f32> {
    if fill == want {
        return Some(1.0);
    }
    if fill.a() == 0 || want.a() == 0 || fill.a() >= want.a() {
        return None;
    }
    let k = fill.a() as f32 / want.a() as f32;
    let near = |a: u8, b: u8| (a as f32 - b as f32 * k).abs() <= 1.3;
    (near(fill.r(), want.r()) && near(fill.g(), want.g()) && near(fill.b(), want.b())).then_some(k)
}

/// What a filled box is, and how faded. None: it stays as it is.
fn kind_of(r: &RectShape, t: &Theme) -> Option<(Kind, f32)> {
    // (A colour as it is goes before one that it might be a faded version of.)
    kind_if(r, t, false).or_else(|| if r.fill.a() < 255 { kind_if(r, t, true) } else { None })
}

fn kind_if(r: &RectShape, t: &Theme, faded: bool) -> Option<(Kind, f32)> {
    if r.blur_width > 0.0 || r.brush.is_some() || r.fill.a() == 0 {
        return None;
    }
    let (w, h) = (r.rect.width(), r.rect.height());
    let round = r.corner_radius != egui::CornerRadius::ZERO || t.round == 0.0;
    let any = |list: &[Color32]| list.iter().find_map(|c| same(r.fill, *c).filter(|k| faded || *k == 1.0));
    let over = |c: Color32| c.gamma_multiply(theme::SOLID);
    if let Some(a) = any(&[theme::mark(t.input, 1), theme::mark(t.hover, 1), theme::mark(t.accent_dark, 1)]) {
        // (Sliders' rails and the like are too thin.)
        return (h >= 12.0 && w >= 12.0).then_some((Kind::Button, a));
    }
    if let Some(a) = any(&[theme::mark(t.main, 2)]) {
        return Some((Kind::Page, a));
    }
    if let Some(a) = any(&[t.card, over(t.card)]) {
        return if w.max(h) <= 64.0 && h >= 20.0 && w == h { Some((Kind::Button, a)) } else if h < 42.0 { Some((Kind::Row, a)) } else { Some((Kind::Card, a)) };
    }
    if h >= 20.0 && w >= 20.0 && round {
        if let Some(a) = any(&[t.accent, t.accent_dark, t.live, t.go, t.green]) {
            return Some((Kind::Vivid, a));
        }
    }
    if let Some(a) = any(&[t.side]) {
        let c = r.corner_radius;
        if h < 44.0 && w > 100.0 && (c.nw != c.sw || t.round == 0.0) {
            return Some((Kind::Title, a));
        }
        if c != egui::CornerRadius::ZERO {
            return Some((Kind::Card, a));
        }
    }
    if let Some(a) = any(&[over(t.rail), over(t.side), over(t.panel), over(t.main), t.rail, t.side, t.panel, over(super::c_stage()), super::c_call_bg()]) {
        return (w > 40.0 && h > 40.0).then_some((Kind::Panel, a));
    }
    if w == h && (10.0..18.0).contains(&h) {
        // A checkbox.
        return any(&[t.input, t.hover, t.accent]).map(|a| (Kind::Field, a));
    }
    if h >= 18.0 && w >= 18.0 {
        if let Some(a) = any(&[t.hover]) {
            return Some((if w == h { Kind::Button } else { Kind::Row }, a));
        }
        if let Some(a) = any(&[t.input]) {
            return Some((Kind::Field, a));
        }
        if round && w > 60.0 {
            return any(&[t.main]).map(|a| (Kind::Field, a));
        }
    }
    None
}

impl Material {
    pub fn works(&self) -> bool {
        !self.broken.load(Relaxed)
    }

    fn moment(&self, ctx: &Context, moving: bool) -> Moment {
        let now = ctx.input(|i| i.time);
        let (click, at) = self.clicked.filter(|_| moving).unwrap_or((Pos2::ZERO, -99.0));
        // (Hours later the numbers would be too large for the graphics card to be exact.)
        let time = if moving { (now % 7200.0) as f32 } else { 20.0 };
        Moment { time: time + 20.0, mouse: self.mouse.filter(|_| moving).unwrap_or(pos2(-9999.0, -9999.0)), click, since_click: ((now - at) as f32).min(60.0) }
    }

    /// Note where the pointer is and what it clicked. Once per frame, before anything is drawn.
    pub fn follow(&mut self, ctx: &Context) {
        let (mouse, pressed, now) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.button_pressed(PointerButton::Primary), i.time));
        self.mouse = mouse;
        if let (true, Some(p)) = (pressed, mouse) {
            self.clicked = Some((p, now));
        }
    }

    /// Let the scene's bubbles, mail or wax move, and be played with where nothing lies over them.
    /// Returns the number of a letter that was just opened.
    pub fn play(&mut self, ctx: &Context, root: LayerId, all: Rect, s: Style) -> Option<u32> {
        let (dt, pressed, down) = ctx.input(|i| (i.stable_dt, i.pointer.button_pressed(PointerButton::Primary), i.pointer.button_down(PointerButton::Primary)));
        let free = self.mouse.is_some_and(|p| all.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l == root) && !self.solid.iter().any(|r| r.contains(p)));
        let hand = Hand { at: self.mouse.map(|p| (p - all.min) / all.height()), free, pressed, down };
        self.toys.step(s, all.width() / all.height(), dt, hand)
    }

    /// The open letter was closed.
    pub fn letter_read(&mut self) {
        self.toys.read();
    }

    /// Whether a click is still making waves, or something is being played with.
    pub fn stirred(&self, ctx: &Context) -> bool {
        self.toys.lively() || self.clicked.is_some_and(|c| ctx.input(|i| i.time) - c.1 < 1.6)
    }

    /// The scene, over the whole window. `still`: the last one is kept (something needs the
    /// graphics card more).
    pub fn scene(&self, ui: &egui::Ui, all: Rect, s: Style, moving: bool, still: bool) {
        let (cell, broken, m, toys) = (self.gl.clone(), self.broken.clone(), self.moment(ui.ctx(), moving), self.toys.packed());
        let cb = egui_glow::CallbackFn::new(move |info, painter: &egui_glow::Painter| unsafe {
            let gl = painter.gl();
            let fbo = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let [w, h] = info.screen_size_px.map(|v| v as i32);
            let mut draw = || -> Result<(), String> {
                let mut cell = cell.lock().unwrap();
                if cell.is_none() {
                    *cell = Some(Gl { vao: gl.create_vertex_array()?, scenes: HashMap::new(), surfaces: HashMap::new(), canvas: None, still: HashMap::new(), still_program: None });
                }
                let g = cell.as_mut().unwrap();
                // Two thirds of the window's pixels are plenty for something this soft.
                // (Not for the pond: that's full of small things.)
                let k = if s == Style::Koi { (2200.0 / w.max(h) as f32).min(1.0) } else { (1600.0 / w.max(h) as f32).min(0.67) };
                let size = (((w as f32 * k) as i32).max(8), ((h as f32 * k) as i32).max(8));
                let fits = g.canvas.as_ref().is_some_and(|(of, c)| *of == s && c.size == size);
                if !fits {
                    if let Some((_, c)) = g.canvas.take() {
                        c.delete(gl);
                    }
                    g.canvas = Some((s, Canvas::new(gl, size, false)?));
                }
                if !fits || !still {
                    if s == Style::Koi {
                        g.paint_still(gl, size, false)?;
                    }
                    let c = &g.canvas.as_ref().unwrap().1;
                    let (to, tex) = (c.fbo, c.tex);
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to));
                    gl.disable(glow::SCISSOR_TEST);
                    g.draw_scene(gl, s, [0, 0, size.0, size.1], all, m, &toys, 1.0)?;
                    // Smaller and smaller copies, for looking at it through frosted glass.
                    gl.active_texture(glow::TEXTURE0);
                    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                    gl.generate_mipmap(glow::TEXTURE_2D);
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
                }
                let c = &g.canvas.as_ref().unwrap().1;
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(c.fbo));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, fbo);
                gl.disable(glow::SCISSOR_TEST);
                // The canvas has its first row at the top, the window at the bottom.
                let sharp = if s == Style::Retro { glow::NEAREST } else { glow::LINEAR };
                gl.blit_framebuffer(0, 0, size.0, size.1, 0, h, w, 0, glow::COLOR_BUFFER_BIT, sharp);
                g.surface(gl, s).map(|_| ())
            };
            if let Err(e) = draw() {
                if !broken.swap(true, Relaxed) {
                    crate::settings::log_line(&format!("styles: {e}"));
                }
            }
            give_back(gl, fbo);
        });
        ui.painter().add(egui::PaintCallback { rect: all, callback: Arc::new(cb) });
    }

    /// A small moving picture of a style.
    pub fn sample(&self, ui: &egui::Ui, rect: Rect, s: Style, moving: bool) {
        if !self.works() {
            return;
        }
        let (cell, broken, m) = (self.gl.clone(), self.broken.clone(), self.moment(ui.ctx(), moving));
        let toys = toys::sample(s, rect.width() / rect.height(), m.time);
        let cb = egui_glow::CallbackFn::new(move |info, painter: &egui_glow::Painter| unsafe {
            let gl = painter.gl();
            let fbo = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let mut cell = cell.lock().unwrap();
            let Some(g) = cell.get_or_insert_with(|| Gl { vao: gl.create_vertex_array().unwrap(), scenes: HashMap::new(), surfaces: HashMap::new(), canvas: None, still: HashMap::new(), still_program: None }).into() else { return };
            // (Worked out here, since egui's own is cut off at the window's edge.)
            let u = info.pixels_per_point;
            let at = [(rect.left() * u) as i32, info.screen_size_px[1] as i32 - (rect.bottom() * u) as i32, (rect.width() * u) as i32, (rect.height() * u) as i32];
            let mut draw = || {
                if s == Style::Koi {
                    let scissor = gl.is_enabled(glow::SCISSOR_TEST);
                    g.paint_still(gl, (at[2].max(8), at[3].max(8)), true)?;
                    gl.bind_framebuffer(glow::FRAMEBUFFER, fbo);
                    if scissor {
                        gl.enable(glow::SCISSOR_TEST);
                    }
                }
                g.draw_scene(gl, s, at, rect, m, &toys, -1.0)
            };
            if let Err(e) = draw() {
                broken.store(true, Relaxed);
                crate::settings::log_line(&format!("styles: {e}"));
            }
            give_back(gl, fbo);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }

    /// Turn what this frame drew into the style's material. Last thing in a frame.
    pub fn dress(&mut self, ctx: &Context, root: LayerId, s: Style, moving: bool) {
        let t = theme::theme();
        let m = self.moment(ctx, moving);
        let (dt, down) = ctx.input(|i| (i.stable_dt.min(0.1), i.pointer.primary_down()));
        let under = self.mouse.and_then(|p| ctx.layer_id_at(p));
        let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
        if !layers.contains(&root) {
            layers.push(root);
        }
        let (before, gl) = (std::mem::take(&mut self.lively), self.gl.clone());
        let mut busy = false;
        let mut lively = HashMap::new();
        let mouse = self.mouse;
        let mut solid = Vec::new();
        ctx.graphics_mut(|g| {
            for layer in layers {
                let Some(list) = g.get_mut(layer) else { continue };
                let on_top = under.map_or(layer == root, |u| u == layer);
                for i in 0..list.next_idx().0 {
                    list.mutate_shape(egui::layers::ShapeIdx(i), |cs| {
                        let clip = cs.clip_rect;
                        dress_shape(&mut cs.shape, &mut |r| {
                            if layer == root && r.fill.a() > 0 {
                                solid.push(r.rect.intersect(clip));
                            }
                            let (kind, fade) = kind_of(r, &t)?;
                            if !clip.intersects(r.rect.expand(14.0)) {
                                return None;
                            }
                            let (mut hover, mut press) = (0.0, 0.0);
                            if matches!(kind, Kind::Button | Kind::Vivid) {
                                let on = on_top && fade > 0.95 && mouse.is_some_and(|p| r.rect.contains(p) && clip.contains(p));
                                let key = (layer, [r.rect.left(), r.rect.top(), r.rect.width(), r.rect.height()].map(|v| v.round() as i32));
                                let (h, p) = before.get(&key).copied().unwrap_or_default();
                                let to = |v: f32, on: bool, secs: f32| if on { (v + dt / secs).min(1.0) } else { (v - dt / secs).max(0.0) };
                                (hover, press) = (to(h, on, 0.35), to(p, on && down, 0.09));
                                if hover > 0.0 || press > 0.0 {
                                    // Some keep moving for as long as the pointer stays.
                                    busy |= (hover > 0.0 && hover < 1.0) || (press > 0.0 && press < 1.0) || (moving && matches!(s, Style::Chrome | Style::Retro | Style::Lava | Style::Koi));
                                    lively.insert(key, (hover, press));
                                }
                            } else if kind == Kind::Field && r.stroke.color == t.accent {
                                hover = 1.0;
                            }
                            Some(surface(&gl, s, r, kind, fade, hover, press, m, t.accent))
                        });
                    });
                }
            }
        });
        self.lively = lively;
        self.solid = solid;
        if moving && self.toys.over {
            ctx.set_cursor_icon(if s == Style::Koi { egui::CursorIcon::PointingHand } else if self.toys.holding() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        if busy {
            ctx.request_repaint();
        }
    }
}

fn dress_shape(shape: &mut Shape, f: &mut impl FnMut(&RectShape) -> Option<Shape>) {
    match shape {
        Shape::Vec(all) => all.iter_mut().for_each(|s| dress_shape(s, f)),
        Shape::Rect(r) => {
            if let Some(new) = f(r) {
                *shape = new;
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn surface(cell: &Arc<Mutex<Option<Gl>>>, s: Style, r: &RectShape, kind: Kind, fade: f32, hover: f32, press: f32, m: Moment, glow_color: Color32) -> Shape {
    let (cell, rect) = (cell.clone(), r.rect);
    let radii = [r.corner_radius.nw as f32, r.corner_radius.sw as f32];
    let part = |c: Color32| [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0];
    // (The fill may be faded; its own colour is what's wanted.)
    let [cr, cg, cb, ca] = r.fill.to_srgba_unmultiplied();
    let tint = if ca == 0 { Color32::BLACK } else { Color32::from_rgb(cr, cg, cb) };
    let draw = egui_glow::CallbackFn::new(move |info, painter: &egui_glow::Painter| unsafe {
        let gl = painter.gl();
        let mut cell = cell.lock().unwrap();
        let Some(g) = cell.as_mut() else { return };
        let (Ok(p), Some(tex)) = (g.surface(gl, s), g.canvas.as_ref().map(|c| c.1.tex)) else { return };
        let u = info.pixels_per_point;
        let [w, h] = info.screen_size_px.map(|v| v as f32);
        // On whole pixels, as egui has its own boxes.
        let (x0, y0, x1, y1) = ((rect.left() * u).round(), (rect.top() * u).round(), (rect.right() * u).round(), (rect.bottom() * u).round());
        gl.use_program(Some(p));
        gl.bind_vertex_array(Some(g.vao));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        set(
            gl,
            p,
            &[
                ("u_flip", &[-1.0]),
                ("u_screen", &[w, h]),
                ("u_box", &[(x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0]),
                ("u_rad", &radii.map(|r| r * u)),
                ("u_ppp", &[u]),
                ("u_kind", &[kind as usize as f32]),
                ("u_hover", &[hover]),
                ("u_press", &[press]),
                ("u_alpha", &[fade]),
                ("u_time", &[m.time]),
                ("u_tint", &part(tint)),
                ("u_glow", &part(glow_color)),
                ("u_mouse", &[m.mouse.x * u, m.mouse.y * u]),
                ("u_click", &[m.click.x * u, m.click.y * u, m.since_click, 0.0]),
            ],
        );
        gl.enable(glow::BLEND);
        gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        gl.bind_vertex_array(None);
    });
    // Room for what lies around a box: shadows, and buttons that swell.
    let room = if matches!(kind, Kind::Card | Kind::Button | Kind::Vivid) { 14.0 } else { 0.0 };
    Shape::Callback(egui::PaintCallback { rect: rect.expand(room), callback: Arc::new(draw) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, CornerRadius};

    fn kind(w: f32, h: f32, r: u8, fill: Color32, t: &Theme) -> Option<Kind> {
        kind_of(&RectShape::filled(Rect::from_min_size(pos2(10.0, 10.0), vec2(w, h)), CornerRadius::same(r), fill), t).map(|k| k.0)
    }

    #[test]
    fn boxes_are_told_apart_in_every_style() {
        for s in super::super::skins::SKINS.iter().filter(|s| s.style.is_some()) {
            let t = s.theme(None);
            let r = if t.round == 0.0 { 0 } else { 8 };
            assert_eq!(kind(90.0, 28.0, r, theme::mark(t.input, 1), &t), Some(Kind::Button), "{}", s.id);
            assert_eq!(kind(90.0, 28.0, r, theme::mark(t.hover, 1), &t), Some(Kind::Button), "{}", s.id);
            assert_eq!(kind(300.0, 28.0, r, t.input, &t), Some(Kind::Field), "{}", s.id);
            assert_eq!(kind(500.0, 200.0, r, t.card, &t), Some(Kind::Card), "{}", s.id);
            assert_eq!(kind(90.0, 28.0, r, t.accent, &t), Some(Kind::Vivid), "{}", s.id);
            assert_eq!(kind(240.0, 600.0, 0, t.side.gamma_multiply(theme::SOLID), &t), Some(Kind::Panel), "{}", s.id);
            assert_eq!(kind(700.0, 600.0, 0, theme::mark(t.main, 2), &t), Some(Kind::Page), "{}", s.id);
            assert_eq!(kind(200.0, 30.0, r, t.hover, &t), Some(Kind::Row), "{}", s.id);
            // Somebody's own colour is left alone.
            assert_eq!(kind(90.0, 28.0, r, Color32::from_rgb(1, 200, 90), &t), None);
        }
        assert_eq!(same(Color32::from_rgb(200, 100, 50).gamma_multiply(0.5), Color32::from_rgb(200, 100, 50)).map(|k| (k * 10.0).round()), Some(5.0));
    }

    #[test]
    fn every_style_is_in_the_list_once() {
        for s in Style::ALL {
            assert_eq!(super::super::skins::SKINS.iter().filter(|k| k.style == Some(s)).count(), 1);
        }
    }
}
