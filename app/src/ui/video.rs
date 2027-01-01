//! Drawing streams on the graphics card. Decoded pictures arrive as NV12 (a brightness plane and a
//! half-size colour plane); they are uploaded as two small textures and turned into colours by a
//! shader while egui paints, so the processor never converts or copies a picture into RGBA. At 4K
//! that is 12 MB per picture instead of 33 MB, uploaded once instead of copied three times.
//!
//! Whoever watches can also have the picture made better on their own graphics card, whatever
//! quality is being sent: upscaling (AMD's FSR 1) and frame generation (pictures made in between the
//! real ones, following what moves). `Tune` has their settings. Neither costs the person sharing anything.

use super::shaders;
use super::watch::Place;
use crate::media::{nv12_size, VideoFrame};
use crate::settings::Tune;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use egui::{Painter, Rect};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How to show a stream.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    /// The part of the picture to show: left, top, width and height, from 0 to 1.
    pub part: [f32; 4],
    pub tune: Tune,
}

impl Default for Look {
    fn default() -> Self {
        Look { part: [0.0, 0.0, 1.0, 1.0], tune: Tune::default() }
    }
}

/// Blocks of 4 pixels times two to this power at the coarsest step; `Tune::blocks` is the finest.
const COARSEST: i32 = 5;
/// Longer than this between two pictures is a pause (a still screen), not motion.
const PAUSE: Duration = Duration::from_millis(110);

/// A texture that can be drawn into.
pub(super) struct Canvas {
    pub tex: glow::Texture,
    pub fbo: glow::Framebuffer,
    pub size: (i32, i32),
}

/// When pictures come in, evened out: networks deliver them a little early or late.
struct Pace {
    due: Instant,
    period: f32,
    /// Screen updates since the last picture, and on average.
    draws: u32,
    draws_per_picture: f32,
}

/// Textures for one stream, kept on the graphics card between pictures.
struct StreamTextures {
    y: glow::Texture,
    uv: glow::Texture,
    size: (u32, u32),
    seq: u64,
    used: Instant,
    /// The newest picture and the one before in colour (only while something needs them).
    colour: [Option<Canvas>; 2],
    /// Which of the two is the newest, and how many are filled.
    newest: usize,
    filled: usize,
    motion: Vec<Canvas>,
    motion_for: u64,
    between: Option<Canvas>,
    /// Which one that is: picture, time and settings.
    between_is: Option<(u64, f32, Tune)>,
    large: Option<Canvas>,
    sharp: Option<Canvas>,
    pace: Option<Pace>,
    /// The picture and time shown last.
    at: Option<(u64, f32)>,
}

struct Programs {
    convert: glow::Program,
    copy: glow::Program,
    easu: glow::Program,
    rcas: glow::Program,
    motion: glow::Program,
    between: glow::Program,
}

/// The shaders and textures. Made on first use (inside a paint callback, where the GL context is).
struct Gl {
    p: Programs,
    vao: glow::VertexArray,
    streams: HashMap<(usize, Place), StreamTextures>,
    /// Motion needs textures with fractions; without them "smooth motion" isn't offered.
    no_motion: bool,
}

#[derive(Clone, Default)]
pub struct VideoRenderer {
    gl: Arc<Mutex<Option<Result<Gl, String>>>>,
    /// Pictures shown per second with smooth motion, by stream (only while it adds any).
    shown: Arc<Mutex<HashMap<usize, Shown>>>,
}

struct Shown {
    since: Instant,
    count: u32,
    per_second: f32,
}

/// HEARTH_VIDEO_DEBUG: log picture contents and GL state now and then (for checking the renderer).
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HEARTH_VIDEO_DEBUG").is_some())
}

/// Streams not drawn for this long give their textures back.
const IDLE_TEXTURES: Duration = Duration::from_secs(5);

pub(super) unsafe fn program(gl: &glow::Context, header: &str, name: &str, fragment: &str) -> Result<glow::Program, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut made = Vec::new();
        for (kind, body) in [(glow::VERTEX_SHADER, shaders::VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
            let sh = gl.create_shader(kind)?;
            gl.shader_source(sh, &format!("{header}\nprecision highp float;\nprecision highp int;\n{body}"));
            gl.compile_shader(sh);
            if !gl.get_shader_compile_status(sh) {
                return Err(format!("{name}: {}", gl.get_shader_info_log(sh)));
            }
            gl.attach_shader(program, sh);
            made.push(sh);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(format!("{name}: {}", gl.get_program_info_log(program)));
        }
        for sh in made {
            gl.detach_shader(program, sh);
            gl.delete_shader(sh);
        }
        // The textures' places never change.
        gl.use_program(Some(program));
        for (i, n) in ["u_a", "u_b", "u_coarse"].iter().enumerate() {
            gl.uniform_1_i32(gl.get_uniform_location(program, n).as_ref(), i as i32);
        }
        Ok(program)
    }
}

unsafe fn compile(gl: &glow::Context, header: &str) -> Result<Gl, String> {
    unsafe {
        let p = Programs {
            convert: program(gl, header, "convert", shaders::CONVERT)?,
            copy: program(gl, header, "copy", shaders::COPY)?,
            easu: program(gl, header, "easu", shaders::EASU)?,
            rcas: program(gl, header, "rcas", shaders::RCAS)?,
            motion: program(gl, header, "motion", shaders::MOTION)?,
            between: program(gl, header, "between", shaders::BETWEEN)?,
        };
        Ok(Gl { p, vao: gl.create_vertex_array()?, streams: HashMap::new(), no_motion: false })
    }
}

unsafe fn new_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
    unsafe {
        let t = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        for (k, v) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
        }
        Ok(t)
    }
}

impl Canvas {
    pub(super) unsafe fn new(gl: &glow::Context, size: (i32, i32), fractions: bool) -> Result<Canvas, String> {
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            let tex = new_texture(gl)?;
            let (internal, kind) = if fractions { (glow::RGBA16F, glow::HALF_FLOAT) } else { (glow::RGBA8, glow::UNSIGNED_BYTE) };
            gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, size.0, size.1, 0, glow::RGBA, kind, glow::PixelUnpackData::Slice(None));
            let fbo = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            let c = Canvas { tex, fbo, size };
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                c.delete(gl);
                return Err("this graphics driver can't draw into that kind of texture".into());
            }
            Ok(c)
        }
    }

    /// The canvas in `slot`, made (again) if it's missing or another size.
    unsafe fn ensure<'a>(gl: &glow::Context, slot: &'a mut Option<Canvas>, size: (i32, i32)) -> Result<&'a Canvas, String> {
        unsafe {
            if slot.as_ref().is_none_or(|c| c.size != size) {
                if let Some(c) = slot.take() {
                    c.delete(gl);
                }
                *slot = Some(Canvas::new(gl, size, false)?);
            }
            Ok(slot.as_ref().unwrap())
        }
    }

    pub(super) unsafe fn delete(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

/// Upload a new picture into the stream's two textures (re-making them when the size changed).
unsafe fn upload(gl: &glow::Context, st: &mut StreamTextures, f: &VideoFrame) {
    unsafe {
        let (w, h) = (f.width as i32, f.height as i32);
        let y_len = (f.width * f.height) as usize;
        let realloc = st.size != (f.width, f.height);
        gl.active_texture(glow::TEXTURE0);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        for (tex, internal, format, tw, th, data) in [
            (st.y, glow::R8, glow::RED, w, h, &f.nv12[..y_len]),
            (st.uv, glow::RG8, glow::RG, w / 2, h / 2, &f.nv12[y_len..]),
        ] {
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            let px = glow::PixelUnpackData::Slice(Some(data));
            if realloc {
                gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, tw, th, 0, format, glow::UNSIGNED_BYTE, px);
            } else {
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, tw, th, format, glow::UNSIGNED_BYTE, px);
            }
        }
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
        if realloc {
            st.filled = 0;
        }
        st.size = (f.width, f.height);
        st.seq = f.seq;
    }
}

impl Pace {
    /// A picture arrived at `at`.
    fn arrived(pace: &mut Option<Pace>, at: Instant) {
        match pace {
            Some(p) => {
                let expected = p.due + Duration::from_secs_f32(p.period);
                let gap = at.saturating_duration_since(p.due);
                let off = at.saturating_duration_since(expected).as_secs_f32() - expected.saturating_duration_since(at).as_secs_f32();
                if gap > PAUSE || off.abs() > p.period.max(0.004) * 1.5 {
                    // After a pause, or far off: start over from here.
                    if gap <= PAUSE {
                        p.period += (gap.as_secs_f32() - p.period) * 0.3;
                    }
                    p.due = at;
                } else {
                    p.period = (p.period + off * 0.05).clamp(0.002, PAUSE.as_secs_f32());
                    let nudge = p.period + off * 0.15;
                    p.due += Duration::from_secs_f32(nudge.max(0.0));
                }
                p.draws_per_picture += (p.draws as f32 - p.draws_per_picture) * 0.1;
                p.draws = 0;
            }
            None => *pace = Some(Pace { due: at, period: 1.0 / 60.0, draws: 0, draws_per_picture: 2.0 }),
        }
    }

    /// How far to be from the older picture (0) to the newest (1).
    fn at(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.due).as_secs_f32() / self.period).clamp(0.0, 1.0)
    }
}

impl Gl {
    /// Run `program` over all of `to` (None: the window, at `viewport`).
    unsafe fn draw(&self, gl: &glow::Context, program: glow::Program, textures: &[glow::Texture], to: &Target, set: &[(&str, &[f32])]) {
        unsafe {
            gl.use_program(Some(program));
            gl.bind_vertex_array(Some(self.vao));
            for (i, t) in textures.iter().enumerate().rev() {
                gl.active_texture(glow::TEXTURE0 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(*t));
            }
            for (name, v) in set {
                let at = gl.get_uniform_location(program, name);
                match v {
                    [a] => gl.uniform_1_f32(at.as_ref(), *a),
                    [a, b] => gl.uniform_2_f32(at.as_ref(), *a, *b),
                    [a, b, c, d] => gl.uniform_4_f32(at.as_ref(), *a, *b, *c, *d),
                    _ => {}
                }
            }
            let flip = gl.get_uniform_location(program, "u_flip");
            match to {
                Target::Canvas(c) => {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(c.fbo));
                    gl.viewport(0, 0, c.size.0, c.size.1);
                    gl.disable(glow::SCISSOR_TEST);
                    gl.uniform_1_f32(flip.as_ref(), 1.0);
                }
                Target::Window { fbo, viewport } => {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, *fbo);
                    gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
                    gl.enable(glow::SCISSOR_TEST);
                    gl.uniform_1_f32(flip.as_ref(), -1.0);
                }
            }
            gl.disable(glow::BLEND);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }

    /// The uploaded picture in colour, next to the one before it.
    unsafe fn to_colour(&self, gl: &glow::Context, st: &mut StreamTextures) -> Result<(), String> {
        unsafe {
            let size = (st.size.0 as i32, st.size.1 as i32);
            st.newest = 1 - st.newest;
            let c = Canvas::ensure(gl, &mut st.colour[st.newest], size)?;
            self.draw(gl, self.p.convert, &[st.y, st.uv], &Target::Canvas(c), &[("u_part", &[0.0, 0.0, 1.0, 1.0])]);
            // Smaller and smaller copies, for finding motion.
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(c.tex));
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_NEAREST as i32);
            st.filled = (st.filled + 1).min(2);
            Ok(())
        }
    }

    /// Find what moved between the two pictures.
    unsafe fn find_motion(&self, gl: &glow::Context, st: &mut StreamTextures, tune: &Tune) -> Result<(), String> {
        unsafe {
            let finest = (tune.blocks as i32).min(COARSEST - 1);
            let (w, h) = (st.size.0 as i32, st.size.1 as i32);
            let grid = |level: i32| {
                let block = 4 << level;
                ((w + block - 1) / block, (h + block - 1) / block)
            };
            if st.motion.first().is_none_or(|c| c.size != grid(COARSEST)) || st.motion.last().is_none_or(|c| c.size != grid(finest)) || st.motion.len() != (COARSEST - finest + 1) as usize {
                for c in st.motion.drain(..) {
                    c.delete(gl);
                }
                for level in (finest..=COARSEST).rev() {
                    st.motion.push(Canvas::new(gl, grid(level), true)?);
                }
            }
            let (Some(new), Some(old)) = (&st.colour[st.newest], &st.colour[1 - st.newest]) else { return Err("no pictures".into()) };
            for (i, level) in (finest..=COARSEST).rev().enumerate() {
                let coarse = st.motion[i.saturating_sub(1)].tex;
                // Never read what's being drawn: the first step has nothing coarser to look at.
                let coarse = if i == 0 { old.tex } else { coarse };
                self.draw(
                    gl,
                    self.p.motion,
                    &[old.tex, new.tex, coarse],
                    &Target::Canvas(&st.motion[i]),
                    &[("u_size", &[w as f32, h as f32]), ("u_level", &[level as f32]), ("u_first", &[if i == 0 { 1.0 } else { 0.0 }])],
                );
            }
            st.motion_for = st.seq;
            Ok(())
        }
    }

    /// The picture at `t` between the last two, as a texture.
    unsafe fn between(&self, gl: &glow::Context, st: &mut StreamTextures, t: f32, tune: &Tune) -> Result<glow::Texture, String> {
        unsafe {
            if let (Some(is), Some(c)) = (st.between_is, &st.between) {
                if is == (st.seq, t, *tune) {
                    return Ok(c.tex);
                }
            }
            let other_blocks = st.between_is.is_some_and(|b| b.2.blocks != tune.blocks);
            if st.motion_for != st.seq || st.motion.is_empty() || other_blocks {
                self.find_motion(gl, st, tune)?;
            }
            let size = (st.size.0 as i32, st.size.1 as i32);
            let to = Canvas::ensure(gl, &mut st.between, size)?;
            let (Some(new), Some(old)) = (&st.colour[st.newest], &st.colour[1 - st.newest]) else { return Err("no pictures".into()) };
            self.draw(
                gl,
                self.p.between,
                &[old.tex, new.tex, st.motion.last().unwrap().tex],
                &Target::Canvas(to),
                &[("u_size", &[size.0 as f32, size.1 as f32]), ("u_t", &[t]), ("u_mix", &[4f32.powf(tune.blend * 2.0 - 1.0)]), ("u_still", &[tune.keep_still as u8 as f32])],
            );
            st.between_is = Some((st.seq, t, *tune));
            Ok(to.tex)
        }
    }

    /// Draw `tex` (a picture of the stream's size) to `to`, upscaled and sharpened. `shown`: how
    /// big it is there.
    unsafe fn upscale(&self, gl: &glow::Context, st: &mut StreamTextures, tex: glow::Texture, part: [f32; 4], shown: (i32, i32), tune: &Tune, to: &Target) -> Result<(), String> {
        unsafe {
            let out = upscaled(st.size, part, shown, tune);
            let large = Canvas::ensure(gl, &mut st.large, out)?;
            let size = [st.size.0 as f32, st.size.1 as f32];
            // Shown smaller than it is: nothing to upscale, only sharpen.
            let grows = out.0 as f32 > size[0] * part[2] * 1.02;
            let p = if grows { self.p.easu } else { self.p.copy };
            self.draw(gl, p, &[tex], &Target::Canvas(large), &[("u_part", &part), ("u_size", &size)]);
            let set: &[(&str, &[f32])] = &[("u_size", &[out.0 as f32, out.1 as f32]), ("u_sharp", &[tune.sharpness])];
            if out == shown {
                self.draw(gl, self.p.rcas, &[large.tex], to, set);
            } else {
                let sharp = Canvas::ensure(gl, &mut st.sharp, out)?;
                self.draw(gl, self.p.rcas, &[large.tex], &Target::Canvas(sharp), set);
                self.draw(gl, self.p.copy, &[sharp.tex], to, &[("u_part", &[0.0, 0.0, 1.0, 1.0])]);
            }
            Ok(())
        }
    }
}

/// How big a stream is made before it's shown at `shown`. With a size of one's own never more than
/// twice that (nobody could see it); never smaller than what's received, unless it's shown so.
pub(super) fn upscaled(size: (u32, u32), part: [f32; 4], shown: (i32, i32), tune: &Tune) -> (i32, i32) {
    if shown.0 <= 0 || shown.1 <= 0 {
        return shown;
    }
    let received = size.0 as f32 * part[2] / shown.0 as f32;
    let k = match crate::settings::QUALITIES.get(tune.quality as usize) {
        Some((_, k)) => k.max(received).min(1.0),
        None => (received * tune.scale).min(2.0).min(8192.0 / shown.0.max(shown.1) as f32),
    };
    ((shown.0 as f32 * k).round().max(1.0) as i32, (shown.1 as f32 * k).round().max(1.0) as i32)
}

/// Where between two pictures to be when each real one becomes `times` pictures (0: anywhere).
fn step(t: f32, times: u8) -> f32 {
    match times {
        0 => t,
        n => (t * n as f32 + 0.02).floor().min(n as f32) / n as f32,
    }
}

enum Target<'a> {
    Canvas(&'a Canvas),
    Window { fbo: Option<glow::Framebuffer>, viewport: [i32; 4] },
}

impl StreamTextures {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            Ok(StreamTextures {
                y: new_texture(gl)?,
                uv: new_texture(gl)?,
                size: (0, 0),
                seq: 0,
                used: Instant::now(),
                colour: [None, None],
                newest: 0,
                filled: 0,
                motion: Vec::new(),
                motion_for: 0,
                between: None,
                between_is: None,
                large: None,
                sharp: None,
                pace: None,
                at: None,
            })
        }
    }

    unsafe fn delete(&mut self, gl: &glow::Context) {
        unsafe {
            gl.delete_texture(self.y);
            gl.delete_texture(self.uv);
            self.delete_extras(gl);
        }
    }

    /// Everything only "sharpen" and "smooth motion" need.
    unsafe fn delete_extras(&mut self, gl: &glow::Context) {
        unsafe {
            let [a, b] = &mut self.colour;
            for c in [a.take(), b.take(), self.between.take(), self.large.take(), self.sharp.take()].into_iter().flatten().chain(self.motion.drain(..)) {
                c.delete(gl);
            }
            self.filled = 0;
            self.between_is = None;
            self.pace = None;
        }
    }
}

/// What a stream's picture is known by here: its place in memory (numbers of people can repeat
/// between servers).
fn key(frame: &Arc<Mutex<VideoFrame>>) -> usize {
    Arc::as_ptr(frame) as *const () as usize
}

impl VideoRenderer {
    /// Pictures shown per second when smooth motion is adding some.
    pub fn smoothed(&self, frame: &Arc<Mutex<VideoFrame>>) -> Option<f32> {
        self.shown.lock().unwrap().get(&key(frame)).filter(|s| s.per_second > 0.0 && s.since.elapsed() < Duration::from_secs(3)).map(|s| s.per_second)
    }

    /// Draw the latest picture of a stream into `rect` (already fitted to the shape of the part
    /// shown). The upload happens only when a new picture has arrived since the last draw. With
    /// `smooth`, the window must keep repainting.
    pub fn paint(&self, painter: &Painter, rect: Rect, look: Look, place: Place, frame: Arc<Mutex<VideoFrame>>) {
        let cell = self.gl.clone();
        let shown = self.shown.clone();
        let id = (key(&frame), place);
        let cb = egui_glow::CallbackFn::new(move |info, p: &egui_glow::Painter| {
            let gl = p.gl();
            let mut guard = cell.lock().unwrap();
            if guard.is_none() {
                let version = egui_glow::ShaderVersion::get(gl);
                let made = if version.is_new_shader_interface() {
                    unsafe { compile(gl, version.version_declaration()) }
                } else {
                    Err("this graphics driver only offers OpenGL 2".to_string())
                };
                if let Err(e) = &made {
                    crate::settings::log_line(&format!("video shader failed: {e}"));
                }
                *guard = Some(made);
            }
            let Some(Ok(g)) = guard.as_mut() else { return };
            let vp = info.viewport_in_pixels();
            let viewport = [vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px];
            unsafe {
                // Give back textures of streams nobody draws any more.
                g.streams.retain(|_, st| {
                    let keep = st.used.elapsed() < IDLE_TEXTURES;
                    if !keep {
                        st.delete(gl);
                    }
                    keep
                });
                let mut st = match g.streams.remove(&id) {
                    Some(st) => st,
                    None => match StreamTextures::new(gl) {
                        Ok(st) => st,
                        Err(_) => return,
                    },
                };
                st.used = Instant::now();
                let window = Target::Window { fbo: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING), viewport };
                let drew = g.show(gl, &mut st, &frame, look, &window);
                if let Ok((made, new)) = drew {
                    let mut shown = shown.lock().unwrap();
                    if made {
                        let s = shown.entry(id.0).or_insert_with(|| Shown { since: Instant::now(), count: 0, per_second: 0.0 });
                        s.count += new as u32;
                        let secs = s.since.elapsed().as_secs_f32();
                        if secs >= 1.0 {
                            *s = Shown { since: Instant::now(), count: 0, per_second: s.count as f32 / secs };
                        }
                    } else if place != Place::Call {
                        shown.remove(&id.0);
                    }
                }
                if let Err(e) = drew {
                    crate::settings::log_line(&format!("video: {e}"));
                }
                if debug() && st.seq % 120 == 1 {
                    crate::settings::log_line(&format!("video debug: seq {} size {:?} gl error {:#x} version {:?}", st.seq, st.size, gl.get_error(), egui_glow::ShaderVersion::get(gl)));
                }
                g.streams.insert(id, st);
                // As egui had it.
                if let Target::Window { fbo, .. } = &window {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, *fbo);
                }
                gl.enable(glow::SCISSOR_TEST);
                gl.enable(glow::BLEND);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_vertex_array(None);
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }
}

impl Gl {
    /// Returns whether frame generation is adding pictures, and whether this one is another than
    /// the last.
    unsafe fn show(&mut self, gl: &glow::Context, st: &mut StreamTextures, frame: &Mutex<VideoFrame>, look: Look, window: &Target) -> Result<(bool, bool), String> {
        unsafe {
            let tune = &look.tune;
            let smooth = tune.frames && !self.no_motion;
            let mut fresh = false;
            {
                let f = frame.lock().unwrap();
                if f.seq != 0 && f.seq != st.seq && f.nv12.len() == nv12_size(f.width, f.height) {
                    upload(gl, st, &f);
                    crate::media::trace('p', f.seq);
                    fresh = true;
                    if smooth {
                        Pace::arrived(&mut st.pace, f.arrived().unwrap_or_else(Instant::now));
                    }
                }
            }
            if st.seq == 0 {
                return Ok((false, false));
            }
            if !tune.upscale && !smooth {
                st.delete_extras(gl);
                self.draw(gl, self.p.convert, &[st.y, st.uv], window, &[("u_part", &look.part)]);
                return Ok((false, fresh));
            }
            if !smooth {
                st.pace = None;
            }
            if fresh || st.filled == 0 {
                self.to_colour(gl, st)?;
            }
            let newest = |st: &StreamTextures| st.colour[st.newest].as_ref().map(|c| c.tex).ok_or("no picture".to_string());
            let mut tex = newest(st)?;
            let (mut made, mut new) = (false, fresh);
            if let Some(p) = &mut st.pace {
                p.draws += 1;
                // Only when the screen updates more often than the stream: otherwise there's no
                // room for more pictures, and waiting for the next one would only add delay.
                if p.draws_per_picture > 1.35 && st.filled == 2 {
                    let t = step(p.at(Instant::now()), tune.times);
                    made = true;
                    new = st.at != Some((st.seq, t));
                    st.at = Some((st.seq, t));
                    if t < 0.98 {
                        match self.between(gl, st, t, tune) {
                            Ok(b) => tex = b,
                            Err(e) => {
                                self.no_motion = true;
                                return Err(e);
                            }
                        }
                    }
                }
            }
            match window {
                Target::Window { viewport, .. } if tune.upscale && viewport[2] > 0 && viewport[3] > 0 => {
                    self.upscale(gl, st, tex, look.part, (viewport[2], viewport[3]), tune, window)?
                }
                _ => self.draw(gl, self.p.copy, &[tex], window, &[("u_part", &look.part)]),
            }
            Ok((made, new))
        }
    }
}

// ---------------------------------------------------------------- checking the results

/// `hearth --picture-check FILE WIDTH HEIGHT OUT`: FILE holds NV12 pictures one after another. Every
/// second one is left out and made again from its neighbours, then compared with the real one
/// (and with just repeating or mixing the neighbours). Also upscales the first picture from half
/// its size. Prints the scores (PSNR in dB, higher is closer) and saves example pictures.
pub fn check(gl: &glow::Context, header: &str, file: &str, (w, h): (u32, u32), out: &str) -> Result<String, String> {
    use crate::media::VideoFrame;
    let data = std::fs::read(file).map_err(|e| e.to_string())?;
    let n = nv12_size(w, h);
    let pics: Vec<&[u8]> = data.chunks_exact(n).collect();
    let make = |i: usize| VideoFrame::still(pics[i].to_vec(), w, h, i as u64 + 1);
    let score = |a: &[u8], b: &[u8]| {
        let e: f64 = a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, (a, b))| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / (a.len() as f64 * 0.75);
        10.0 * (255.0 * 255.0 / e.max(1e-6)).log10()
    };
    let save = |name: &str, px: &[u8], w: u32, h: u32| image::RgbaImage::from_raw(w, h, px.to_vec()).map(|i| i.save(format!("{out}-{name}.png")));
    let mut text = String::new();
    unsafe {
        let g = compile(gl, header)?;
        let read = |c: &Canvas| {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(c.fbo));
            let mut px = vec![0u8; (c.size.0 * c.size.1 * 4) as usize];
            gl.read_pixels(0, 0, c.size.0, c.size.1, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
            px
        };
        let mut st = StreamTextures::new(gl)?;
        let mut sums = [0.0f64; 3];
        let mut count = 0;
        let mut spent = Duration::ZERO;
        for i in (0..pics.len().saturating_sub(2)).step_by(2) {
            upload(gl, &mut st, &make(i + 1));
            g.to_colour(gl, &mut st)?;
            let real = read(st.colour[st.newest].as_ref().unwrap());
            upload(gl, &mut st, &make(i));
            g.to_colour(gl, &mut st)?;
            let a = read(st.colour[st.newest].as_ref().unwrap());
            upload(gl, &mut st, &make(i + 2));
            g.to_colour(gl, &mut st)?;
            let b = read(st.colour[st.newest].as_ref().unwrap());
            gl.finish();
            let t = Instant::now();
            g.between(gl, &mut st, 0.5, &Tune::default())?;
            gl.finish();
            spent += t.elapsed();
            let ours = read(st.between.as_ref().unwrap());
            let mix: Vec<u8> = a.iter().zip(&b).map(|(a, b)| ((*a as u16 + *b as u16 + 1) / 2) as u8).collect();
            for (s, x) in sums.iter_mut().zip([&ours, &a, &mix]) {
                *s += score(x, &real);
            }
            count += 1;
            if i == 0 {
                save("real", &real, w, h);
                save("made", &ours, w, h);
                save("mixed", &mix, w, h);
            }
        }
        let c = count.max(1) as f64;
        text += &format!("in-between pictures ({count}): made {:.2} dB, repeated {:.2} dB, mixed {:.2} dB, {:.2} ms each\n", sums[0] / c, sums[1] / c, sums[2] / c, spent.as_secs_f64() * 1000.0 / c);
        // Upscaling: shrink the first picture to half, then bring it back.
        upload(gl, &mut st, &make(0));
        g.to_colour(gl, &mut st)?;
        let full = read(st.colour[st.newest].as_ref().unwrap());
        let half = Canvas::new(gl, (w as i32 / 2, h as i32 / 2), false)?;
        g.draw(gl, g.p.copy, &[st.colour[st.newest].as_ref().unwrap().tex], &Target::Canvas(&half), &[("u_part", &[0.0, 0.0, 1.0, 1.0])]);
        let (plain, sharp) = (Canvas::new(gl, (w as i32, h as i32), false)?, Canvas::new(gl, (w as i32, h as i32), false)?);
        g.draw(gl, g.p.copy, &[half.tex], &Target::Canvas(&plain), &[("u_part", &[0.0, 0.0, 1.0, 1.0])]);
        let mut small = StreamTextures::new(gl)?;
        small.size = (w / 2, h / 2);
        gl.finish();
        let t = Instant::now();
        g.upscale(gl, &mut small, half.tex, [0.0, 0.0, 1.0, 1.0], (w as i32, h as i32), &Tune::default(), &Target::Canvas(&sharp))?;
        gl.finish();
        let took = t.elapsed();
        let (plain, sharp) = (read(&plain), read(&sharp));
        text += &format!("upscaled 2x: ours {:.2} dB, plain {:.2} dB, {:.2} ms\n", score(&sharp, &full), score(&plain, &full), took.as_secs_f64() * 1000.0);
        // Each level, and what it costs on a 4K screen.
        for (quality, (name, _)) in crate::settings::QUALITIES.iter().enumerate() {
            let tune = Tune { quality: quality as u8, ..Tune::default() };
            let whole = [0.0, 0.0, 1.0, 1.0];
            let one = Canvas::new(gl, (w as i32, h as i32), false)?;
            g.upscale(gl, &mut small, half.tex, whole, (w as i32, h as i32), &tune, &Target::Canvas(&one))?;
            let px = read(&one);
            one.delete(gl);
            let big = Canvas::new(gl, (3840, 2160), false)?;
            let mut start = Instant::now();
            for i in 0..21 {
                g.upscale(gl, &mut small, half.tex, whole, (3840, 2160), &tune, &Target::Canvas(&big))?;
                gl.finish();
                if i == 0 {
                    start = Instant::now();
                }
            }
            let took = start.elapsed().as_secs_f64() * 1000.0 / 20.0;
            big.delete(gl);
            text += &format!("{name}: {:.2} dB, {took:.2} ms at 4K\n", score(&px, &full));
            save(name, &px, w, h);
        }
        save("full", &full, w, h);
        save("plain", &plain, w, h);
        save("sharp", &sharp, w, h);
        text += &format!("gl error {:#x}", gl.get_error());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upscaling_and_multipliers_do_what_they_say() {
        let whole = [0.0, 0.0, 1.0, 1.0];
        let fit = Tune::default();
        assert_eq!(upscaled((1280, 720), whole, (1920, 1080), &fit), (1920, 1080));
        let level = |quality| Tune { quality, ..fit };
        assert_eq!(upscaled((1280, 720), whole, (3840, 2160), &level(0)), (2304, 1296));
        assert_eq!(upscaled((1280, 720), whole, (3840, 2160), &level(1)), (3072, 1728));
        // Never below what's received, nor above what's shown.
        assert_eq!(upscaled((1920, 1080), whole, (2560, 1440), &level(0)), (1920, 1080));
        assert_eq!(upscaled((3840, 2160), whole, (960, 540), &level(0)), (960, 540));
        let by = |scale| Tune { quality: crate::settings::OWN_SIZE, scale, ..fit };
        assert_eq!(upscaled((1280, 720), whole, (1920, 1080), &by(2.0)), (2560, 1440));
        assert_eq!(upscaled((1280, 720), whole, (1920, 1080), &by(1.0)), (1280, 720));
        // Not more than twice what's shown, and zoomed in counts only the part that's shown.
        assert_eq!(upscaled((3840, 2160), whole, (960, 540), &by(4.0)), (1920, 1080));
        assert_eq!(upscaled((1280, 720), [0.2, 0.2, 0.5, 0.5], (1920, 1080), &by(3.0)), (1920, 1080));
        // Three pictures for each real one: that one and two made ones.
        let mut seen: Vec<f32> = (0..100).map(|i| step(i as f32 / 100.0, 3)).collect();
        seen.dedup();
        assert_eq!(seen, [0.0, 1.0 / 3.0, 2.0 / 3.0]);
        assert_eq!((step(1.0, 3), step(0.4321, 0)), (1.0, 0.4321));
    }

    #[test]
    fn uneven_arrivals_are_evened_out() {
        let t0 = Instant::now();
        let ms = |m: f32| Duration::from_secs_f32(m / 1000.0);
        let mut p = None;
        // 30 pictures a second, each up to 6 ms late.
        let mut last = t0;
        for i in 0..200u32 {
            let late = [0.0, 6.0, 2.0, 5.0, 1.0][i as usize % 5];
            Pace::arrived(&mut p, t0 + ms(1000.0 / 30.0) * i + ms(late));
            let due = p.as_ref().unwrap().due;
            if i > 150 {
                let step = due.duration_since(last).as_secs_f32() * 1000.0;
                assert!((step - 33.3).abs() < 1.6, "step {step}");
            }
            last = due;
        }
        assert!((p.as_ref().unwrap().period - 1.0 / 30.0).abs() < 0.0008);
        // A still screen, then motion again: starts from the new picture, at the same pace.
        let later = last + Duration::from_secs(3);
        Pace::arrived(&mut p, later);
        let q = p.as_ref().unwrap();
        assert_eq!(q.due, later);
        assert!((q.period - 1.0 / 30.0).abs() < 0.0008);
        assert_eq!(q.at(later), 0.0);
        assert!((q.at(later + ms(16.7)) - 0.5).abs() < 0.03);
        assert_eq!(q.at(later + ms(60.0)), 1.0);
    }
}
