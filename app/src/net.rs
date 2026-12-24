//! Runs the two small neural networks behind the camera's backgrounds and face effects (both from
//! Google's MediaPipe, Apache License 2.0): one marks which pixels are a person, the other finds a
//! face with its eyes, nose, mouth and ears. Everything happens on this computer.
//!
//! They come as TensorFlow Lite files. This reads those and has the handful of steps these two use;
//! each picture takes a few milliseconds of one processor core.

/// One step: which tensors go in, which comes out.
struct Step {
    kind: Kind,
    inp: Vec<usize>,
    out: usize,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Whether the edges are padded, step down and across, what follows (0 nothing, 1 ReLU, 3 ReLU6).
    Conv(bool, usize, usize, u8),
    Depthwise(bool, usize, usize, u8),
    MaxPool(bool, usize, usize, usize, usize),
    /// Twice as large, with a 2×2 kernel for each pixel.
    Double,
    Add,
    Mul,
    Relu,
    HardSwish,
    Sigmoid,
    /// The average of each channel.
    Mean,
    Resize,
    Pad,
    Copy,
    Join,
}

pub struct Net {
    shapes: Vec<Vec<usize>>,
    values: Vec<Vec<f32>>,
    /// Whole-number tensors (how much to pad).
    whole: Vec<Vec<i32>>,
    steps: Vec<Step>,
    input: usize,
    outputs: Vec<usize>,
}

/// Reading FlatBuffers, the format of these files.
#[derive(Clone, Copy)]
struct Table<'a>(&'a [u8], usize);

impl<'a> Table<'a> {
    fn num<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
        b.get(at..at + N)?.try_into().ok()
    }
    fn u32(b: &[u8], at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(Self::num(b, at)?) as usize)
    }
    fn field(&self, n: usize) -> Option<usize> {
        let v = self.1.checked_add_signed(-(i32::from_le_bytes(Self::num(self.0, self.1)?) as isize))?;
        let size = u16::from_le_bytes(Self::num(self.0, v)?) as usize;
        let at = 4 + 2 * n;
        let o = if at + 2 <= size { u16::from_le_bytes(Self::num(self.0, v + at)?) as usize } else { 0 };
        (o > 0).then(|| self.1 + o)
    }
    fn int(&self, n: usize) -> i32 {
        self.field(n).and_then(|f| Some(i32::from_le_bytes(Self::num(self.0, f)?))).unwrap_or(0)
    }
    fn byte(&self, n: usize) -> u8 {
        self.field(n).and_then(|f| self.0.get(f).copied()).unwrap_or(0)
    }
    fn table(&self, n: usize) -> Option<Table<'a>> {
        let f = self.field(n)?;
        Some(Table(self.0, f + Self::u32(self.0, f)?))
    }
    /// Where a list starts and how long it is.
    fn list(&self, n: usize) -> (usize, usize) {
        let find = || {
            let f = self.field(n)?;
            let v = f + Self::u32(self.0, f)?;
            Some((v + 4, Self::u32(self.0, v)?))
        };
        find().unwrap_or((0, 0))
    }
    fn ints(&self, n: usize) -> Option<Vec<i32>> {
        let (at, len) = self.list(n);
        (0..len).map(|i| Some(i32::from_le_bytes(Self::num(self.0, at + 4 * i)?))).collect()
    }
    fn tables(&self, n: usize) -> Option<Vec<Table<'a>>> {
        let (at, len) = self.list(n);
        (0..len).map(|i| Some(Table(self.0, at + 4 * i + Self::u32(self.0, at + 4 * i)?))).collect()
    }
    fn bytes(&self, n: usize) -> &'a [u8] {
        let (at, len) = self.list(n);
        self.0.get(at..at + len).unwrap_or(&[])
    }
}

fn half(h: u16) -> f32 {
    let (sign, exp, frac) = (if h >> 15 == 1 { -1.0 } else { 1.0 }, (h >> 10 & 31) as i32, (h & 1023) as f32);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::INFINITY,
        e => (1.0 + frac / 1024.0) * 2f32.powi(e - 15),
    }
}

impl Net {
    pub fn read(file: &[u8]) -> Option<Net> {
        let model = Table(file, Table::u32(file, 0)?);
        let codes: Vec<i32> = model.tables(1)?.iter().map(|c| c.int(3).max(c.byte(0) as i32)).collect();
        let graph = *model.tables(2)?.first()?;
        let buffers = model.tables(4)?;
        let (mut shapes, mut values, mut whole) = (Vec::new(), Vec::new(), Vec::new());
        for t in graph.tables(0)? {
            shapes.push(t.ints(0)?.iter().map(|d| *d as usize).collect::<Vec<_>>());
            let data = buffers.get(t.int(2) as usize)?.bytes(0);
            let (mut v, mut w) = (Vec::new(), Vec::new());
            match t.byte(1) {
                0 => v = data.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect(),
                1 => v = data.chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect(),
                2 => w = data.chunks_exact(4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).collect(),
                _ => return None,
            }
            values.push(v);
            whole.push(w);
        }
        let ids = |v: Vec<i32>| v.iter().map(|i| *i as usize).collect::<Vec<_>>();
        let mut steps = Vec::new();
        for o in graph.tables(3)? {
            let (inp, out) = (ids(o.ints(1)?), ids(o.ints(2)?));
            let out = *out.first()?;
            let opt = o.table(4);
            let int = |n| opt.map_or(0, |t| t.int(n)) as usize;
            let byte = |n| opt.map_or(0, |t| t.byte(n));
            let kind = match *codes.get(o.int(0) as usize)? {
                // Weights stored as half-size numbers: done once, here.
                6 => {
                    values[out] = std::mem::take(&mut values[*inp.first()?]);
                    continue;
                }
                3 => Kind::Conv(byte(0) == 0, int(2), int(1), byte(3)),
                4 => Kind::Depthwise(byte(0) == 0, int(2), int(1), byte(4)),
                17 => Kind::MaxPool(byte(0) == 0, int(2), int(1), int(4), int(3)),
                0 => Kind::Add,
                18 => Kind::Mul,
                19 => Kind::Relu,
                117 => Kind::HardSwish,
                14 => Kind::Sigmoid,
                40 => Kind::Mean,
                23 => Kind::Resize,
                34 => Kind::Pad,
                22 => Kind::Copy,
                2 => Kind::Join,
                32 => Kind::Double,
                _ => return None,
            };
            if let Kind::Conv(..) = kind {
                // From one kernel per output to all outputs beside each other, which is quicker.
                let (s, w) = (shapes[inp[1]].clone(), &values[inp[1]]);
                let (n, each) = (s[0], s[1] * s[2] * s[3]);
                let mut t = vec![0.0; w.len()];
                for (i, v) in w.iter().enumerate() {
                    t[(i % each) * n + i / each] = *v;
                }
                values[inp[1]] = t;
            }
            steps.push(Step { kind, inp, out });
        }
        for (s, v) in shapes.iter().zip(values.iter_mut()) {
            if v.is_empty() {
                *v = vec![0.0; s.iter().product()];
            }
        }
        Some(Net { input: ids(graph.ints(1)?)[0], outputs: ids(graph.ints(2)?), shapes, values, whole, steps })
    }

    /// Where to put the picture: rows of pixels with three colours each.
    pub fn input(&mut self) -> &mut [f32] {
        &mut self.values[self.input]
    }

    pub fn output(&self, n: usize) -> &[f32] {
        &self.values[self.outputs[n]]
    }

    pub fn run(&mut self) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // Safe: the processor has these.
            return unsafe { self.run_wide() };
        }
        self.steps_all();
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn run_wide(&mut self) {
        self.steps_all();
    }

    #[inline(always)]
    fn steps_all(&mut self) {
        for i in 0..self.steps.len() {
            let s = &self.steps[i];
            let mut out = std::mem::take(&mut self.values[s.out]);
            let val = |n: usize| &self.values[s.inp[n]][..];
            let shape = |n: usize| &self.shapes[s.inp[n]][..];
            let to = &self.shapes[s.out][..];
            match s.kind {
                Kind::Conv(pad, sy, sx, act) => {
                    conv(val(0), shape(0), val(1), shape(1), val(2), pad, sy, sx, &mut out, to);
                    activate(&mut out, act);
                }
                Kind::Depthwise(pad, sy, sx, act) => {
                    depthwise(val(0), shape(0), val(1), shape(1), val(2), pad, sy, sx, &mut out, to);
                    activate(&mut out, act);
                }
                Kind::MaxPool(pad, sy, sx, ky, kx) => max_pool(val(0), shape(0), pad, (sy, sx), (ky, kx), &mut out, to),
                Kind::Double => double(val(0), shape(0), val(1), val(2)[0], &mut out),
                Kind::Add => both(val(0), val(1), &mut out, |a, b| a + b),
                Kind::Mul => both(val(0), val(1), &mut out, |a, b| a * b),
                Kind::Relu => each(val(0), &mut out, |v| v.max(0.0)),
                Kind::HardSwish => each(val(0), &mut out, |v| v * (v + 3.0).clamp(0.0, 6.0) / 6.0),
                Kind::Sigmoid => each(val(0), &mut out, |v| 1.0 / (1.0 + (-v).exp())),
                Kind::Mean => {
                    let c = to[3];
                    out.fill(0.0);
                    for px in val(0).chunks_exact(c) {
                        for (o, v) in out.iter_mut().zip(px) {
                            *o += v;
                        }
                    }
                    let n = (val(0).len() / c) as f32;
                    out.iter_mut().for_each(|o| *o /= n);
                }
                Kind::Resize => resize(val(0), shape(0), &mut out, to),
                Kind::Pad => {
                    // Only ever more channels, after the others.
                    debug_assert!(self.whole[s.inp[1]][..6].iter().all(|v| *v == 0));
                    let (c, n) = (shape(0)[3], to[3]);
                    out.fill(0.0);
                    for (o, v) in out.chunks_exact_mut(n).zip(val(0).chunks_exact(c)) {
                        o[..c].copy_from_slice(v);
                    }
                }
                Kind::Copy => out.copy_from_slice(val(0)),
                Kind::Join => {
                    let mut at = 0;
                    for n in 0..s.inp.len() {
                        out[at..at + val(n).len()].copy_from_slice(val(n));
                        at += val(n).len();
                    }
                }
            }
            self.values[s.out] = out;
        }
    }
}

#[inline(always)]
fn activate(out: &mut [f32], act: u8) {
    match act {
        1 => out.iter_mut().for_each(|v| *v = v.max(0.0)),
        3 => out.iter_mut().for_each(|v| *v = v.clamp(0.0, 6.0)),
        _ => {}
    }
}

#[inline(always)]
fn each(a: &[f32], out: &mut [f32], f: impl Fn(f32) -> f32) {
    for (o, a) in out.iter_mut().zip(a) {
        *o = f(*a);
    }
}

/// Two of the same size, or one with a single value per channel.
#[inline(always)]
fn both(a: &[f32], b: &[f32], out: &mut [f32], f: impl Fn(f32, f32) -> f32) {
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    for (o, a) in out.chunks_exact_mut(b.len()).zip(a.chunks_exact(b.len())) {
        for ((o, a), b) in o.iter_mut().zip(a).zip(b) {
            *o = f(*a, *b);
        }
    }
}

/// Padding before the first pixel.
fn before(from: usize, to: usize, step: usize, kernel: usize, pad: bool) -> usize {
    if pad {
        ((to - 1) * step + kernel).saturating_sub(from) / 2
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn conv(x: &[f32], xs: &[usize], w: &[f32], ws: &[usize], bias: &[f32], pad: bool, sy: usize, sx: usize, out: &mut [f32], os: &[usize]) {
    let (h, wd, c) = (xs[1], xs[2], xs[3]);
    let (n, kh, kw) = (ws[0], ws[1], ws[2]);
    let (py, px) = (before(h, os[1], sy, kh, pad), before(wd, os[2], sx, kw, pad));
    for (i, o) in out.chunks_exact_mut(n).enumerate() {
        let (oy, ox) = (i / os[2], i % os[2]);
        o.copy_from_slice(bias);
        for ky in 0..kh {
            let y = (oy * sy + ky).wrapping_sub(py);
            if y >= h {
                continue;
            }
            for kx in 0..kw {
                let xx = (ox * sx + kx).wrapping_sub(px);
                if xx >= wd {
                    continue;
                }
                let from = &x[(y * wd + xx) * c..][..c];
                let weights = &w[(ky * kw + kx) * c * n..][..c * n];
                // Four at a time: fewer trips to memory.
                let mut four = from.chunks_exact(4);
                let mut rows = weights.chunks_exact(4 * n);
                for (v, r) in (&mut four).zip(&mut rows) {
                    let (r0, r) = r.split_at(n);
                    let (r1, r) = r.split_at(n);
                    let (r2, r3) = r.split_at(n);
                    for ((((o, a), b), c), d) in o.iter_mut().zip(r0).zip(r1).zip(r2).zip(r3) {
                        *o += v[0] * a + v[1] * b + v[2] * c + v[3] * d;
                    }
                }
                for (v, r) in four.remainder().iter().zip(rows.remainder().chunks_exact(n)) {
                    for (o, a) in o.iter_mut().zip(r) {
                        *o += v * a;
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn depthwise(x: &[f32], xs: &[usize], w: &[f32], ws: &[usize], bias: &[f32], pad: bool, sy: usize, sx: usize, out: &mut [f32], os: &[usize]) {
    let (h, wd, c) = (xs[1], xs[2], xs[3]);
    let (kh, kw) = (ws[1], ws[2]);
    let (py, px) = (before(h, os[1], sy, kh, pad), before(wd, os[2], sx, kw, pad));
    for (i, o) in out.chunks_exact_mut(c).enumerate() {
        let (oy, ox) = (i / os[2], i % os[2]);
        o.copy_from_slice(bias);
        for ky in 0..kh {
            let y = (oy * sy + ky).wrapping_sub(py);
            if y >= h {
                continue;
            }
            for kx in 0..kw {
                let xx = (ox * sx + kx).wrapping_sub(px);
                if xx >= wd {
                    continue;
                }
                let from = &x[(y * wd + xx) * c..][..c];
                let weights = &w[(ky * kw + kx) * c..][..c];
                for ((o, a), b) in o.iter_mut().zip(from).zip(weights) {
                    *o += a * b;
                }
            }
        }
    }
}

#[inline(always)]
fn max_pool(x: &[f32], xs: &[usize], pad: bool, (sy, sx): (usize, usize), (kh, kw): (usize, usize), out: &mut [f32], os: &[usize]) {
    let (h, wd, c) = (xs[1], xs[2], xs[3]);
    let (py, px) = (before(h, os[1], sy, kh, pad), before(wd, os[2], sx, kw, pad));
    for (i, o) in out.chunks_exact_mut(c).enumerate() {
        let (oy, ox) = (i / os[2], i % os[2]);
        o.fill(f32::MIN);
        for ky in 0..kh {
            for kx in 0..kw {
                let (y, xx) = ((oy * sy + ky).wrapping_sub(py), (ox * sx + kx).wrapping_sub(px));
                if y < h && xx < wd {
                    for (o, v) in o.iter_mut().zip(&x[(y * wd + xx) * c..][..c]) {
                        *o = o.max(*v);
                    }
                }
            }
        }
    }
}

/// One channel, twice as large: each pixel becomes 2×2.
#[inline(always)]
fn double(x: &[f32], xs: &[usize], w: &[f32], bias: f32, out: &mut [f32]) {
    let (wd, c) = (xs[2], xs[3]);
    for (i, px) in x.chunks_exact(c).enumerate() {
        let (y, xx) = (i / wd, i % wd);
        for k in 0..4 {
            let v: f32 = px.iter().zip(&w[k * c..][..c]).map(|(a, b)| a * b).sum();
            out[(y * 2 + k / 2) * wd * 2 + xx * 2 + k % 2] = v + bias;
        }
    }
}

#[inline(always)]
fn resize(x: &[f32], xs: &[usize], out: &mut [f32], os: &[usize]) {
    let (h, wd, c) = (xs[1], xs[2], xs[3]);
    let place = |i: usize, from: usize, to: usize| {
        let p = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).max(0.0);
        let a = (p as usize).min(from - 1);
        (a * c, (a + 1).min(from - 1) * c, p - a as f32)
    };
    for (i, o) in out.chunks_exact_mut(c).enumerate() {
        let (y0, y1, fy) = place(i / os[2], h, os[1]);
        let (x0, x1, fx) = place(i % os[2], wd, os[2]);
        let at = |y: usize, xx: usize| &x[y * wd + xx..][..c];
        for ((((o, a), b), d), e) in o.iter_mut().zip(at(y0, x0)).zip(at(y0, x1)).zip(at(y1, x0)).zip(at(y1, x1)) {
            let (top, low) = (a + (b - a) * fx, d + (e - d) * fx);
            *o = top + (low - top) * fy;
        }
    }
}

// ---------------------------------------------------------------- the two networks

/// The person network's picture size.
pub const PERSON: (usize, usize) = (256, 144);
pub const FACE: usize = 128;

pub fn person() -> Option<Net> {
    Net::read(include_bytes!("../models/selfie_segmenter_landscape.tflite"))
}

pub fn face() -> Option<Net> {
    Net::read(include_bytes!("../models/blaze_face_short_range.tflite"))
}

/// A face: eyes, nose, mouth and ears (left and right as in the picture), 0 to 1 of the picture
/// the network was given.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    pub score: f32,
    pub center: [f32; 2],
    pub size: [f32; 2],
    /// Left eye, right eye, nose, mouth, left ear, right ear.
    pub points: [[f32; 2]; 6],
}

/// The clearest face in what the face network just looked at.
pub fn best_face(net: &Net) -> Option<Found> {
    let (places, scores) = (net.output(0), net.output(1));
    let (i, raw) = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    let score = 1.0 / (1.0 + (-raw.clamp(-50.0, 50.0)).exp());
    if score < 0.5 {
        return None;
    }
    // Two guesses in each of 16×16 places, then six in each of 8×8.
    let (cell, n) = if i < 512 { (i / 2, 16) } else { ((i - 512) / 6, 8) };
    let at = [((cell % n) as f32 + 0.5) / n as f32, ((cell / n) as f32 + 0.5) / n as f32];
    let p = &places[i * 16..][..16];
    let pt = |k: usize| [p[k] / FACE as f32 + at[0], p[k + 1] / FACE as f32 + at[1]];
    Some(Found { score, center: pt(0), size: [p[2] / FACE as f32, p[3] / FACE as f32], points: [pt(4), pt(6), pt(8), pt(10), pt(12), pt(14)] })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drawn face: enough for the network to know one.
    fn face_at(cx: f32, cy: f32, r: f32) -> Vec<f32> {
        let mut out = Vec::new();
        for i in 0..FACE * FACE {
            let (x, y) = (((i % FACE) as f32 - cx) / r, ((i / FACE) as f32 - cy) / r);
            let spot = |px: f32, py: f32, rx: f32, ry: f32| ((x - px) / rx).powi(2) + ((y - py) / ry).powi(2) < 1.0;
            let c = if spot(-0.36, -0.2, 0.06, 0.06) || spot(0.36, -0.2, 0.06, 0.06) {
                [0.05, 0.05, 0.05]
            } else if spot(-0.36, -0.2, 0.17, 0.09) || spot(0.36, -0.2, 0.17, 0.09) {
                [0.95, 0.95, 0.95]
            } else if spot(-0.36, -0.42, 0.22, 0.05) || spot(0.36, -0.42, 0.22, 0.05) {
                [0.2, 0.12, 0.08]
            } else if spot(0.0, 0.5, 0.3, 0.08) {
                [0.65, 0.25, 0.25]
            } else if spot(0.0, 0.14, 0.13, 0.08) {
                [0.68, 0.48, 0.38]
            } else if y < -0.55 && spot(0.0, -0.15, 0.85, 1.1) {
                [0.2, 0.12, 0.08]
            } else if spot(0.0, 0.0, 0.75, 1.0) {
                [0.87, 0.67, 0.55]
            } else {
                [0.45, 0.55, 0.6]
            };
            out.extend(c.map(|v: f32| v * 2.0 - 1.0));
        }
        out
    }

    #[test]
    fn finds_a_face_where_it_is() {
        let mut net = face().unwrap();
        for (cx, cy) in [(64.0, 64.0), (45.0, 75.0)] {
            net.input().copy_from_slice(&face_at(cx, cy, 32.0));
            net.run();
            let f = best_face(&net).expect("no face");
            let px = |p: [f32; 2]| (p[0] * FACE as f32, p[1] * FACE as f32);
            let near = |p: [f32; 2], x: f32, y: f32| (px(p).0 - x).abs() < 7.0 && (px(p).1 - y).abs() < 7.0;
            assert!(near(f.points[0], cx - 11.5, cy - 6.4), "{f:?}");
            assert!(near(f.points[1], cx + 11.5, cy - 6.4), "{f:?}");
            assert!(near(f.points[3], cx, cy + 16.0), "{f:?}");
        }
        net.input().fill(0.1);
        net.run();
        assert_eq!(best_face(&net), None);
    }

    #[test]
    fn the_person_network_runs() {
        let mut net = person().unwrap();
        net.input().fill(0.5);
        net.run();
        assert_eq!(net.output(0).len(), PERSON.0 * PERSON.1);
        assert!(net.output(0).iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn half_numbers() {
        assert_eq!([half(0x3c00), half(0xc000), half(0x3555), half(1), half(0)], [1.0, -2.0, 0.33325195, 5.9604645e-8, 0.0]);
    }
}
