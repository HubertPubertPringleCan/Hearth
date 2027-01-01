//! How the app itself looks: ready-made skins to switch between (the 🎨 button, or Settings →
//! Appearance). A skin is more than colours: corners, outlines, shadows, the font and what's behind
//! everything change with it. Only you see yours; servers and profiles with a look of their own keep
//! their colours.

use super::*;
use crate::proto::Look;
use egui::{pos2, Rect, Shadow};

pub struct Skin {
    /// What it's called in the settings file.
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    base: Option<[u8; 3]>,
    accent: Option<[u8; 3]>,
    gradient: Option<[[u8; 3]; 2]>,
    effect: &'static str,
    amount: u8,
    solid: f32,
    round: f32,
    edge: f32,
    edge_ink: f32,
    edge_accent: f32,
    shadow: Shadow,
    /// Everything in the fixed-width font.
    pub mono: bool,
}

const PLAIN: Skin = Skin {
    id: "classic",
    name: "Classic",
    about: "Plain and dark, as Hearth always was",
    base: None,
    accent: None,
    gradient: None,
    effect: "",
    amount: 50,
    solid: 0.86,
    round: 1.0,
    edge: 0.0,
    edge_ink: 0.16,
    edge_accent: 0.0,
    shadow: Shadow::NONE,
    mono: false,
};

pub const DEFAULT: &str = "ember";

pub const SKINS: &[Skin] = &[
    Skin {
        id: "ember",
        name: "Ember",
        about: "Firelight: warm, round and softly glowing",
        base: Some([0x26, 0x1b, 0x1c]),
        accent: Some([0xff, 0x8f, 0x45]),
        gradient: Some([[0x54, 0x28, 0x20], [0x16, 0x10, 0x18]]),
        solid: 0.74,
        round: 1.35,
        edge: 1.0,
        edge_accent: 0.18,
        ..PLAIN
    },
    Skin {
        id: "glass",
        name: "Glass",
        about: "See-through panels over a starry night",
        base: Some([0x17, 0x1b, 0x36]),
        accent: Some([0x8b, 0x9c, 0xff]),
        gradient: Some([[0x3b, 0x2a, 0x78], [0x0a, 0x1c, 0x38]]),
        effect: "stars",
        amount: 40,
        solid: 0.52,
        round: 1.6,
        edge: 1.0,
        edge_accent: 0.25,
        ..PLAIN
    },
    Skin {
        id: "terminal",
        name: "Terminal",
        about: "Green on black, square, fixed-width",
        base: Some([0x0a, 0x10, 0x0c]),
        accent: Some([0x4a, 0xf2, 0x8a]),
        effect: "scanlines",
        solid: 0.8,
        round: 0.0,
        edge: 1.0,
        edge_accent: 0.4,
        mono: true,
        ..PLAIN
    },
    Skin {
        id: "synthwave",
        name: "Synthwave",
        about: "A neon sunset that never ends",
        base: Some([0x1a, 0x10, 0x2e]),
        accent: Some([0xff, 0x4f, 0xc8]),
        gradient: Some([[0x12, 0x0a, 0x2c], [0x3e, 0x12, 0x52]]),
        effect: "sunset",
        amount: 22,
        solid: 0.7,
        round: 0.45,
        edge: 1.5,
        edge_accent: 0.6,
        ..PLAIN
    },
    Skin {
        id: "comic",
        name: "Comic",
        about: "Ink outlines and hard shadows on paper",
        base: Some([0xfb, 0xf3, 0xdf]),
        accent: Some([0xe2, 0x3d, 0x2e]),
        effect: "dots",
        solid: 0.96,
        round: 0.5,
        edge: 1.5,
        edge_ink: 0.9,
        shadow: Shadow { offset: [5, 5], blur: 0, spread: 0, color: Color32::from_rgb(0x20, 0x1c, 0x1a) },
        ..PLAIN
    },
    Skin {
        id: "cloud",
        name: "Cloud",
        about: "Light and airy, with soft shadows",
        base: Some([0xf1, 0xf5, 0xfc]),
        accent: Some([0x3b, 0x6f, 0xf0]),
        gradient: Some([[0xd6, 0xe6, 0xff], [0xfb, 0xee, 0xf8]]),
        solid: 0.72,
        round: 1.6,
        shadow: Shadow { offset: [0, 4], blur: 20, spread: 0, color: Color32::from_rgba_premultiplied(4, 7, 14, 34) },
        ..PLAIN
    },
    PLAIN,
];

/// A skin by its name in the settings (the usual one, if a newer Hearth wrote something else there).
pub fn skin(id: &str) -> &'static Skin {
    SKINS.iter().find(|s| s.id == id).unwrap_or(&SKINS[0])
}

impl Skin {
    /// Its colours and background, perhaps with another accent.
    fn look(&self, accent: Option<[u8; 3]>) -> Look {
        Look {
            base: self.base,
            accent: accent.or(self.accent),
            gradient: self.gradient,
            dim: 0,
            effect: self.effect.to_string(),
            amount: self.amount,
            effect_color: accent.filter(|_| matches!(self.effect, "scanlines" | "sunset")),
            ..Default::default()
        }
    }

    fn theme(&self, accent: Option<[u8; 3]>) -> Theme {
        // Worked out from Hearth's own, not from whichever skin is on now.
        let before = theme::replace_skin(HEARTH);
        let t = Theme::from_look(&self.look(accent));
        theme::replace_skin(before);
        let Skin { solid, round, edge, edge_ink, edge_accent, shadow, .. } = *self;
        let mut t = Theme { solid, round, edge, edge_ink, edge_accent, shadow, ..t };
        if self.id == "comic" {
            // White boxes on coloured paper.
            (t.card, t.line) = (Color32::from_rgb(0xff, 0xfd, 0xf7), t.text);
        }
        t
    }
}

pub fn theme_of(s: &Settings) -> Theme {
    skin(&s.app_skin).theme(s.app_accent)
}

/// What a server chose, on top of the app's skin: all of the skin if it chose nothing, and the
/// skin with its accent if it chose only that.
pub fn over_skin(look: Look, s: &Settings) -> Look {
    if look.base.is_some() || look.has_background() || effects::known(&look.effect) {
        return look;
    }
    skin(&s.app_skin).look(look.accent.or(s.app_accent))
}

/// Firelight behind the title of the home screen.
pub fn glow(ui: &Ui) {
    let t = theme();
    if !t.over_background || !t.dark {
        return;
    }
    let (c, r) = (pos2(ui.max_rect().center().x, ui.cursor().top() + 40.0), vec2(360.0, 150.0));
    let mut m = egui::Mesh::default();
    m.colored_vertex(c, t.accent.gamma_multiply(0.2));
    for (ring, a) in [(0.5f32, 0.08), (1.0, 0.0)] {
        for i in 0..48 {
            let (sin, cos) = (i as f32 / 48.0 * std::f32::consts::TAU).sin_cos();
            m.colored_vertex(c + vec2(cos * r.x, sin * r.y) * ring, t.accent.gamma_multiply(a));
        }
    }
    for i in 0..48u32 {
        let j = (i + 1) % 48;
        m.add_triangle(0, 1 + i, 1 + j);
        m.add_triangle(1 + i, 49 + i, 49 + j);
        m.add_triangle(1 + i, 1 + j, 49 + j);
    }
    ui.painter().add(egui::Shape::mesh(m));
}

/// A small picture of a skin: its background, a card with a line of text, and a button.
fn sample(ui: &Ui, rect: Rect, s: &Skin, t: &Theme) {
    let p = ui.painter_at(rect.expand(1.0));
    let [a, b] = s.gradient.map_or([t.main, t.main], |g| g.map(from_rgb));
    p.add(pics::rounded(rect, 8.0, None, |q| (pos2(0.0, 0.0), mix(a, b, (q.y - rect.top()) / rect.height()))));
    let round = |r: f32| CornerRadius::same((r * t.round) as u8);
    let rail = Rect::from_min_size(rect.min + vec2(7.0, 7.0), vec2(8.0, rect.height() - 14.0));
    p.rect_filled(rail, round(3.0), t.rail);
    let card = Rect::from_min_max(pos2(rail.right() + 6.0, rect.top() + 7.0), rect.max - vec2(10.0, 9.0));
    if s.shadow.blur == 0 && s.shadow != Shadow::NONE {
        p.rect_filled(card.translate(vec2(2.5, 2.5)), round(5.0), s.shadow.color);
    }
    let line = if t.edge > 0.0 { Stroke::new(t.edge.min(1.5), mix(mix(t.card, t.text, t.edge_ink), t.accent, t.edge_accent)) } else { Stroke::NONE };
    p.rect(card, round(5.0), t.card, line, egui::StrokeKind::Inside);
    p.rect_filled(Rect::from_min_size(card.min + vec2(7.0, 8.0), vec2(card.width() * 0.5, 4.0)), round(2.0), t.text);
    p.rect_filled(Rect::from_min_size(card.min + vec2(7.0, 16.0), vec2(card.width() * 0.34, 3.0)), round(1.5), t.muted);
    p.rect_filled(Rect::from_min_size(card.right_bottom() - vec2(31.0, 16.0), vec2(24.0, 9.0)), round(3.0), t.accent);
}

impl HearthApp {
    /// Change how the app looks, from now on.
    fn set_skin(&mut self, ctx: &egui::Context, id: &str) {
        let before = skin(&self.settings.app_skin).mono;
        if self.settings.app_skin != id {
            self.settings.app_skin = id.to_string();
            // An accent goes with the skin it was picked for.
            self.settings.app_accent = None;
        }
        self.show_skin();
        if skin(id).mono != before {
            emoji::install_fonts(ctx, skin(id).mono);
        }
        self.settings.save();
        ctx.request_repaint();
    }

    fn show_skin(&self) {
        theme_of(&self.settings).set_skin();
    }

    /// The skins as cards, in Settings → Appearance.
    pub(super) fn skin_cards(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for s in SKINS {
                let on = s.id == skin(&self.settings.app_skin).id;
                let t = s.theme(if on { self.settings.app_accent } else { None });
                let (rect, resp) = ui.allocate_exact_size(vec2(122.0, 84.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, s.name));
                let pic = Rect::from_min_size(rect.min, vec2(rect.width(), 62.0));
                sample(ui, pic, s, &t);
                if on || resp.hovered() || resp.has_focus() {
                    ui.painter().rect_stroke(pic, CornerRadius::same(8), Stroke::new(2.0, if on { c_accent() } else { c_muted() }), egui::StrokeKind::Outside);
                }
                ui.painter().text(pos2(rect.left() + 2.0, rect.bottom() - 9.0), Align2::LEFT_CENTER, s.name, FontId::proportional(13.0), if on { c_accent() } else { c_text() });
                if resp.on_hover_text(s.about).clicked() {
                    pick = Some(s.id);
                }
            }
        });
        if let Some(id) = pick {
            self.set_skin(&ctx, id);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Accent colour");
            let now = theme_of(&self.settings).accent;
            let mut c = self.settings.app_accent.unwrap_or([now.r(), now.g(), now.b()]);
            let mut changed = ui.color_edit_button_srgb(&mut c).changed();
            if changed {
                self.settings.app_accent = Some(c);
            }
            if self.settings.app_accent.is_some() && ui.small_button("The look's own").clicked() {
                self.settings.app_accent = None;
                changed = true;
            }
            if changed {
                self.show_skin();
                // Written once the colour has stopped changing.
                self.unsaved = Some(Instant::now());
            }
        });
        ui.label(RichText::new("Only you see this. The 🎨 button at the bottom left switches too.").size(11.5).color(c_muted()));
    }

    /// The 🎨 button in the rail, with a menu of skins.
    pub(super) fn skin_button(&mut self, ui: &mut Ui) {
        let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 32.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Change the look"));
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
        if open || resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(rect, corner(8), c_hover());
        }
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, "🎨", FontId::proportional(17.0), if open { c_accent() } else { c_muted() });
        let resp = if open { resp } else { resp.on_hover_text("Change the look") };
        let mut pick = None;
        egui::Popup::menu(&resp).show(|ui| {
            ui.set_min_width(140.0);
            for s in SKINS {
                let on = s.id == skin(&self.settings.app_skin).id;
                if ui.selectable_label(on, s.name).on_hover_text(s.about).clicked() {
                    pick = Some(s.id);
                }
            }
            ui.separator();
            if ui.button("More…").clicked() {
                self.open_settings(SettingsTab::Appearance);
            }
        });
        if let Some(id) = pick {
            self.set_skin(&ui.ctx().clone(), id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_skin_can_be_read() {
        for s in SKINS {
            let t = s.theme(None);
            for on in [t.main, t.side, t.card, t.input, t.panel, t.rail] {
                assert!(contrast(t.text, on) >= 4.5, "{}: text {}", s.id, contrast(t.text, on));
                assert!(contrast(t.muted, on) >= 3.0, "{}: muted {}", s.id, contrast(t.muted, on));
            }
            // See-through cards, where the background is furthest from their own colour.
            for g in s.gradient.into_iter().flatten().map(from_rgb) {
                let seen = mix(g, t.card, s.solid);
                assert!(contrast(t.text, seen) >= 4.5, "{}: text over {g:?} {}", s.id, contrast(t.text, seen));
                assert!(contrast(t.muted, seen) >= 3.0, "{}: muted over {g:?} {}", s.id, contrast(t.muted, seen));
                assert!(contrast(t.text, g) >= 4.5 && contrast(t.muted, g) >= 3.0, "{}: on the page {g:?} {}", s.id, contrast(t.muted, g));
            }
            assert!(s.effect.is_empty() || effects::known(s.effect), "{}", s.id);
            assert_eq!(SKINS.iter().filter(|o| o.id == s.id).count(), 1);
        }
        // What's drawn is the skin as it was made, white boxes and all.
        let comic = skin("comic").theme(None);
        comic.set_skin();
        assert_eq!(Theme { over_background: false, ..Theme::from_look(&skin("comic").look(None)) }, Theme { over_background: false, ..comic });
        HEARTH.set_skin();
        assert_eq!(skin("classic").theme(None), HEARTH);
        assert_eq!(skin(DEFAULT).id, DEFAULT);
        assert_eq!(skin("from the future").id, DEFAULT);
    }

    #[test]
    fn servers_keep_their_own_look() {
        let s = Settings { app_skin: "cloud".into(), ..Default::default() };
        let red = Look { base: Some([40, 0, 0]), ..Default::default() };
        assert_eq!(over_skin(red.clone(), &s), red);
        assert_eq!(over_skin(Look::default(), &s), skin("cloud").look(None));
        assert_eq!(over_skin(Look { accent: Some([1, 2, 3]), ..Default::default() }, &s).accent, Some([1, 2, 3]));
    }
}
