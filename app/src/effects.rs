//! What happens to the camera's pictures before anyone sees them: another background, colours,
//! and things on your face. All of it on this computer (the two networks are in `net`).

use crate::camera::{Background, CameraSettings, Prop, Spot};
use crate::net::{self, Found, Net, FACE, PERSON};
use std::collections::HashMap;

/// Pictures in which the face may be missing before what it wears goes too.
const PATIENCE: u32 = 12;

#[derive(Default)]
pub struct Effects {
    person: Option<Net>,
    face: Option<Net>,
    /// How much each place is a person, calmed over time.
    mask: Vec<f32>,
    /// The face, in pixels of the picture.
    found: Option<Found>,
    missed: u32,
    tries: usize,
    props: HashMap<String, Option<Sprite>>,
    fonts: Option<egui::Context>,
    /// The picture behind you, at the size of the camera's.
    behind: Option<(String, usize, usize, Vec<u8>)>,
}

/// A picture with see-through parts, trimmed to what's visible.
struct Sprite {
    width: usize,
    height: usize,
    /// Red, green, blue (already multiplied by it) and how solid.
    rgba: Vec<u8>,
}

type Point = [f32; 2];

fn dist(a: Point, b: Point) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn mid(a: Point, b: Point, t: f32) -> Point {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

impl Effects {
    /// Change a picture (rows of red, green, blue). Says whether a face was found, if it mattered.
    pub fn apply(&mut self, rgb: &mut [u8], w: usize, h: usize, s: &CameraSettings) -> Option<bool> {
        let needs_face = s.eyes > 0.0 || s.round != 0.0 || s.pixels > 0.0 || !s.props.is_empty();
        if needs_face {
            self.find_face(rgb, w, h);
        } else {
            self.found = None;
        }
        let swap = match s.background {
            Background::Real => false,
            Background::Blur => s.blur > 0.0,
            Background::Color => true,
            Background::Picture => s.picture.is_some(),
        };
        if swap {
            self.find_person(rgb, w, h);
        } else {
            self.mask.clear();
        }
        if let Some(f) = self.found {
            if s.eyes > 0.0 {
                let r = dist(f.points[0], f.points[1]) * 0.62;
                for eye in [f.points[0], f.points[1]] {
                    bulge(rgb, w, h, eye, r, s.eyes * 0.45);
                }
            }
            if s.round != 0.0 {
                bulge(rgb, w, h, mid(f.center, f.points[2], 0.5), f.size[0] * 1.05, s.round * 0.5);
            }
            if s.pixels > 0.0 {
                pixelate(rgb, w, h, &f, s.pixels);
            }
        }
        colors(rgb, s);
        if swap {
            self.swap_background(rgb, w, h, s);
        }
        if let Some(f) = self.found {
            for p in &s.props {
                self.wear(rgb, w, h, &f, p);
            }
        }
        needs_face.then_some(self.found.is_some())
    }

    // ------------------------------------------------------------ finding

    fn find_face(&mut self, rgb: &[u8], w: usize, h: usize) {
        if self.face.is_none() {
            self.face = net::face();
        }
        let Some(net) = self.face.as_mut() else { return };
        let (fw, fh) = (w as f32, h as f32);
        // Close around where it was; otherwise everywhere, then parts of the picture (for faces
        // further away), one per picture.
        let places = [
            (fw / 2.0, fh / 2.0, fw.max(fh)),
            (fw / 2.0, fh / 2.0, fh * 0.8),
            (fw * 0.25, fh / 2.0, fh * 0.8),
            (fw * 0.75, fh / 2.0, fh * 0.8),
        ];
        let (x, y, side) = match self.found.filter(|_| self.missed == 0) {
            Some(f) => (f.center[0], f.center[1], f.size[0].max(f.size[1]) * 2.4),
            None => {
                self.tries += 1;
                places[self.tries % places.len()]
            }
        };
        let (x0, y0, step) = (x - side / 2.0, y - side / 2.0, side / FACE as f32);
        for (i, out) in net.input().chunks_exact_mut(3).enumerate() {
            let c = average(rgb, w, h, x0 + (i % FACE) as f32 * step, y0 + (i / FACE) as f32 * step, step);
            for (o, c) in out.iter_mut().zip(c) {
                *o = c / 127.5 - 1.0;
            }
        }
        net.run();
        match net::best_face(net) {
            Some(mut f) => {
                let place = |p: Point| [x0 + p[0] * side, y0 + p[1] * side];
                f.center = place(f.center);
                f.points = f.points.map(place);
                f.size = f.size.map(|v| v * side);
                // Calm while it's still, quick when it moves.
                if let Some(old) = self.found {
                    let moved = dist(old.center, f.center) / f.size[0].max(1.0);
                    let k = (0.3 + moved * 6.0).min(1.0);
                    f.center = mid(old.center, f.center, k);
                    f.size = mid(old.size, f.size, k);
                    for (p, o) in f.points.iter_mut().zip(old.points) {
                        *p = mid(o, *p, k);
                    }
                }
                (self.found, self.missed) = (Some(f), 0);
            }
            None => {
                self.missed += 1;
                if self.missed > PATIENCE {
                    self.found = None;
                }
            }
        }
    }

    fn find_person(&mut self, rgb: &[u8], w: usize, h: usize) {
        if self.person.is_none() {
            self.person = net::person();
        }
        let Some(net) = self.person.as_mut() else { return };
        let (mw, mh) = PERSON;
        let (sx, sy) = (w as f32 / mw as f32, h as f32 / mh as f32);
        for (i, out) in net.input().chunks_exact_mut(3).enumerate() {
            let c = average(rgb, w, h, (i % mw) as f32 * sx, (i / mw) as f32 * sy, sx.max(sy));
            for (o, c) in out.iter_mut().zip(c) {
                *o = c / 255.0;
            }
        }
        net.run();
        let new = net.output(0);
        if self.mask.len() != new.len() {
            self.mask = new.to_vec();
        }
        for (m, n) in self.mask.iter_mut().zip(new) {
            // Small changes slowly (they'd flicker), large ones at once.
            let d = n - *m;
            *m += d * (0.35 + d.abs()).min(1.0);
        }
    }

    // ------------------------------------------------------------ changing

    fn swap_background(&mut self, rgb: &mut [u8], w: usize, h: usize, s: &CameraSettings) {
        if self.mask.is_empty() {
            return;
        }
        let (mw, mh) = PERSON;
        let blurred = (s.background == Background::Blur).then(|| Blurred::new(rgb, w, h, &self.mask, s.blur));
        if s.background == Background::Picture {
            let id = s.picture.clone().unwrap_or_default();
            if self.behind.as_ref().is_none_or(|b| (&b.0, b.1, b.2) != (&id, w, h)) {
                self.behind = Some((id.clone(), w, h, fill(&id, w, h, s.color)));
            }
        }
        let behind = self.behind.as_ref();
        let wide = 0.08 + s.edge.clamp(0.0, 1.0) * 0.8;
        // Which two places of the mask each column lies between.
        let cols: Vec<(usize, usize, f32)> = (0..w).map(|x| between(x, w, mw)).collect();
        let mask = &self.mask;
        let paint = |first: usize, part: &mut [u8]| {
        let mut row = vec![0f32; w];
        for (y, line) in part.chunks_exact_mut(w * 3).enumerate().map(|(i, l)| (first + i, l)) {
            let (y0, y1, fy) = between(y, h, mh);
            for (a, (x0, x1, fx)) in row.iter_mut().zip(&cols) {
                let m = |y: usize| mask[y * mw + x0] * (1.0 - fx) + mask[y * mw + x1] * fx;
                let v = m(y0) * (1.0 - fy) + m(y1) * fy;
                let t = ((v - 0.5) / wide + 0.5).clamp(0.0, 1.0);
                *a = t * t * (3.0 - 2.0 * t);
            }
            for (x, (px, a)) in line.chunks_exact_mut(3).zip(&row).enumerate() {
                if *a >= 1.0 {
                    continue;
                }
                let b = match (&blurred, s.background, behind) {
                    (Some(b), ..) => b.at(x, y),
                    (_, Background::Picture, Some(p)) => {
                        let i = (y * w + x) * 3;
                        [p.3[i] as f32, p.3[i + 1] as f32, p.3[i + 2] as f32]
                    }
                    _ => s.color.map(|c| c as f32),
                };
                for (p, b) in px.iter_mut().zip(b) {
                    *p = (b + (*p as f32 - b) * a) as u8;
                }
            }
        }
        };
        // On a few cores at once.
        let rows = h.div_ceil(4);
        std::thread::scope(|sc| {
            for (i, part) in rgb.chunks_mut(rows * w * 3).enumerate() {
                let paint = &paint;
                sc.spawn(move || paint(i * rows, part));
            }
        });
    }

    fn wear(&mut self, rgb: &mut [u8], w: usize, h: usize, f: &Found, p: &Prop) {
        if !self.props.contains_key(&p.what) {
            let sprite = match p.what.strip_prefix("pic:") {
                Some(id) => picture(id),
                None => emoji(self.fonts.get_or_insert_with(fonts), &p.what),
            };
            self.props.insert(p.what.clone(), sprite);
        }
        let Some(Some(sp)) = self.props.get(&p.what) else { return };
        let [left, right, nose, mouth, ..] = f.points;
        let eyes = mid(left, right, 0.5);
        // Turned to the side, the eyes come closer together, but the face stays as high.
        let unit = dist(left, right).max(dist(eyes, mouth) * 0.92).max(1.0);
        let angle = (right[1] - left[1]).atan2(right[0] - left[0]);
        let (sin, cos) = angle.sin_cos();
        let along = |p: Point, up: f32| [p[0] + sin * up * unit, p[1] - cos * up * unit];
        let tall = sp.height as f32 / sp.width as f32;
        let (at, wide) = match p.spot {
            Spot::Eyes => (eyes, 2.35),
            // Standing on the head.
            Spot::Head => (along(eyes, 0.7 + 2.5 * tall * p.size / 2.0), 2.5),
            Spot::Nose => (nose, 0.75),
            Spot::Mouth => (mid(nose, mouth, 0.55), 1.4),
            Spot::Face => (along(mid(eyes, mouth, 0.35), 0.0), 3.3),
        };
        let at = along(at, p.up * 2.0);
        stamp(rgb, w, h, sp, at, wide * unit * p.size, (sin, cos));
    }
}

/// The colour around a place: a few pixels spread over `size`, which is much quicker than all of
/// them. Outside the picture: grey.
fn average(rgb: &[u8], w: usize, h: usize, x: f32, y: f32, size: f32) -> [f32; 3] {
    let n = (size.ceil() as usize).clamp(1, 3);
    let mut sum = [0f32; 3];
    for j in 0..n {
        for i in 0..n {
            let at = |v: f32, k: usize| (v + (k as f32 + 0.5) * size / n as f32).floor();
            let (px, py) = (at(x, i), at(y, j));
            if px >= 0.0 && py >= 0.0 && (px as usize) < w && (py as usize) < h {
                let o = (py as usize * w + px as usize) * 3;
                for (s, c) in sum.iter_mut().zip(&rgb[o..o + 3]) {
                    *s += *c as f32;
                }
            } else {
                sum.iter_mut().for_each(|s| *s += 127.0);
            }
        }
    }
    sum.map(|s| s / (n * n) as f32)
}

/// Place `i` of `to` among `from` samples: the two it lies between, and how far.
fn between(i: usize, to: usize, from: usize) -> (usize, usize, f32) {
    let p = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, from as f32 - 1.0);
    let a = p as usize;
    (a, (a + 1).min(from - 1), p - a as f32)
}

/// The picture without the person, small and blurred.
struct Blurred {
    w: usize,
    h: usize,
    px: Vec<[f32; 3]>,
    cols: Vec<(usize, usize, f32)>,
    rows: Vec<(usize, usize, f32)>,
}

impl Blurred {
    fn new(rgb: &[u8], w: usize, h: usize, mask: &[f32], amount: f32) -> Self {
        let (sw, sh) = (w.div_ceil(4), h.div_ceil(4));
        // The person counts for (almost) nothing, or they'd glow into the background.
        let mut px: Vec<[f32; 4]> = (0..sw * sh)
            .map(|i| {
                let (x, y) = (i % sw, i / sw);
                let m = mask[(y * PERSON.1 / sh) * PERSON.0 + x * PERSON.0 / sw];
                let k = (1.0 - m * 1.6).max(0.002);
                let c = average(rgb, w, h, (x * 4) as f32, (y * 4) as f32, 3.0);
                [c[0] * k, c[1] * k, c[2] * k, k]
            })
            .collect();
        let r = (1.0 + amount.clamp(0.0, 1.0) * sh as f32 / 9.0) as usize;
        for _ in 0..3 {
            px = smear(&px, sw, sh, r);
            px = smear(&px, sh, sw, r);
        }
        let px = px.iter().map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]]).collect();
        Blurred { w: sw, h: sh, px, cols: (0..w).map(|x| between(x, w, sw)).collect(), rows: (0..h).map(|y| between(y, h, sh)).collect() }
    }

    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        debug_assert!(self.h > 0);
        let ((x0, x1, fx), (y0, y1, fy)) = (self.cols[x], self.rows[y]);
        let p = |x: usize, y: usize| &self.px[y * self.w + x];
        let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
        std::array::from_fn(|i| {
            let (top, low) = (a[i] + (b[i] - a[i]) * fx, c[i] + (d[i] - c[i]) * fx);
            top + (low - top) * fy
        })
    }
}

/// Average along the rows over `r` to each side, and turn the picture on its side.
fn smear(px: &[[f32; 4]], w: usize, h: usize, r: usize) -> Vec<[f32; 4]> {
    let mut out = vec![[0f32; 4]; px.len()];
    for (y, row) in px.chunks_exact(w).enumerate() {
        let mut sum = [0f32; 4];
        let mut add = |p: &[f32; 4], k: f32| {
            for (s, v) in sum.iter_mut().zip(p) {
                *s += v * k;
            }
            sum
        };
        for p in &row[..r.min(w)] {
            add(p, 1.0);
        }
        for x in 0..w {
            if x + r < w {
                add(&row[x + r], 1.0);
            }
            if x > r {
                add(&row[x - r - 1], -1.0);
            }
            out[x * h + y] = add(&[0.0; 4], 0.0);
        }
    }
    out
}

/// Brightness, contrast, warmth and strength of colours.
fn colors(rgb: &mut [u8], s: &CameraSettings) {
    if s.brightness == 0.0 && s.contrast == 0.0 && s.warmth == 0.0 && s.color_strength == 0.0 {
        return;
    }
    let table = |warm: f32| -> [f32; 256] {
        std::array::from_fn(|i| {
            let v = (i as f32 / 255.0).powf(2f32.powf(-s.brightness));
            let v = (v - 0.5) * 2f32.powf(s.contrast) + 0.5;
            (v * (1.0 + warm) * 255.0).clamp(0.0, 255.0)
        })
    };
    let (r, g, b) = (table(s.warmth * 0.25), table(0.0), table(-s.warmth * 0.25));
    let k = 1.0 + s.color_strength;
    for p in rgb.chunks_exact_mut(3) {
        let c = [r[p[0] as usize], g[p[1] as usize], b[p[2] as usize]];
        let grey = c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11;
        for (p, c) in p.iter_mut().zip(c) {
            *p = (grey + (c - grey) * k) as u8;
        }
    }
}

/// Make what's around `c` larger (or smaller, below 0), fading out towards `r`.
fn bulge(rgb: &mut [u8], w: usize, h: usize, c: Point, r: f32, amount: f32) {
    let (x0, x1) = (((c[0] - r).floor().max(0.0)) as usize, ((c[0] + r).ceil().clamp(0.0, w as f32)) as usize);
    let (y0, y1) = (((c[1] - r).floor().max(0.0)) as usize, ((c[1] + r).ceil().clamp(0.0, h as f32)) as usize);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let from: Vec<u8> = (y0..y1).flat_map(|y| rgb[(y * w + x0) * 3..(y * w + x1) * 3].iter().copied()).collect();
    let (pw, ph) = (x1 - x0, y1 - y0);
    for y in 0..ph {
        for x in 0..pw {
            let (dx, dy) = ((x + x0) as f32 - c[0], (y + y0) as f32 - c[1]);
            let d = (dx * dx + dy * dy) / (r * r);
            if d >= 1.0 {
                continue;
            }
            let k = 1.0 - amount * (1.0 - d) * (1.0 - d);
            let sx = (c[0] + dx * k - x0 as f32).clamp(0.0, pw as f32 - 1.001);
            let sy = (c[1] + dy * k - y0 as f32).clamp(0.0, ph as f32 - 1.001);
            let (ix, iy, fx, fy) = (sx as usize, sy as usize, sx.fract(), sy.fract());
            let (nx, ny) = ((ix + 1).min(pw - 1), (iy + 1).min(ph - 1));
            let o = ((y + y0) * w + x + x0) * 3;
            for i in 0..3 {
                let p = |x: usize, y: usize| from[(y * pw + x) * 3 + i] as f32;
                let (top, low) = (p(ix, iy) + (p(nx, iy) - p(ix, iy)) * fx, p(ix, ny) + (p(nx, ny) - p(ix, ny)) * fx);
                rgb[o + i] = (top + (low - top) * fy) as u8;
            }
        }
    }
}

/// Big squares over the whole head.
fn pixelate(rgb: &mut [u8], w: usize, h: usize, f: &Found, amount: f32) {
    let (rx, ry) = (f.size[0] * 0.72, f.size[1] * 0.95);
    let c = [f.center[0], f.center[1] - f.size[1] * 0.12];
    let side = (f.size[0] * (0.03 + amount.clamp(0.0, 1.0) * 0.22)).max(2.0) as usize;
    let range = |c: f32, r: f32, n: usize| ((c - r).max(0.0) as usize / side * side, ((c + r).max(0.0) as usize).min(n));
    let ((x0, x1), (y0, y1)) = (range(c[0], rx, w), range(c[1], ry, h));
    for by in (y0..y1).step_by(side) {
        for bx in (x0..x1).step_by(side) {
            let m = side as f32 / 2.0;
            if ((bx as f32 + m - c[0]) / rx).powi(2) + ((by as f32 + m - c[1]) / ry).powi(2) > 1.0 {
                continue;
            }
            let (ex, ey) = ((bx + side).min(w), (by + side).min(h));
            let mut sum = [0u32; 3];
            for y in by..ey {
                for p in rgb[(y * w + bx) * 3..(y * w + ex) * 3].chunks_exact(3) {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += *v as u32;
                    }
                }
            }
            let n = ((ex - bx) * (ey - by)) as u32;
            let c = sum.map(|s| (s / n) as u8);
            for y in by..ey {
                rgb[(y * w + bx) * 3..(y * w + ex) * 3].chunks_exact_mut(3).for_each(|p| p.copy_from_slice(&c));
            }
        }
    }
}

/// Draw something `wide` pixels wide around `at`, turned.
fn stamp(rgb: &mut [u8], w: usize, h: usize, s: &Sprite, at: Point, wide: f32, (sin, cos): (f32, f32)) {
    let k = s.width as f32 / wide.max(1.0);
    let r = wide.hypot(wide * s.height as f32 / s.width as f32) / 2.0 + 1.0;
    let range = |c: f32, n: usize| ((c - r).max(0.0) as usize, ((c + r).max(0.0) as usize + 1).min(n));
    let ((x0, x1), (y0, y1)) = (range(at[0], w), range(at[1], h));
    // Shrunk a lot: average some places in between, or it would sparkle.
    let n = (k.ceil() as usize).clamp(1, 4);
    let (hw, hh) = (s.width as f32 / 2.0, s.height as f32 / 2.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let mut c = [0f32; 4];
            for j in 0..n * n {
                let sub = |v: usize| (v as f32 + 0.5) / n as f32;
                let (dx, dy) = ((x as f32 + sub(j % n) - at[0]) * k, (y as f32 + sub(j / n) - at[1]) * k);
                let (u, v) = (dx * cos + dy * sin + hw - 0.5, dy * cos - dx * sin + hh - 0.5);
                if u <= -1.0 || v <= -1.0 || u >= s.width as f32 || v >= s.height as f32 {
                    continue;
                }
                let (iu, iv) = (u.floor(), v.floor());
                let (fu, fv) = (u - iu, v - iv);
                for (ox, oy, k) in [(0, 0, (1.0 - fu) * (1.0 - fv)), (1, 0, fu * (1.0 - fv)), (0, 1, (1.0 - fu) * fv), (1, 1, fu * fv)] {
                    let (px, py) = (iu as i32 + ox, iv as i32 + oy);
                    if px >= 0 && py >= 0 && (px as usize) < s.width && (py as usize) < s.height {
                        let o = (py as usize * s.width + px as usize) * 4;
                        for (c, v) in c.iter_mut().zip(&s.rgba[o..o + 4]) {
                            *c += *v as f32 * k;
                        }
                    }
                }
            }
            let c = c.map(|v| v / (n * n) as f32);
            if c[3] > 0.0 {
                let o = (y * w + x) * 3;
                for (p, c4) in rgb[o..o + 3].iter_mut().zip(c) {
                    *p = (c4 + *p as f32 * (1.0 - c[3] / 255.0)).min(255.0) as u8;
                }
            }
        }
    }
}

// ---------------------------------------------------------------- pictures

/// A picture of yours, filling the whole background.
fn fill(id: &str, w: usize, h: usize, or: [u8; 3]) -> Vec<u8> {
    let made = crate::pictures::read(id).and_then(|b| image::load_from_memory(&b).ok());
    match made {
        Some(i) => i.resize_to_fill(w as u32, h as u32, image::imageops::FilterType::Triangle).to_rgb8().into_raw(),
        None => or.iter().copied().cycle().take(w * h * 3).collect(),
    }
}

fn picture(id: &str) -> Option<Sprite> {
    let i = image::load_from_memory(&crate::pictures::read(id)?).ok()?;
    let i = if i.width().max(i.height()) > 512 { i.resize(512, 512, image::imageops::FilterType::Triangle) } else { i }.to_rgba8();
    let (w, h) = (i.width() as usize, i.height() as usize);
    let mut rgba = i.into_raw();
    for p in rgba.chunks_exact_mut(4) {
        let a = p[3] as u32;
        p[..3].iter_mut().for_each(|c| *c = (*c as u32 * a / 255) as u8);
    }
    trim(&rgba, w, h)
}

/// Cut off the empty edges.
fn trim(rgba: &[u8], w: usize, h: usize) -> Option<Sprite> {
    let solid = |x: usize, y: usize| rgba[(y * w + x) * 4 + 3] > 12;
    let rows: Vec<usize> = (0..h).filter(|y| (0..w).any(|x| solid(x, *y))).collect();
    let cols: Vec<usize> = (0..w).filter(|x| (0..h).any(|y| solid(*x, y))).collect();
    let (y0, y1, x0, x1) = (*rows.first()?, *rows.last()?, *cols.first()?, *cols.last()?);
    let rgba = (y0..=y1).flat_map(|y| rgba[(y * w + x0) * 4..(y * w + x1 + 1) * 4].iter().copied()).collect();
    Some(Sprite { width: x1 - x0 + 1, height: y1 - y0 + 1, rgba })
}

/// The app's fonts, away from its windows, to draw large emojis with.
fn fonts() -> egui::Context {
    let ctx = egui::Context::default();
    crate::ui::emoji::install_fonts(&ctx, None, 1.0);
    let _ = ctx.run_ui(Default::default(), |_| {});
    ctx
}

fn emoji(ctx: &egui::Context, text: &str) -> Option<Sprite> {
    let color = egui::Color32::WHITE;
    let g = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), crate::ui::emoji::people(200.0), color));
    let atlas = ctx.fonts(|f| f.image());
    let uv = g.rows.first()?.glyphs.iter().map(|g| g.uv_rect).find(|u| !u.is_nothing())?;
    let (x0, y0, x1, y1) = (uv.min[0] as usize, uv.min[1] as usize, uv.max[0] as usize, uv.max[1] as usize);
    let rgba: Vec<u8> = (y0..y1).flat_map(|y| (x0..x1).flat_map(|x| atlas.pixels()[y * atlas.resolution()[0] + x].to_array()).collect::<Vec<_>>()).collect();
    trim(&rgba, x1 - x0, y1 - y0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain picture with a coloured square in the middle.
    fn square(w: usize, h: usize) -> Vec<u8> {
        (0..w * h).flat_map(|i| if (i % w).abs_diff(w / 2) < 20 && (i / w).abs_diff(h / 2) < 20 { [200, 40, 40] } else { [20, 90, 60] }).collect()
    }

    fn found(x: f32, y: f32) -> Found {
        let p = |dx: f32, dy: f32| [x + dx, y + dy];
        Found { score: 1.0, center: p(0.0, 0.0), size: [40.0, 40.0], points: [p(-10.0, -8.0), p(10.0, -8.0), p(0.0, 2.0), p(0.0, 12.0), p(-20.0, -4.0), p(20.0, -4.0)] }
    }

    #[test]
    fn nothing_chosen_changes_nothing() {
        let mut p = square(320, 180);
        assert_eq!(Effects::default().apply(&mut p, 320, 180, &CameraSettings::default()), None);
        assert_eq!(p, square(320, 180));
    }

    #[test]
    fn only_the_background_is_replaced() {
        let (w, h) = (320, 180);
        for background in [Background::Color, Background::Blur] {
            let mut e = Effects { mask: vec![0.0; PERSON.0 * PERSON.1], ..Default::default() };
            // The person is the middle of the picture.
            for (i, m) in e.mask.iter_mut().enumerate() {
                *m = ((i % PERSON.0).abs_diff(PERSON.0 / 2) < 40) as u8 as f32;
            }
            let mut p = square(w, h);
            e.swap_background(&mut p, w, h, &CameraSettings { background, blur: 1.0, color: [1, 2, 250], edge: 0.0, ..Default::default() });
            let at = |x: usize, y: usize| <[u8; 3]>::try_from(&p[(y * w + x) * 3..][..3]).unwrap();
            assert_eq!(at(w / 2, h / 2), [200, 40, 40]);
            let edge = at(5, 5);
            if background == Background::Color {
                assert_eq!(edge, [1, 2, 250]);
            } else {
                // Blurred, and the person doesn't glow into it.
                assert!(edge[0] < 35 && edge[1].abs_diff(90) < 6, "{edge:?}");
            }
        }
    }

    #[test]
    fn effects_stay_inside_the_picture() {
        let (w, h) = (320, 180);
        for (x, y) in [(160.0, 90.0), (0.0, 0.0), (319.0, 179.0), (-60.0, 90.0), (500.0, 400.0)] {
            let mut p = square(w, h);
            let f = found(x, y);
            bulge(&mut p, w, h, f.points[0], 30.0, 0.45);
            bulge(&mut p, w, h, f.center, 40.0, -0.5);
            pixelate(&mut p, w, h, &f, 1.0);
            let s = Sprite { width: 2, height: 1, rgba: vec![255, 255, 255, 255, 0, 0, 0, 255] };
            stamp(&mut p, w, h, &s, f.center, 60.0, (0.3, 0.95));
        }
        let mut p = square(w, h);
        let s = Sprite { width: 2, height: 1, rgba: vec![255, 255, 255, 255, 0, 0, 0, 255] };
        stamp(&mut p, w, h, &s, [160.0, 90.0], 60.0, (0.0, 1.0));
        assert!(p[(90 * w + 145) * 3] > 220 && p[(90 * w + 175) * 3] < 10);
        assert_eq!(p[..30], square(w, h)[..30]);
    }

    #[test]
    fn colors_go_the_right_way() {
        let one = |s: CameraSettings| {
            let mut p = vec![100, 120, 140];
            colors(&mut p, &s);
            p
        };
        let d = CameraSettings::default;
        assert!(one(CameraSettings { brightness: 0.5, ..d() }).iter().zip([100, 120, 140]).all(|(a, b)| *a > b));
        let grey = one(CameraSettings { color_strength: -1.0, ..d() });
        assert!(grey[0] == grey[1] && grey[1] == grey[2]);
        let warm = one(CameraSettings { warmth: 1.0, ..d() });
        assert!(warm[0] > 100 && warm[2] < 140);
    }

    /// HEARTH_LOOK=picture OUT=folder: every effect on a real picture, and how long each takes.
    #[test]
    #[ignore]
    fn look() {
        let (Ok(file), Ok(out)) = (std::env::var("HEARTH_LOOK"), std::env::var("OUT")) else { return };
        let i = image::open(file).unwrap().to_rgb8();
        let (w, h) = (i.width() as usize, i.height() as usize);
        let d = CameraSettings::default;
        let prop = |what: &str, spot| Prop { what: what.into(), spot, ..Default::default() };
        for (name, s) in [
            ("blur", CameraSettings { background: Background::Blur, ..d() }),
            ("color", CameraSettings { background: Background::Color, ..d() }),
            ("props", CameraSettings { props: vec![prop("🕶", Spot::Eyes), prop("🎩", Spot::Head), prop("👄", Spot::Mouth)], ..d() }),
            ("nose", CameraSettings { props: vec![prop("🔴", Spot::Nose), prop("👑", Spot::Head), prop("👓", Spot::Eyes)], ..d() }),
            ("mask", CameraSettings { props: vec![prop("🐶", Spot::Face)], ..d() }),
            ("eyes", CameraSettings { eyes: 1.0, round: 0.6, ..d() }),
            ("pixels", CameraSettings { pixels: 0.4, warmth: 0.5, ..d() }),
        ] {
            let mut e = Effects::default();
            let (mut p, mut face, mut t) = (Vec::new(), None, std::time::Duration::ZERO);
            for n in 0..30 {
                p = i.as_raw().clone();
                let start = std::time::Instant::now();
                face = e.apply(&mut p, w, h, &s);
                if n >= 10 {
                    t += start.elapsed();
                }
            }
            println!("{name}: face {face:?}, {:?} each", t / 20);
            image::RgbImage::from_raw(w as u32, h as u32, p).unwrap().save(format!("{out}/{name}.png")).unwrap();
        }
    }
}
