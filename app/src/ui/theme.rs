//! The colours and shapes everything is drawn in. Normally those of the skin chosen for the app (see
//! `skins`); on a server with a look of its own the colours follow from that look's page colour and
//! accent, while corners, outlines and the font stay those of the skin.

use crate::proto::Look;
use egui::{Color32, Stroke};
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub rail: Color32,
    pub side: Color32,
    pub main: Color32,
    pub card: Color32,
    pub input: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_dark: Color32,
    /// Text on the accent colour.
    pub on_accent: Color32,
    /// The user area at the bottom left.
    pub panel: Color32,
    pub line: Color32,
    /// Ordinary buttons, title bars of windows, outlines, links, and what's behind streams.
    pub button: Color32,
    pub title: Color32,
    pub outline: Color32,
    pub link: Color32,
    pub stage: Color32,
    /// Live streams, errors and leaving; joining; who's online.
    pub live: Color32,
    pub go: Color32,
    pub green: Color32,
    pub dark: bool,
    /// A background is drawn behind the page: the panels over it are see-through.
    pub over_background: bool,
    /// Corners: 1.0 is Hearth's own roundness, 0.0 is square.
    pub round: f32,
    /// How thick outlines of buttons, cards and text boxes are.
    pub edge: f32,
    /// How solid panels over a background are, 0..1.
    pub solid: f32,
    /// Pictures of people: 1.0 is round, 0.0 square.
    pub people: f32,
    /// Panels, cards and buttons are redrawn in the style's material (see `material`).
    pub styled: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub const HEARTH: Theme = Theme {
    rail: rgb(0x14, 0x15, 0x18),
    side: rgb(0x1c, 0x1d, 0x21),
    main: rgb(0x24, 0x26, 0x2b),
    card: rgb(0x2c, 0x2e, 0x34),
    input: rgb(0x32, 0x34, 0x3b),
    hover: rgb(0x38, 0x3a, 0x42),
    text: rgb(0xea, 0xe7, 0xe2),
    muted: rgb(0x9b, 0x9c, 0xa3),
    accent: rgb(0xf0, 0x8a, 0x3c),
    accent_dark: rgb(0x5c, 0x37, 0x1c),
    on_accent: Color32::WHITE,
    panel: rgb(0x18, 0x19, 0x1d),
    line: rgb(0x34, 0x36, 0x3d),
    button: rgb(0x32, 0x34, 0x3b),
    title: rgb(0x2c, 0x2e, 0x34),
    outline: rgb(0x3a, 0x3c, 0x44),
    link: rgb(0xf0, 0x8a, 0x3c),
    stage: rgb(0x10, 0x11, 0x13),
    live: rgb(0xe5, 0x48, 0x4d),
    go: rgb(0x2d, 0x8a, 0x4e),
    green: rgb(0x3e, 0xcf, 0x6e),
    dark: true,
    over_background: false,
    round: 1.0,
    edge: 0.0,
    solid: SOLID,
    people: 1.0,
    styled: false,
};

thread_local! {
    static NOW: Cell<Theme> = const { Cell::new(HEARTH) };
    /// The skin of the app, which every other look starts from.
    static SKIN: Cell<Theme> = const { Cell::new(HEARTH) };
}

pub fn theme() -> Theme {
    NOW.get()
}

macro_rules! colors {
    ($($f:ident $m:ident),*) => { $(pub fn $f() -> Color32 { NOW.get().$m })* };
}
colors!(
    c_rail rail, c_side side, c_main main, c_card card, c_input input, c_hover hover, c_text text, c_muted muted,
    c_accent accent, c_accent_dark accent_dark, c_on_accent on_accent, c_panel panel, c_line line,
    c_live live, c_go go, c_stage stage
);

/// The chat's own colour: nothing when a background shows through (a style has frosted glass there).
pub fn c_main_bg() -> Color32 {
    if theme().styled && theme().over_background {
        return mark(c_main(), 2);
    }
    if theme().over_background { Color32::TRANSPARENT } else { c_main() }
}

/// How solid panels over a background are.
pub const SOLID: f32 = 0.86;

/// The same colour to the eye, but one the material can tell from it.
pub fn mark(c: Color32, n: u8) -> Color32 {
    Color32::from_rgb(c.r(), c.g(), c.b() ^ n)
}

/// Side panels, the top bar and the user area over a background let a little of it through.
pub fn over(c: Color32) -> Color32 {
    if theme().over_background { c.gamma_multiply(theme().solid) } else { c }
}

/// Round corners, as round as the skin has them. `r` is what they are in Hearth's own.
pub fn corner(r: u8) -> egui::CornerRadius {
    egui::CornerRadius::same((r as f32 * theme().round).round().min(255.0) as u8)
}

/// The outline of cards, if they have one.
pub fn edge() -> Stroke {
    if theme().edge > 0.0 { Stroke::new(theme().edge, theme().outline) } else { Stroke::NONE }
}

/// Pictures of people, `r` being half their size.
pub fn corner_people(r: f32) -> egui::CornerRadius {
    egui::CornerRadius::same((r * theme().people).round().clamp(0.0, 127.0) as u8)
}

/// The skin of the app as it is, whatever is on screen.
pub fn theme_of_skin() -> Theme {
    SKIN.get()
}

/// Green that can be read here (on light pages it's darker).
pub fn c_green() -> Color32 {
    readable(theme().green, c_main(), 3.2)
}

/// A card that warns, one that points something out, and the bar of a call going on elsewhere.
pub fn c_warn_bg() -> Color32 {
    mix(c_main(), c_live(), if theme().dark { 0.16 } else { 0.14 })
}
pub fn c_note_bg() -> Color32 {
    mix(c_main(), c_accent(), 0.12)
}
pub fn c_call_bg() -> Color32 {
    mix(c_rail(), theme().green, 0.1)
}
pub fn from_rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// How bright a colour looks, 0..1 (as defined for judging contrast on screens).
fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// Contrast between two colours: 1 (none) to 21; text is easy to read from about 4.5.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `c`, moved towards white or black until it can be read on `on`.
pub fn readable(c: Color32, on: Color32, least: f32) -> Color32 {
    towards(c, on, least, if contrast(Color32::WHITE, on) > contrast(Color32::BLACK, on) { Color32::WHITE } else { Color32::BLACK })
}

/// White or dark text, whichever suits a coloured button.
pub fn text_on(fill: Color32) -> Color32 {
    if contrast(Color32::WHITE, fill) >= 2.2 { Color32::WHITE } else { rgb(0x1a, 0x1a, 0x1e) }
}

fn towards(c: Color32, on: Color32, least: f32, to: Color32) -> Color32 {
    (0..=20).map(|i| mix(c, to, i as f32 / 20.0)).find(|x| contrast(*x, on) >= least).unwrap_or(to)
}

impl Theme {
    pub fn from_look(look: &Look) -> Theme {
        let mut t = SKIN.get();
        t.over_background = look.has_background() || super::effects::known(&look.effect);
        // A look with a page or a background of its own isn't drawn in the app's style.
        let of_style = look.base.is_some_and(|b| from_rgb(b) == t.main);
        t.styled &= !t.over_background && (look.base.is_none() || of_style);
        t.over_background |= t.styled && of_style;
        // (The skin's own page colour: its surfaces are there already.)
        if let Some(b) = look.base.filter(|b| from_rgb(*b) != t.main) {
            let b = from_rgb(b);
            t.dark = contrast(Color32::WHITE, b) >= contrast(Color32::BLACK, b);
            t.main = b;
            let (white, black) = (Color32::WHITE, Color32::BLACK);
            // Strong mid-tones leave little room: every surface then moves away from the text.
            if t.dark && contrast(white, b) < 9.0 {
                (t.rail, t.side, t.panel) = (mix(b, black, 0.42), mix(b, black, 0.22), mix(b, black, 0.33));
                (t.card, t.input, t.hover) = (mix(b, black, 0.12), mix(b, black, 0.26), mix(b, black, 0.36));
                t.line = mix(b, black, 0.3);
                (t.text, t.muted) = (white, mix(white, b, 0.12));
            } else if !t.dark && contrast(black, b) < 11.0 {
                (t.rail, t.side, t.panel) = (mix(b, white, 0.4), mix(b, white, 0.2), mix(b, white, 0.3));
                (t.card, t.input, t.hover) = (mix(b, white, 0.12), mix(b, white, 0.3), mix(b, white, 0.42));
                t.line = mix(b, white, 0.36);
                (t.text, t.muted) = (black, mix(black, b, 0.12));
            } else if t.dark {
                (t.rail, t.side, t.panel) = (mix(b, Color32::BLACK, 0.42), mix(b, Color32::BLACK, 0.22), mix(b, Color32::BLACK, 0.33));
                (t.card, t.input, t.hover) = (mix(b, Color32::WHITE, 0.045), mix(b, Color32::WHITE, 0.08), mix(b, Color32::WHITE, 0.12));
                t.line = mix(b, Color32::WHITE, 0.09);
                t.text = towards(rgb(0xea, 0xe7, 0xe2), t.hover, 7.0, white);
                t.muted = towards(mix(t.text, b, 0.4), t.input, 4.5, white);
            } else {
                (t.rail, t.side, t.panel) = (mix(b, Color32::BLACK, 0.14), mix(b, Color32::BLACK, 0.06), mix(b, Color32::BLACK, 0.1));
                (t.card, t.input, t.hover) = (mix(b, Color32::WHITE, 0.45), mix(b, Color32::BLACK, 0.055), mix(b, Color32::BLACK, 0.1));
                t.line = mix(b, Color32::BLACK, 0.14);
                t.text = towards(rgb(0x20, 0x21, 0x26), t.rail, 7.0, black);
                t.muted = towards(mix(t.text, b, 0.4), t.side, 4.5, black);
            }
            // What follows from those.
            (t.button, t.title) = (t.input, t.side);
            t.outline = mix(t.main, if t.dark { white } else { black }, 0.14);
            t.stage = if t.dark { mix(t.rail, black, 0.2) } else { t.rail };
            t.link = readable(t.accent, t.main, 2.4);
        }
        if let Some(a) = look.accent {
            t.accent = from_rgb(a);
        }
        if look.accent.is_some() || look.base.is_some() {
            t.accent_dark = mix(t.main, t.accent, if t.dark { 0.32 } else { 0.28 });
            // The accent is also used for text.
            t.accent = if look.base.is_some() { readable(t.accent, t.main, 2.4) } else { t.accent };
            t.on_accent = if contrast(Color32::WHITE, t.accent) >= 3.0 { Color32::WHITE } else { rgb(0x1a, 0x1a, 0x1e) };
            t.link = t.accent;
        }
        t
    }

    /// Make this what every look starts from.
    pub fn set_skin(&self) {
        replace_skin(*self);
    }

    /// Use these colours from now on.
    pub fn apply(&self, ctx: &egui::Context) {
        if NOW.replace(*self) != *self {
            set_visuals(ctx);
        }
    }
}

/// The same, telling what it was before.
pub(super) fn replace_skin(t: Theme) -> Theme {
    SKIN.replace(t)
}

pub fn set_visuals(ctx: &egui::Context) {
    ctx.set_visuals(visuals());
}

/// Draw something in the colours of a look.
pub fn with<R>(ui: &mut egui::Ui, look: &Look, f: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let before = NOW.replace(Theme::from_look(look));
    let r = ui.scope(|ui| {
        *ui.visuals_mut() = visuals();
        f(ui)
    });
    NOW.set(before);
    r.inner
}

fn visuals() -> egui::Visuals {
    let t = theme();
    let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let shade = |k: f32| mix(t.main, if t.dark { Color32::WHITE } else { Color32::BLACK }, k);
    v.panel_fill = t.main;
    v.window_fill = t.card;
    v.window_stroke = Stroke::new(t.edge.max(1.0), t.outline);
    v.window_corner_radius = corner(12);
    v.extreme_bg_color = t.input;
    v.faint_bg_color = t.card;
    v.hyperlink_color = t.link;
    v.selection.bg_fill = t.accent_dark;
    v.selection.stroke = Stroke::new(1.0, t.accent);
    v.override_text_color = Some(t.text);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = corner(6);
    }
    v.widgets.inactive.weak_bg_fill = t.button;
    v.widgets.inactive.bg_fill = t.input;
    if t.edge > 0.0 {
        v.widgets.inactive.bg_stroke = edge();
    }
    v.widgets.hovered.weak_bg_fill = t.hover;
    v.widgets.hovered.bg_fill = t.hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, if t == HEARTH { rgb(0x55, 0x57, 0x60) } else { shade(0.24) });
    v.menu_corner_radius = corner(8);
    // Title bars of windows.
    if t.title != t.card {
        v.widgets.open.weak_bg_fill = t.title;
        v.widgets.open.bg_fill = t.title;
    }
    v.widgets.active.weak_bg_fill = t.accent_dark;
    v.widgets.active.bg_fill = t.accent;
    if t.styled {
        // Told apart by `material`.
        v.widgets.inactive.weak_bg_fill = mark(t.input, 1);
        v.widgets.hovered.weak_bg_fill = mark(t.hover, 1);
        v.widgets.active.weak_bg_fill = mark(t.accent_dark, 1);
        v.widgets.hovered.bg_stroke = Stroke::NONE;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    v
}

/// Ready-made looks: (name, page, accent, gradient, effect).
pub type Preset = (&'static str, Option<[u8; 3]>, Option<[u8; 3]>, Option<[[u8; 3]; 2]>, &'static str);
pub const PRESETS: &[Preset] = &[
    ("None", None, None, None, ""),
    ("Campfire", Some([0x2a, 0x1c, 0x17]), Some([0xff, 0x8a, 0x3d]), Some([[0x3a, 0x1f, 0x14], [0x14, 0x0d, 0x0d]]), "embers"),
    ("Midnight", Some([0x14, 0x17, 0x2b]), Some([0x7c, 0x8c, 0xff]), Some([[0x1a, 0x1f, 0x45], [0x0a, 0x0b, 0x18]]), "stars"),
    ("Winter", Some([0x1d, 0x2a, 0x38]), Some([0x6c, 0xc6, 0xff]), Some([[0x2c, 0x44, 0x5c], [0x14, 0x1c, 0x28]]), "snow"),
    ("Forest", Some([0x17, 0x26, 0x1d]), Some([0x7f, 0xd0, 0x6b]), Some([[0x1f, 0x3a, 0x2a], [0x0d, 0x16, 0x12]]), "fireflies"),
    ("Ocean", Some([0x10, 0x28, 0x33]), Some([0x3f, 0xd0, 0xc9]), Some([[0x14, 0x46, 0x5a], [0x08, 0x16, 0x22]]), "bubbles"),
    ("Aurora", Some([0x12, 0x1a, 0x26]), Some([0x5c, 0xf0, 0xb0]), Some([[0x0f, 0x1f, 0x2e], [0x0a, 0x0d, 0x1a]]), "aurora"),
    ("Rose", Some([0x2e, 0x1a, 0x27]), Some([0xff, 0x7e, 0xb6]), Some([[0x4a, 0x20, 0x38], [0x1c, 0x10, 0x1c]]), "hearts"),
    ("Neon", Some([0x12, 0x0e, 0x1f]), Some([0xff, 0x3d, 0xd4]), Some([[0x2a, 0x0f, 0x48], [0x05, 0x12, 0x2a]]), "rain"),
    ("Paper", Some([0xf4, 0xf1, 0xea]), Some([0xc8, 0x55, 0x1f]), None, ""),
    ("Sky", Some([0xe6, 0xf0, 0xfa]), Some([0x1f, 0x6f, 0xd6]), Some([[0xcf, 0xe5, 0xfb], [0xf6, 0xfa, 0xff]]), ""),
];

pub fn preset(p: &Preset) -> Look {
    Look { base: p.1, accent: p.2, gradient: p.3, effect: p.4.to_string(), dim: if p.3.is_some() { 20 } else { 45 }, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_can_be_read_on_any_colour() {
        let mut looks: Vec<Look> = PRESETS.iter().map(preset).collect();
        for r in [0u8, 60, 128, 200, 255] {
            for g in [0u8, 90, 160, 255] {
                for b in [0u8, 128, 255] {
                    looks.push(Look { base: Some([r, g, b]), accent: Some([b, r, g]), ..Default::default() });
                }
            }
        }
        for l in looks {
            let t = Theme::from_look(&l);
            for on in [t.main, t.side, t.card, t.input, t.panel] {
                assert!(contrast(t.text, on) >= 4.5, "text on {on:?} for {l:?}: {}", contrast(t.text, on));
                assert!(contrast(t.muted, on) >= 3.0, "muted on {on:?} for {l:?}: {}", contrast(t.muted, on));
            }
            // (Hearth's own white on orange stays as it always was.)
            assert!(l.is_plain() || l.base.is_none() && l.accent.is_none() || contrast(t.on_accent, t.accent) >= 3.0, "{l:?}");
        }
        assert_eq!(Theme::from_look(&Look::default()), HEARTH);
    }
}
