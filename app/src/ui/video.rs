//! Drawing streams on the graphics card. Decoded pictures arrive as NV12 (a brightness plane and a
//! half-size colour plane); they are uploaded as two small textures and turned into colours by a
//! shader while egui paints, so the processor never converts or copies a picture into RGBA. At 4K
//! that is 12 MB per picture instead of 33 MB, uploaded once instead of copied three times.

use crate::media::{nv12_size, VideoFrame};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use egui::{Painter, Rect};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Textures for one stream, kept on the graphics card between pictures.
struct StreamTextures {
    y: glow::Texture,
    uv: glow::Texture,
    size: (u32, u32),
    seq: u64,
    used: Instant,
}

/// The shader and textures. Made on first use (inside a paint callback, where the GL context is).
struct Gl {
    program: glow::Program,
    vao: glow::VertexArray,
    streams: HashMap<u32, StreamTextures>,
}

#[derive(Clone, Default)]
pub struct VideoRenderer {
    gl: Arc<Mutex<Option<Result<Gl, String>>>>,
}

/// HEARTH_VIDEO_DEBUG: log picture contents and GL state now and then (for checking the renderer).
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HEARTH_VIDEO_DEBUG").is_some())
}

/// Streams not drawn for this long give their textures back.
const IDLE_TEXTURES: Duration = Duration::from_secs(5);

const VERTEX: &str = r#"
const vec2 corners[4] = vec2[4](vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0));
out vec2 v_uv;
void main() {
    vec2 p = corners[gl_VertexID];
    v_uv = vec2((p.x + 1.0) * 0.5, 1.0 - (p.y + 1.0) * 0.5);
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

// BT.709, limited range: what every Hearth encoder is told to produce.
const FRAGMENT: &str = r#"
uniform sampler2D u_y;
uniform sampler2D u_uv;
in vec2 v_uv;
out vec4 out_color;
void main() {
    float y = (texture(u_y, v_uv).r - 16.0 / 255.0) * (255.0 / 219.0);
    vec2 c = (texture(u_uv, v_uv).rg - 128.0 / 255.0) * (255.0 / 224.0);
    vec3 rgb = vec3(y + 1.5748 * c.y, y - 0.1873 * c.x - 0.4681 * c.y, y + 1.8556 * c.x);
    out_color = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

unsafe fn compile(gl: &glow::Context, header: &str) -> Result<Gl, String> {
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, body, extra) in [
            (glow::VERTEX_SHADER, VERTEX, ""),
            (glow::FRAGMENT_SHADER, FRAGMENT, "precision mediump float;\n"),
        ] {
            let sh = gl.create_shader(kind)?;
            gl.shader_source(sh, &format!("{header}\n{extra}{body}"));
            gl.compile_shader(sh);
            if !gl.get_shader_compile_status(sh) {
                return Err(gl.get_shader_info_log(sh));
            }
            gl.attach_shader(program, sh);
            shaders.push(sh);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        for sh in shaders {
            gl.detach_shader(program, sh);
            gl.delete_shader(sh);
        }
        let vao = gl.create_vertex_array()?;
        Ok(Gl { program, vao, streams: HashMap::new() })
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

/// Upload a new picture into the stream's two textures (re-making them when the size changed).
unsafe fn upload(gl: &glow::Context, st: &mut StreamTextures, f: &VideoFrame) {
    unsafe {
        let (w, h) = (f.width as i32, f.height as i32);
        let y_len = (f.width * f.height) as usize;
        let realloc = st.size != (f.width, f.height);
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
        st.size = (f.width, f.height);
        st.seq = f.seq;
    }
}

impl VideoRenderer {
    /// Draw the latest picture of `user`'s stream into `rect` (already fitted to the picture's
    /// shape). The upload happens only when a new picture has arrived since the last draw.
    pub fn paint(&self, painter: &Painter, rect: Rect, user: u32, frame: Arc<Mutex<VideoFrame>>) {
        let cell = self.gl.clone();
        let cb = egui_glow::CallbackFn::new(move |_info, p: &egui_glow::Painter| {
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
            unsafe {
                // Give back textures of streams nobody draws any more.
                g.streams.retain(|_, st| {
                    let keep = st.used.elapsed() < IDLE_TEXTURES;
                    if !keep {
                        gl.delete_texture(st.y);
                        gl.delete_texture(st.uv);
                    }
                    keep
                });
                if !g.streams.contains_key(&user) {
                    let (Ok(y), Ok(uv)) = (new_texture(gl), new_texture(gl)) else { return };
                    g.streams.insert(user, StreamTextures { y, uv, size: (0, 0), seq: 0, used: Instant::now() });
                }
                let st = g.streams.get_mut(&user).unwrap();
                st.used = Instant::now();
                {
                    let f = frame.lock().unwrap();
                    let fresh = f.seq != 0 && f.seq != st.seq && f.nv12.len() == nv12_size(f.width, f.height);
                    if debug() && f.seq % 120 == 2 {
                        let y_len = (f.width * f.height) as usize;
                        let avg = |d: &[u8]| d.iter().step_by(97).map(|&b| b as u64).sum::<u64>() / (d.len() / 97).max(1) as u64;
                        crate::settings::log_line(&format!("video debug: data len {} y avg {} uv avg {}", f.nv12.len(), avg(&f.nv12[..y_len.min(f.nv12.len())]), avg(&f.nv12[y_len.min(f.nv12.len())..])));
                    }
                    if fresh {
                        upload(gl, st, &f);
                    }
                }
                if st.seq == 0 {
                    return;
                }
                gl.use_program(Some(g.program));
                gl.bind_vertex_array(Some(g.vao));
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, Some(st.uv));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(st.y));
                gl.uniform_1_i32(gl.get_uniform_location(g.program, "u_y").as_ref(), 0);
                gl.uniform_1_i32(gl.get_uniform_location(g.program, "u_uv").as_ref(), 1);
                gl.disable(glow::BLEND);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                if debug() && st.seq % 120 == 1 {
                    crate::settings::log_line(&format!("video debug: seq {} size {:?} gl error {:#x} version {:?}", st.seq, st.size, gl.get_error(), egui_glow::ShaderVersion::get(gl)));
                }
                gl.enable(glow::BLEND);
                gl.bind_vertex_array(None);
            }
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }
}
