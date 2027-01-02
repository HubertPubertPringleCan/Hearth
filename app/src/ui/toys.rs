//! What floats about in a style's scene and can be played with: soap bubbles, flying mail, wax, koi.
//! They move here; `scenes` has how they look. Places are in heights of the window, from the top
//! left: y runs from 0 to 1, x from 0 to the window's width over its height.

use super::material::Style;
use egui::{vec2, Vec2};

/// The most there can be at once (the shaders have as many places).
pub const MOST: usize = 24;
/// A mail's width and height, in the scene's large pixels; the window is `ROWS` of those high.
pub const ROWS: f32 = 150.0;
const MAIL: Vec2 = vec2(22.0, 14.0);

#[derive(Clone, Debug)]
pub struct Toy {
    id: u32,
    pub at: Vec2,
    pub vel: Vec2,
    pub r: f32,
    /// Makes each one a little different.
    pub seed: f32,
    /// 0..1: the pointer is on it.
    pub hover: f32,
    /// 0..1: how far a bubble has popped, or a mail has opened.
    pub act: f32,
    acting: bool,
    /// Wax: how hot. Hot wax rises. Koi: how far along the swing of the tail is.
    heat: f32,
    /// Koi: how it bends, -1..1, into the turn it makes.
    bend: f32,
    /// Blown by hand: no other comes in its place.
    extra: bool,
}

/// What the pointer is doing.
#[derive(Clone, Copy, Default)]
pub struct Hand {
    pub at: Option<Vec2>,
    /// Nothing lies over the scene there.
    pub free: bool,
    pub pressed: bool,
    pub down: bool,
}

struct Held {
    id: u32,
    offset: Vec2,
    from: Vec2,
    secs: f32,
    /// It's being blown, and grows.
    blowing: bool,
}

#[derive(Default)]
pub struct Toys {
    style: Option<Style>,
    pub all: Vec<Toy>,
    held: Option<Held>,
    rolls: u32,
    next: u32,
    wait: f32,
    /// The letter that's open.
    reading: Option<u32>,
    pub over: bool,
}

impl Toys {
    fn roll(&mut self) -> f32 {
        self.rolls = self.rolls.wrapping_add(1);
        let mut x = self.rolls.wrapping_mul(0x9e37_79b9);
        x = (x ^ (x >> 16)).wrapping_mul(0x85eb_ca6b);
        x = (x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
        ((x ^ (x >> 16)) >> 8) as f32 / (1u32 << 24) as f32
    }

    fn add(&mut self, at: Vec2, vel: Vec2, r: f32) -> u32 {
        self.next += 1;
        let (seed, heat) = (self.roll(), self.roll());
        self.all.push(Toy { id: self.next, at, vel, r, seed, hover: 0.0, act: 0.0, acting: false, heat, bend: 0.0, extra: false });
        self.next
    }

    fn usual(s: Style) -> usize {
        match s {
            Style::Aero => 13,
            Style::Retro => 6,
            Style::Lava => 11,
            Style::Koi => 9,
            _ => 0,
        }
    }

    fn bubble_size(&mut self) -> f32 {
        0.018 + 0.05 * self.roll().powf(2.0)
    }

    fn fill(&mut self, s: Style, wide: f32) {
        *self = Toys { style: Some(s), ..Default::default() };
        let n = Self::usual(s);
        for i in 0..n {
            let (a, b) = (self.roll(), self.roll());
            let x = (i as f32 + 0.2 + 0.6 * a) / n as f32 * wide;
            match s {
                Style::Aero => {
                    let r = self.bubble_size();
                    self.add(vec2(x, b), Vec2::ZERO, r);
                }
                Style::Retro => {
                    // Spread over the height too, in another order.
                    let y = 0.08 + 0.84 * ((i * 5 % n) as f32 + 0.5) / n as f32;
                    self.add(vec2(x, y), Vec2::ZERO, MAIL.y / ROWS);
                }
                Style::Koi => {
                    let (r, turn) = (0.060 + 0.028 * b, a * 6.283);
                    let y = 0.3 + 0.65 * ((i * 4 % n) as f32 + 0.5) / n as f32;
                    self.add(vec2(x, y), vec2(turn.cos(), turn.sin()) * 0.04, r);
                    // Every coat is there.
                    self.all.last_mut().unwrap().seed = ((i % 5) as f32 + 0.1 + 0.8 * b) / 5.0;
                }
                _ => {
                    let r = 0.05 + 0.075 * b;
                    let y = 0.1 + 0.8 * a;
                    self.add(vec2(x, y), Vec2::ZERO, r);
                }
            }
        }
    }

    fn on(s: Style, t: &Toy, p: Vec2) -> bool {
        let d = p - t.at;
        match s {
            // (The wings count as well.)
            Style::Retro => d.x.abs() < (MAIL.x / 2.0 + 6.0) / ROWS && d.y.abs() < (MAIL.y / 2.0 + 2.0) / ROWS,
            // Small ones are easier to catch than they look.
            _ => d.length() < t.r.max(0.018) * 1.08,
        }
    }

    /// Something is happening that wants to be seen smoothly.
    pub fn lively(&self) -> bool {
        self.held.is_some() || self.all.iter().any(|t| t.acting || (t.act > 0.0 && t.act < 1.0) || t.vel.length() > 0.12)
    }

    pub fn holding(&self) -> bool {
        self.held.is_some()
    }

    /// The letter was closed: its mail flies on.
    pub fn read(&mut self) {
        if let Some(t) = self.reading.take().and_then(|id| self.all.iter_mut().find(|t| t.id == id)) {
            t.acting = false;
        }
    }

    /// Move everything on by `dt` seconds. Returns the number of a letter that was just opened.
    pub fn step(&mut self, s: Style, wide: f32, dt: f32, hand: Hand) -> Option<u32> {
        if Self::usual(s) == 0 {
            *self = Toys { style: Some(s), ..Default::default() };
            return None;
        }
        if self.style != Some(s) {
            self.fill(s, wide);
        }
        let dt = dt.clamp(0.0, 0.05);
        let p = hand.at;
        if s == Style::Koi {
            self.swim(wide, dt, hand);
            return None;
        }
        // The one on top is the last.
        let target = p.filter(|_| hand.free).and_then(|p| self.all.iter().rfind(|t| (!t.acting || s == Style::Retro) && Self::on(s, t, p)).map(|t| t.id));
        self.over = target.is_some() || self.held.is_some();
        if let (true, Some(p), true) = (hand.pressed, p, hand.free) {
            if let Some(t) = self.all.iter().find(|t| Some(t.id) == target) {
                self.held = Some(Held { id: t.id, offset: t.at - p, from: p, secs: 0.0, blowing: false });
            } else if s == Style::Aero && self.all.len() < MOST {
                let id = self.add(p, Vec2::ZERO, 0.012);
                self.all.last_mut().unwrap().extra = true;
                self.held = Some(Held { id, offset: Vec2::ZERO, from: p, secs: 0.0, blowing: true });
            }
        }
        if let Some(h) = &mut self.held {
            h.secs += dt;
        }
        // Let go: a short press without moving is a click.
        let mut clicked = None;
        if !hand.down || p.is_none() {
            if let Some(h) = self.held.take() {
                let moved = p.map_or(0.0, |p| (p - h.from).length());
                if !h.blowing && h.secs < 0.4 && moved < 0.012 && p.is_some() {
                    clicked = Some(h.id);
                }
            }
        }
        if let (Some(h), Some(p)) = (&self.held, p) {
            if let Some(t) = self.all.iter_mut().find(|t| t.id == h.id) {
                // On a spring, so it lags behind and can be thrown.
                let to = p + h.offset;
                let v = (to - t.at) * if s == Style::Lava { 9.0 } else { 16.0 };
                t.vel += (v - t.vel) * (dt * 22.0).min(1.0);
                if h.blowing {
                    t.r = (t.r + dt * 0.055).min(0.11);
                }
            }
        }
        let mut opened = None;
        if let Some(id) = clicked {
            match s {
                Style::Aero => self.all.iter_mut().filter(|t| t.id == id).for_each(|t| t.acting = true),
                Style::Retro => {
                    if self.reading != Some(id) {
                        self.read();
                        self.reading = Some(id);
                        self.all.iter_mut().filter(|t| t.id == id).for_each(|t| t.acting = true);
                    }
                }
                _ => self.split(id, p.unwrap_or_default()),
            }
        }
        let held = self.held.as_ref().map(|h| h.id);
        for t in &mut self.all {
            let on = Some(t.id) == target || Some(t.id) == held;
            t.hover = (t.hover + if on { dt / 0.12 } else { -dt / 0.25 }).clamp(0.0, 1.0);
            let free = Some(t.id) != held;
            let bob = (t.seed * 6.283 + t.at.y * 9.0 + t.at.x * 4.0).sin();
            let (wish, drag) = match s {
                Style::Aero => (vec2(0.012 * bob, -0.016 - 0.0006 / t.r), 1.6),
                Style::Retro => (if t.acting || t.act > 0.0 { Vec2::ZERO } else { vec2(0.03 + 0.025 * t.seed, 0.008 * bob) }, 1.8),
                _ => {
                    // Warmed at the bottom of the lamp, cooled at the top.
                    t.heat = (t.heat + dt * 0.09 * ((t.at.y - 0.5) * 2.2)).clamp(0.0, 1.0);
                    (vec2(0.006 * bob, (0.5 - t.heat) * 0.11), 1.3)
                }
            };
            if free {
                t.vel += (wish - t.vel) * (drag * dt).min(1.0);
            }
            t.at += t.vel * dt;
            match s {
                Style::Aero if t.acting => t.act += dt / 0.32,
                Style::Retro => {
                    let was = t.act;
                    t.act = (t.act + if t.acting { dt / 0.6 } else { -dt / 0.4 }).clamp(0.0, 1.0);
                    if was < 1.0 && t.act == 1.0 {
                        opened = Some(t.id);
                    }
                }
                _ => {}
            }
        }
        self.meet(s, held, dt);
        match s {
            Style::Aero => {
                self.all.retain(|t| t.act < 1.0 && (Some(t.id) == held || (t.at.y > -0.15 && t.at.x > -0.2 && t.at.x < wide + 0.2)));
                // New ones come up from below, one at a time.
                self.wait += dt;
                if self.wait > 1.6 && self.all.iter().filter(|t| !t.extra).count() < Self::usual(s) && self.all.len() < MOST - 2 {
                    self.wait = 0.0;
                    let (x, r) = (self.roll() * wide, self.bubble_size());
                    self.add(vec2(x, 1.0 + r), Vec2::ZERO, r);
                }
            }
            Style::Retro => {
                let edge = 20.0 / ROWS;
                for t in self.all.iter_mut().filter(|t| Some(t.id) != held) {
                    // Out on one side, in on the other.
                    if t.at.x > wide + edge {
                        t.at.x = -edge;
                    } else if t.at.x < -edge {
                        t.at.x = wide + edge;
                    }
                    if t.at.y < 0.06 && t.vel.y < 0.0 || t.at.y > 0.94 && t.vel.y > 0.0 {
                        t.vel.y *= -0.6;
                        t.at.y = t.at.y.clamp(0.0, 1.0);
                    }
                }
            }
            _ => {
                for t in self.all.iter_mut().filter(|t| Some(t.id) != held) {
                    if t.at.x < 0.0 && t.vel.x < 0.0 || t.at.x > wide && t.vel.x > 0.0 {
                        t.vel.x *= -0.5;
                    }
                    t.at = vec2(t.at.x.clamp(-0.1, wide + 0.1), t.at.y.clamp(-0.03, 1.03));
                }
            }
        }
        opened
    }

    /// Koi: a click on the water drops food, and whoever is near comes for it.
    fn swim(&mut self, wide: f32, dt: f32, hand: Hand) {
        let water = hand.at.filter(|p| hand.free && !on_land(*p, wide));
        self.over = water.is_some();
        if let (true, Some(p)) = (hand.pressed, water) {
            for _ in 0..4 {
                if self.all.len() < MOST {
                    let (a, d, r) = (self.roll() * 6.283, self.roll(), self.roll());
                    let dir = vec2(a.cos(), a.sin());
                    self.add(p + dir * (0.006 + 0.022 * d), dir * 0.05 * d, 0.0055 + 0.002 * r);
                }
            }
        }
        let food: Vec<(u32, Vec2)> = self.all.iter().filter(|t| t.is_food()).map(|t| (t.id, t.at)).collect();
        let fish: Vec<(u32, Vec2, f32)> = self.all.iter().filter(|t| !t.is_food()).map(|t| (t.id, t.at, t.r)).collect();
        let mut eaten = vec![];
        self.wait += dt;
        for t in &mut self.all {
            if t.is_food() {
                // It drifts, and is gone after a while.
                t.vel *= 1.0 - (1.2 * dt).min(1.0);
                t.at += t.vel * dt;
                t.act += dt / 25.0;
                continue;
            }
            t.act = (t.act - dt / 0.7).max(0.0);
            let now = if t.vel.length() > 1e-4 { t.vel.normalized() } else { vec2(1.0, 0.0) };
            let mouth = t.at + now * t.r;
            // Wandering: a slow turn now to one side, now to the other.
            let side = vec2(-now.y, now.x);
            let mut wish = now + side * 0.55 * (self.wait * (0.35 + 0.2 * t.seed) + t.seed * 40.0).sin();
            let mut speed = 0.035 + 0.02 * t.seed;
            let near = food.iter().map(|f| (f.0, f.1 - mouth)).min_by(|a, b| a.1.length().total_cmp(&b.1.length()));
            if let Some((id, to)) = near.filter(|n| n.1.length() < 0.9) {
                if to.length() < 0.016 && !eaten.contains(&id) {
                    eaten.push(id);
                    t.act = 1.0;
                }
                // (From its middle: the mouth alone would have it circle what's beside it.)
                wish = (to + mouth - t.at).normalized() * 2.5;
                speed = (0.07 + to.length() * 0.45).min(0.22);
            }
            for (id, at, r) in &fish {
                let d = t.at - *at;
                let room = (t.r + r) * 0.8;
                if *id != t.id && d.length() < room {
                    wish += d.normalized() * 1.6 * (1.0 - d.length() / room);
                }
            }
            // Around the slabs, unless there's food: then the short way is under them.
            if near.is_none_or(|n| n.1.length() >= 0.9) {
                for (at, half) in slabs(wide) {
                    let (d, room) = (t.at - at, half.max_elem() + t.r);
                    if d.length() < room {
                        wish += d.normalized() * 2.2 * (1.0 - d.length() / room);
                    }
                }
            }
            // Not out of the pond, and not up the waterfall.
            let m = 0.10;
            wish.x += ((m - t.at.x).max(0.0) - (t.at.x - wide + m).max(0.0)) * 14.0;
            wish.y += ((m - t.at.y).max(0.0) - (t.at.y - 1.0 + m).max(0.0)) * 14.0;
            let rocks = t.at - vec2(0.2, 0.08);
            if rocks.length() < 0.27 {
                wish += rocks.normalized() * (0.27 - rocks.length()) * 20.0;
            }
            // A fish turns, it doesn't slide: a little at a time, faster when it's in a hurry.
            let want = wish.y.atan2(wish.x) - now.y.atan2(now.x);
            let want = (want + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            let most = (1.0 + 22.0 * t.vel.length()) * dt;
            let (sin, cos) = (want * (3.0 * dt).min(1.0)).clamp(-most, most).sin_cos();
            let go = t.vel.length() + (speed * (1.0 - 0.55 * (want.abs() / 3.2)) - t.vel.length()) * (2.2 * dt).min(1.0);
            t.vel = vec2(now.x * cos - now.y * sin, now.x * sin + now.y * cos) * go.max(0.012);
            t.at += t.vel * dt;
            t.at = vec2(t.at.x.clamp(-0.05, wide + 0.05), t.at.y.clamp(-0.05, 1.05));
            t.bend += ((want * 1.4).clamp(-1.0, 1.0) - t.bend) * (2.5 * dt).min(1.0);
            t.heat = (t.heat + dt * (2.2 + t.vel.length() * 75.0)) % std::f32::consts::TAU;
        }
        self.all.retain(|t| !t.is_food() || (t.act < 1.0 && !eaten.contains(&t.id)));
    }

    /// One lump of wax becomes three smaller ones, with as much wax in all.
    fn split(&mut self, id: u32, p: Vec2) {
        let Some(i) = self.all.iter().position(|t| t.id == id) else { return };
        if self.all[i].r < 0.035 || self.all.len() + 2 > MOST {
            // Too small to split: it jumps.
            let away = (self.all[i].at - p).normalized();
            self.all[i].vel += away * 0.5;
            return;
        }
        let t = self.all.remove(i);
        let turn = self.roll() * 6.283;
        for k in 0..3 {
            let a = turn + k as f32 * 2.094;
            let dir = vec2(a.cos(), a.sin());
            self.add(t.at + dir * t.r * 0.5, t.vel + dir * 0.55, t.r * 0.577);
            self.all.last_mut().unwrap().heat = t.heat;
        }
    }

    /// Bubbles nudge each other; small lumps of wax that touch become one.
    fn meet(&mut self, s: Style, held: Option<u32>, dt: f32) {
        if s == Style::Retro {
            return;
        }
        let mut gone = None;
        for i in 0..self.all.len() {
            for j in i + 1..self.all.len() {
                let (a, b) = (self.all[i].clone(), self.all[j].clone());
                let d = b.at - a.at;
                let near = a.r + b.r - d.length();
                if near <= 0.0 || a.acting || b.acting {
                    continue;
                }
                if s == Style::Aero {
                    let push = d.normalized() * near * dt * 30.0;
                    let all = a.r * a.r + b.r * b.r;
                    self.all[i].vel -= push * (b.r * b.r / all);
                    self.all[j].vel += push * (a.r * a.r / all);
                } else if gone.is_none() && near > a.r.min(b.r) * 0.9 && (a.r * a.r + b.r * b.r).sqrt() < 0.125 && (a.vel - b.vel).length() < 0.25 && Some(b.id) != held && Some(a.id) != held {
                    let (ma, mb) = (a.r * a.r, b.r * b.r);
                    let t = &mut self.all[i];
                    t.at = (a.at * ma + b.at * mb) / (ma + mb);
                    t.vel = (a.vel * ma + b.vel * mb) / (ma + mb);
                    t.heat = (a.heat * ma + b.heat * mb) / (ma + mb);
                    t.r = (ma + mb).sqrt();
                    gone = Some(j);
                }
            }
        }
        if let Some(j) = gone {
            self.all.remove(j);
        }
    }

    /// For the shaders: place, size and hover; then speed, seed and act.
    pub fn packed(&self) -> Packed {
        Packed {
            // (A koi has the swing of its tail in place of the hover.)
            a: self.all.iter().take(MOST).flat_map(|t| [t.at.x, t.at.y, t.r, if self.style == Some(Style::Koi) { t.heat } else { t.hover }]).collect(),
            b: self.all.iter().take(MOST).flat_map(|t| {
                // (And the way it bends in place of its speed.)
                let v = if self.style == Some(Style::Koi) { t.vel.normalized() * (2.0 + t.bend) } else { t.vel };
                [v.x, v.y, t.seed, t.act]
            }).collect(),
        }
    }
}

impl Toy {
    fn is_food(&self) -> bool {
        self.r < 0.01
    }
}

/// The koi pond's path of slabs (the shader has the same): how far each one's middle is beside the
/// path's line, how far down, and half its size.
const SLABS: [(f32, f32, f32, f32); 11] = [
    (-0.045, -0.005, 0.100, 0.058),
    (0.030, 0.128, 0.082, 0.056),
    (-0.070, 0.262, 0.112, 0.062),
    (0.035, 0.392, 0.070, 0.048),
    (0.085, 0.500, 0.094, 0.056),
    (-0.020, 0.632, 0.110, 0.064),
    (-0.075, 0.765, 0.064, 0.046),
    (0.020, 0.872, 0.100, 0.058),
    (0.075, 1.000, 0.090, 0.054),
    (0.140, 0.715, 0.034, 0.025),
    (-0.150, 0.400, 0.037, 0.027),
];

/// Where the slabs are in a window this wide: the middle and half the size.
fn slabs(wide: f32) -> impl Iterator<Item = (Vec2, Vec2)> {
    SLABS.iter().map(move |&(x, y, w, h)| (vec2(wide * (0.80 + 0.125 * y) + x, y), vec2(w, h)))
}

/// Food that lands on the pond's slabs or rocks would be out of reach.
fn on_land(p: Vec2, wide: f32) -> bool {
    slabs(wide).any(|(at, half)| ((p - at) / half).length() < 1.12) || (p.x < 0.40 && p.y < 0.18)
}

#[derive(Clone, Default)]
pub struct Packed {
    pub a: Vec<f32>,
    pub b: Vec<f32>,
}

/// Some for a small picture: where they are follows from the time alone.
pub fn sample(s: Style, wide: f32, time: f32) -> Packed {
    let mut toys = Toys::default();
    if Toys::usual(s) > 0 {
        toys.fill(s, wide);
    }
    for t in &mut toys.all {
        match s {
            Style::Aero => t.at.y = 1.1 - (time * (0.03 + 0.02 * t.seed) + t.at.y).rem_euclid(1.2),
            Style::Retro => t.at.x = (t.at.x + time * (0.03 + 0.025 * t.seed)).rem_euclid(wide + 0.3) - 0.15,
            Style::Koi => {
                // Round and round, each on its own circle.
                let a = time * (0.12 + 0.1 * t.seed) + t.seed * 40.0;
                let r = 0.08 + 0.12 * t.seed;
                t.at += vec2(a.cos(), a.sin()) * r;
                t.vel = vec2(-a.sin(), a.cos()) * 0.05;
                t.heat = (time * 5.0 + t.seed * 30.0) % std::f32::consts::TAU;
                // Larger, to be seen at all.
                t.r *= 1.5;
            }
            _ => t.at.y = 0.5 + 0.55 * (time * (0.1 + 0.1 * t.seed) + t.seed * 20.0).sin(),
        }
    }
    toys.packed()
}

/// What's in the letters.
pub const LETTERS: &[(&str, &str)] = &[
    ("Welcome!", "You caught one. There's always more mail on its way: drag a letter to move it, throw it, or click it to open it."),
    ("Noisy keyboard?", "Under Voice & audio in the settings there's a noise gate: whatever is quieter than that isn't sent."),
    ("Make it yours", "Want to choose every colour yourself? Pick Classic under Appearance in the settings."),
    ("Movie night?", "Join a voice channel and press Share screen. Everyone in the call can watch, sound included."),
    ("Your servers keep running", "Closing the window doesn't stop the servers you host. They carry on quietly until you stop them."),
    ("Just the two of you", "Messages between friends go from one computer to the other, encrypted, and are kept only on those two."),
    ("FW: FW: FW: read this!!", "Send this to ten friends and absolutely nothing will happen."),
    ("Please hold", "Your download has 3 hours remaining. Please don't pick up the phone."),
];

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1.8;

    fn run(t: &mut Toys, s: Style, secs: f32, hand: Hand) -> Option<u32> {
        (0..(secs * 60.0) as u32).fold(None, |o, _| t.step(s, W, 1.0 / 60.0, hand).or(o))
    }

    fn click(t: &mut Toys, s: Style, at: Vec2) {
        t.step(s, W, 0.016, Hand { at: Some(at), free: true, pressed: true, down: true });
        t.step(s, W, 0.016, Hand { at: Some(at), free: true, pressed: false, down: false });
    }

    #[test]
    fn they_stay_around_and_never_too_many() {
        for s in Style::ALL {
            let mut t = Toys::default();
            run(&mut t, s, 300.0, Hand::default());
            assert!(t.all.len() <= MOST);
            assert!(t.all.len() >= Toys::usual(s) / 3, "{s:?}: {}", t.all.len());
            assert!(t.all.iter().all(|t| t.at.x.is_finite() && t.at.y.is_finite() && t.at.y > -0.3 && t.at.y < 1.3), "{s:?}");
            for i in 0..200 {
                click(&mut t, s, vec2(i as f32 * 0.009, 0.5));
            }
            assert!(t.all.len() <= MOST);
        }
    }

    #[test]
    fn bubbles_pop_move_and_can_be_blown() {
        let (s, mut t) = (Style::Aero, Toys::default());
        run(&mut t, s, 0.1, Hand::default());
        let (id, at) = t.all.iter().rev().find(|b| b.at.y > 0.2 && b.at.y < 0.8).map(|b| (b.id, b.at)).unwrap();
        // Something in front of it: nothing happens.
        t.step(s, W, 0.016, Hand { at: Some(at), free: false, pressed: true, down: true });
        assert!(!t.holding());
        click(&mut t, s, at);
        run(&mut t, s, 0.6, Hand::default());
        assert!(t.all.iter().all(|b| b.id != id));
        // Dragged, then thrown.
        let (id, at) = t.all.last().map(|b| (b.id, b.at)).unwrap();
        t.step(s, W, 0.016, Hand { at: Some(at), free: true, pressed: true, down: true });
        let to = vec2(0.9, 0.5);
        run(&mut t, s, 1.0, Hand { at: Some(to), free: true, pressed: false, down: true });
        assert!((t.all.iter().find(|b| b.id == id).unwrap().at - to).length() < 0.03);
        t.step(s, W, 0.016, Hand { at: Some(to), free: true, pressed: false, down: false });
        assert!(!t.holding() && t.all.iter().any(|b| b.id == id && !b.acting));
        // Blown where there's nothing.
        let mut t = Toys { style: Some(s), ..Default::default() };
        t.step(s, W, 0.016, Hand { at: Some(to), free: true, pressed: true, down: true });
        run(&mut t, s, 1.0, Hand { at: Some(to), free: true, pressed: false, down: true });
        assert!(t.all[0].r > 0.06);
    }

    #[test]
    fn mail_opens_once_and_flies_on_when_read() {
        let (s, mut t) = (Style::Retro, Toys::default());
        t.step(s, W, 0.016, Hand::default());
        let (id, at) = (t.all[2].id, t.all[2].at);
        click(&mut t, s, at);
        assert_eq!(run(&mut t, s, 1.0, Hand::default()), Some(id));
        assert_eq!(run(&mut t, s, 1.0, Hand::default()), None);
        t.read();
        run(&mut t, s, 3.0, Hand::default());
        let m = t.all.iter().find(|m| m.id == id).unwrap();
        assert!(m.act == 0.0 && m.vel.x > 0.02);
    }

    #[test]
    fn koi_come_for_food_and_eat_all_of_it() {
        let (s, mut t) = (Style::Koi, Toys::default());
        t.step(s, W, 0.0, Hand::default());
        let n = t.all.len();
        // On a slab, on the rocks, or under a card: nothing is dropped.
        for (at, free) in [(slabs(W).nth(4).unwrap().0, true), (vec2(0.2, 0.1), true), (vec2(0.7, 0.6), false)] {
            t.step(s, W, 0.016, Hand { at: Some(at), free, pressed: true, down: true });
            assert_eq!(t.all.len(), n);
        }
        for spot in [vec2(0.15, 0.6), vec2(W - 0.05, 0.5), vec2(0.8, 0.95), vec2(0.7, 0.05)] {
            t.step(s, W, 0.016, Hand { at: Some(spot), free: true, pressed: true, down: true });
            assert_eq!(t.all.len(), n + 4, "{spot:?}");
            run(&mut t, s, 14.0, Hand::default());
            assert_eq!(t.all.len(), n, "{spot:?}");
        }
        // They never jump or turn on the spot.
        for _ in 0..3000 {
            let before: Vec<Vec2> = t.all.iter().map(|f| f.vel.normalized()).collect();
            t.step(s, W, 1.0 / 60.0, Hand::default());
            assert!(t.all.iter().zip(before).all(|(f, b)| f.vel.normalized().dot(b) > 0.98 && f.vel.length() < 0.3));
        }
    }

    #[test]
    fn wax_splits_without_losing_any() {
        let (s, mut t) = (Style::Lava, Toys::default());
        t.step(s, W, 0.0, Hand::default());
        let wax = |t: &Toys| t.all.iter().map(|b| b.r * b.r).sum::<f32>();
        let (n, before) = (t.all.len(), wax(&t));
        let at = t.all.last().unwrap().at;
        click(&mut t, s, at);
        assert_eq!(t.all.len(), n + 2);
        run(&mut t, s, 60.0, Hand::default());
        assert!((wax(&t) - before).abs() < before * 0.01);
    }
}
