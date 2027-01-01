//! What moves over a background: snow, embers, rain… Everything is worked out from the time alone,
//! so nothing has to be remembered between pictures and any number of places can show it.

use egui::{pos2, vec2, Color32, Pos2, Rect, Shape, Stroke};

/// (name in a look, what it's called, its usual colour)
pub const ALL: &[(&str, &str, [u8; 3])] = &[
    ("", "None", [255, 255, 255]),
    ("embers", "Embers", [0xff, 0x9a, 0x3c]),
    ("snow", "Snow", [0xff, 0xff, 0xff]),
    ("rain", "Rain", [0x9f, 0xc4, 0xff]),
    ("stars", "Stars", [0xff, 0xf6, 0xdd]),
    ("fireflies", "Fireflies", [0xe6, 0xff, 0x7a]),
    ("bubbles", "Bubbles", [0xb5, 0xec, 0xff]),
    ("hearts", "Hearts", [0xff, 0x7e, 0xb6]),
    ("confetti", "Confetti", [0xff, 0xd1, 0x4a]),
    ("petals", "Petals", [0xff, 0xb7, 0xd5]),
    ("aurora", "Aurora", [0x5c, 0xf0, 0xb0]),
    ("dots", "Dots", [0x80, 0x80, 0x80]),
    ("scanlines", "Scanlines", [0x4a, 0xf2, 0x8a]),
    ("sunset", "Sunset grid", [0xff, 0x4f, 0xc8]),
];

/// Patterns that stand still: they stay when moving things are turned off.
pub fn still(name: &str) -> bool {
    matches!(name, "dots" | "scanlines")
}

pub fn known(name: &str) -> bool {
    !name.is_empty() && ALL.iter().any(|e| e.0 == name)
}

pub fn usual_color(name: &str) -> [u8; 3] {
    ALL.iter().find(|e| e.0 == name).map_or([255; 3], |e| e.2)
}

/// A steady "random" number 0..1 for particle `i`.
fn rnd(i: u32, salt: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9e37_79b1) ^ salt.wrapping_mul(0x85eb_ca77);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2c1b_3c6d);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297a_2d39);
    x ^= x >> 15;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

fn fade(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

/// Soft at both ends of a particle's way.
fn ends(p: f32) -> f32 {
    (p * 8.0).min((1.0 - p) * 8.0).clamp(0.0, 1.0)
}

/// The shapes of an effect in `rect` at `time` seconds. `amount` 0..100.
pub fn shapes(rect: Rect, name: &str, color: [u8; 3], amount: u8, time: f64) -> Vec<Shape> {
    let c = Color32::from_rgb(color[0], color[1], color[2]);
    // As dense on a small card as on a big page.
    let area = (rect.area() / (1280.0 * 720.0)).clamp(0.05, 3.0).sqrt();
    let n = |most: f32| (most * area * (0.1 + amount as f32 / 55.0)).round() as u32;
    let (w, h) = (rect.width(), rect.height());
    // Where particle `i` is on its way, 0..1, taking `secs` for all of it.
    let way = |i: u32, secs: f32| ((time / secs as f64 + rnd(i, 1) as f64).fract()) as f32;
    let sway = |i: u32, secs: f32| ((time / secs as f64 + rnd(i, 2) as f64) * std::f64::consts::TAU).sin() as f32;
    let at = |x: f32, y: f32| pos2(rect.left() + x.rem_euclid(1.0) * w, rect.top() + y * h);
    let mut out = Vec::new();
    match name {
        "snow" => {
            for i in 0..n(110.0) {
                let far = rnd(i, 3);
                let p = way(i, 9.0 + 12.0 * far);
                let pos = at(rnd(i, 4) + sway(i, 7.0) * 0.015, p);
                out.push(Shape::circle_filled(pos, 1.0 + 2.4 * (1.0 - far), fade(c, (0.75 - 0.45 * far) * ends(p))));
            }
        }
        "embers" => {
            for i in 0..n(80.0) {
                let p = way(i, 5.0 + 8.0 * rnd(i, 3));
                let pos = at(rnd(i, 4) + sway(i, 3.5) * 0.02 * (0.3 + p), 1.0 - p * (0.55 + 0.45 * rnd(i, 5)));
                let glow = (1.0 - p).powf(0.8) * (0.75 + 0.25 * sway(i, 0.7)) * (p * 10.0).min(1.0);
                let r = 1.0 + 1.6 * rnd(i, 6);
                out.push(Shape::circle_filled(pos, r * 3.2, fade(c, glow * 0.12)));
                out.push(Shape::circle_filled(pos, r, fade(c, glow * 0.95)));
            }
        }
        "rain" => {
            for i in 0..n(130.0) {
                let far = rnd(i, 3);
                let p = way(i, 0.7 + 0.7 * far);
                let pos = at(rnd(i, 4) - p * 0.05, p);
                let len = 16.0 - 8.0 * far;
                out.push(Shape::line_segment([pos, pos + vec2(-len * 0.14, len)], Stroke::new(1.3 - 0.5 * far, fade(c, 0.5 - 0.3 * far))));
            }
        }
        "stars" => {
            for i in 0..n(150.0) {
                let pos = at(rnd(i, 4), rnd(i, 5));
                let a = 0.35 + 0.6 * (0.5 + 0.5 * sway(i, 2.0 + 5.0 * rnd(i, 6)));
                out.push(Shape::circle_filled(pos, 0.6 + 1.2 * rnd(i, 3).powi(2), fade(c, a)));
            }
            // A shooting star now and then.
            let t = (time / 7.0).fract() as f32 * 7.0;
            if t < 0.7 && amount > 0 {
                let i = (time / 7.0) as u32;
                let start = at(0.15 + 0.7 * rnd(i, 7), 0.05 + 0.35 * rnd(i, 8));
                let dir = vec2(0.86, 0.36) * w.min(900.0) * 0.35;
                let head = start + dir * t / 0.7;
                for k in 0..8 {
                    let s = k as f32 / 8.0;
                    out.push(Shape::line_segment([head - dir * 0.03 * k as f32, head - dir * 0.03 * (k + 1) as f32], Stroke::new(2.0 - s * 1.5, fade(c, (1.0 - s) * ends(t / 0.7)))));
                }
            }
        }
        "fireflies" => {
            for i in 0..n(36.0) {
                let pos = at(rnd(i, 4) + sway(i, 11.0 + 9.0 * rnd(i, 3)) * 0.05, (rnd(i, 5) + sway(i + 99, 9.0 + 7.0 * rnd(i, 6)) * 0.06).clamp(0.02, 0.98));
                let a = sway(i, 2.5 + 3.0 * rnd(i, 7)).max(0.0);
                out.push(Shape::circle_filled(pos, 9.0, fade(c, a * 0.08)));
                out.push(Shape::circle_filled(pos, 4.5, fade(c, a * 0.18)));
                out.push(Shape::circle_filled(pos, 1.8, fade(c, a)));
            }
        }
        "bubbles" => {
            for i in 0..n(40.0) {
                let p = way(i, 9.0 + 10.0 * rnd(i, 3));
                let pos = at(rnd(i, 4) + sway(i, 4.0) * 0.012, 1.0 - p);
                let r = 3.0 + 9.0 * rnd(i, 5).powi(2);
                let a = ends(p);
                out.push(Shape::circle_filled(pos, r, fade(c, a * 0.08)));
                out.push(Shape::circle_stroke(pos, r, Stroke::new(1.0, fade(c, a * 0.5))));
                out.push(Shape::circle_filled(pos + vec2(-r, -r) * 0.35, r * 0.16 + 0.4, fade(c, a * 0.8)));
            }
        }
        "hearts" => {
            for i in 0..n(34.0) {
                let p = way(i, 8.0 + 9.0 * rnd(i, 3));
                let pos = at(rnd(i, 4) + sway(i, 5.0) * 0.015, 1.0 - p);
                heart(&mut out, pos, 4.0 + 6.0 * rnd(i, 5), sway(i, 6.0) * 0.25, fade(c, ends(p) * (0.35 + 0.45 * rnd(i, 6))));
            }
        }
        "confetti" => {
            // Its own colour, and others around it.
            let colors = [c, Color32::from_rgb(0x4f, 0xc3, 0xff), Color32::from_rgb(0xff, 0x5e, 0x7a), Color32::from_rgb(0x6b, 0xe0, 0x8a), Color32::from_rgb(0xb8, 0x8c, 0xff)];
            for i in 0..n(75.0) {
                let p = way(i, 6.0 + 6.0 * rnd(i, 3));
                let pos = at(rnd(i, 4) + sway(i, 3.0) * 0.02, p);
                let (a, flip) = (rnd(i, 5) * 6.0 + time as f32 * (rnd(i, 6) - 0.5) * 3.0, sway(i, 0.9 + rnd(i, 7)));
                leaf(&mut out, pos, vec2(4.0, 2.4 * flip.abs() + 0.4), a, fade(colors[i as usize % 5], ends(p) * 0.85), 4);
            }
        }
        "petals" => {
            for i in 0..n(45.0) {
                let p = way(i, 10.0 + 9.0 * rnd(i, 3));
                let pos = at(rnd(i, 4) + p * 0.18 + sway(i, 4.5) * 0.03, p);
                let a = rnd(i, 5) * 6.0 + sway(i, 5.0) * 1.2;
                leaf(&mut out, pos, vec2(6.0, 2.2 + 1.6 * sway(i, 2.6).abs()) * (0.7 + 0.6 * rnd(i, 6)), a, fade(c, ends(p) * 0.75), 10);
            }
        }
        "aurora" => {
            let strength = 0.12 + amount as f32 / 100.0 * 0.5;
            let other = Color32::from_rgb(color[2], color[0] / 2 + 60, color[1]);
            for band in 0..3u32 {
                let steps = 40u32;
                let mut m = egui::Mesh::default();
                let wave = |x: f32, k: f32, speed: f64| ((x * k) as f64 + time * speed + band as f64 * 2.1).sin() as f32;
                for s in 0..=steps {
                    let x = s as f32 / steps as f32;
                    let top = 0.06 + 0.1 * band as f32 + 0.05 * wave(x, 5.0, 0.21) + 0.03 * wave(x, 11.0, -0.33);
                    let len = 0.32 + 0.1 * wave(x, 7.0, 0.4);
                    let a = strength * (0.55 + 0.45 * wave(x, 17.0, 0.6)) * (0.65 + 0.35 * wave(x, 3.0, -0.17));
                    let col = super::theme::mix(c, other, (0.5 + 0.5 * wave(x, 2.0, 0.1)) * 0.8);
                    for (y, k) in [(top, 0.0), (top + len * 0.25, 1.0), (top + len, 0.0)] {
                        m.colored_vertex(pos2(rect.left() + x * w, rect.top() + (y * h).clamp(0.0, h)), fade(col, a * k));
                    }
                    if s > 0 {
                        let b = s * 3;
                        for v in 0..2 {
                            m.add_triangle(b - 3 + v, b - 2 + v, b + v);
                            m.add_triangle(b - 2 + v, b + v, b + 1 + v);
                        }
                    }
                }
                out.push(Shape::mesh(m));
            }
        }
        "dots" => {
            // Larger towards the bottom right, as in printed comics. Few enough on any screen.
            let step = (rect.area() / 700.0).sqrt().max(26.0);
            let (cols, rows) = ((w / step) as u32, (h / step) as u32);
            for (x, y) in (0..rows).flat_map(|y| (0..cols).map(move |x| (x, y))) {
                let (fx, fy) = ((x as f32 + 0.5 + (y % 2) as f32 * 0.5) * step / w, (y as f32 + 0.5) * step / h);
                let k = (fx * 0.5 + fy * 0.5).min(1.0);
                out.push(Shape::circle_filled(at(fx.min(0.999), fy), 0.8 + 3.0 * k * k, fade(c, 0.06 + amount as f32 / 100.0 * 0.3 * k)));
            }
        }
        "scanlines" => {
            // One mesh: the lines of an old screen, and a little light in the middle.
            let mut m = egui::Mesh::default();
            m.colored_vertex(rect.center(), fade(c, 0.07));
            for i in 0..=24u32 {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                let p = rect.center() + vec2(a.cos() * w, a.sin() * h) * 0.5;
                m.colored_vertex(p, Color32::TRANSPARENT);
                if i > 0 {
                    m.add_triangle(0, i, i + 1);
                }
            }
            let mut y = rect.top();
            while y + 1.0 < rect.bottom() {
                m.add_colored_rect(Rect::from_min_size(pos2(rect.left(), y), vec2(w, 1.0)), fade(c, 0.015 + amount as f32 / 100.0 * 0.05));
                y += 4.0;
            }
            out.push(Shape::mesh(m));
        }
        "sunset" => {
            // A sun going down behind a floor of lines that comes towards you.
            let horizon = rect.top() + h * 0.62;
            let strength = 0.15 + amount as f32 / 100.0 * 0.6;
            let (mid, r) = (rect.center().x, (w.min(h) * 0.26).min(260.0));
            let low = Color32::from_rgb(0xff, 0xb3, 0x4d);
            let bands = 36u32;
            for i in 0..bands {
                let (a, b) = (i as f32 / bands as f32, (i as f32 + 1.0) / bands as f32);
                // Gaps that widen towards the horizon.
                if i > bands / 2 && i % 4 < (i - bands / 2) / 5 {
                    continue;
                }
                let half = |k: f32| r * (1.0 - (1.0 - k).powi(2)).max(0.0).sqrt();
                let y = |k: f32| horizon - r + r * k;
                let col = fade(super::theme::mix(low, c, a), strength * 0.75);
                out.push(Shape::convex_polygon(vec![pos2(mid - half(a), y(a)), pos2(mid + half(a), y(a)), pos2(mid + half(b), y(b)), pos2(mid - half(b), y(b))], col, Stroke::NONE));
            }
            out.push(Shape::line_segment([pos2(rect.left(), horizon), pos2(rect.right(), horizon)], Stroke::new(1.5, fade(c, strength))));
            for i in -14..=14i32 {
                let (x0, x1) = (mid + i as f32 * w * 0.035, mid + i as f32 * w * 0.16);
                // Cut off at the sides.
                let k = if x1 < rect.left() { (x0 - rect.left()) / (x0 - x1) } else if x1 > rect.right() { (rect.right() - x0) / (x1 - x0) } else { 1.0 };
                out.push(Shape::line_segment([pos2(x0, horizon), pos2(x0 + (x1 - x0) * k, horizon + (rect.bottom() - horizon) * k)], Stroke::new(1.0, fade(c, strength * 0.5))));
            }
            let roll = (time / 3.0).fract() as f32;
            for i in 0..12 {
                let k = ((i as f32 + roll) / 12.0).powf(2.4);
                let y = horizon + (rect.bottom() - horizon) * k;
                out.push(Shape::line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], Stroke::new(1.0, fade(c, strength * (0.1 + 0.6 * k)))));
            }
        }
        _ => {}
    }
    out
}

/// A small filled shape with `corners` corners on an ellipse, turned by `angle`.
fn leaf(out: &mut Vec<Shape>, at: Pos2, size: egui::Vec2, angle: f32, c: Color32, corners: u32) {
    let (s, k) = angle.sin_cos();
    let pts = (0..corners)
        .map(|i| {
            let a = (i as f32 + 0.5) / corners as f32 * std::f32::consts::TAU;
            let p = vec2(a.cos() * size.x, a.sin() * size.y);
            at + vec2(p.x * k - p.y * s, p.x * s + p.y * k)
        })
        .collect();
    out.push(Shape::convex_polygon(pts, c, Stroke::NONE));
}

fn heart(out: &mut Vec<Shape>, at: Pos2, r: f32, angle: f32, c: Color32) {
    let (s, k) = angle.sin_cos();
    let turn = |x: f32, y: f32| at + vec2(x * k - y * s, x * s + y * k) * r;
    // Two halves, each without inward corners.
    for side in [-1.0f32, 1.0] {
        let pts: Vec<Pos2> = (0..=10)
            .map(|i| {
                let t = i as f32 / 10.0 * std::f32::consts::PI;
                let (x, y) = (t.sin().powi(3), -(13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos()) / 16.0);
                turn(x * side, y)
            })
            .collect();
        let mut m = egui::Mesh::default();
        m.colored_vertex(turn(0.0, 0.1), c);
        pts.iter().for_each(|p| m.colored_vertex(*p, c));
        (1..pts.len() as u32).for_each(|i| m.add_triangle(0, i, i + 1));
        out.push(Shape::mesh(m));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_stay_light_and_inside() {
        let rect = Rect::from_min_size(pos2(100.0, 50.0), vec2(1600.0, 900.0));
        for (name, ..) in ALL {
            for t in [0.0, 1.3, 7.2, 1e6] {
                let s = shapes(rect, name, [255, 200, 100], 100, t);
                assert!(s.len() <= 900, "{name}: {}", s.len());
                for s in &s {
                    let b = s.visual_bounding_rect();
                    // (Something fully see-through takes up no room.)
                    assert!(!b.is_positive() || rect.expand(60.0).contains_rect(b), "{name} at {t}: {b:?}");
                }
            }
            assert_eq!(shapes(rect, name, [1, 2, 3], 50, 1.0).is_empty(), name.is_empty());
        }
    }
}
