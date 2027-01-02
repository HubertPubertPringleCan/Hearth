//! How the app itself looks: ready-made styles to switch between (the 🎨 button, or Settings →
//! Appearance). Each has a scene that moves behind everything, a material for panels and buttons, and
//! its own way to answer the pointer (see `scenes` and `material`). Only you see yours; servers and
//! profiles with a look of their own keep that.

use super::material::Style;
use super::*;
use crate::proto::Look;
use egui::{pos2, Rect};

pub struct Skin {
    /// What it's called in the settings file.
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// The page and the accent; the other colours follow from them.
    base: Option<[u8; 3]>,
    accent: Option<[u8; 3]>,
    /// Behind everything when the graphics card can't draw the scene.
    gradient: Option<[[u8; 3]; 2]>,
    round: f32,
    pub style: Option<Style>,
}

pub const DEFAULT: &str = "aero";

pub const SKINS: &[Skin] = &[
    Skin {
        id: "aero",
        name: "Frutiger Aero",
        about: "Blue sky, green hills, soap bubbles and glossy glass",
        base: Some([0xe4, 0xf3, 0xfb]),
        accent: Some([0x0a, 0x78, 0xcc]),
        gradient: Some([[0x8f, 0xd2, 0xfa], [0xd6, 0xf5, 0xc4]]),
        round: 0.9,
        style: Some(Style::Aero),
    },
    Skin {
        id: "liquid",
        name: "Liquid Glass",
        about: "Quiet, clear glass over soft blue",
        base: Some([0x1b, 0x1f, 0x2a]),
        accent: Some([0x0a, 0x7c, 0xf5]),
        gradient: Some([[0x2a, 0x40, 0x66], [0x17, 0x21, 0x3d]]),
        round: 1.8,
        style: Some(Style::Liquid),
    },
    Skin {
        id: "y2k",
        name: "Y2K Chrome",
        about: "Liquid metal, gel buttons and sparkles",
        base: Some([0xe6, 0xea, 0xf5]),
        accent: Some([0x6a, 0x4d, 0xf0]),
        gradient: Some([[0xc4, 0xd0, 0xee], [0xf2, 0xea, 0xfa]]),
        round: 1.7,
        style: Some(Style::Chrome),
    },
    Skin {
        id: "retro95",
        name: "Retro 95",
        about: "Chunky grey windows over a pixel sky",
        base: Some([0xe9, 0xe7, 0xe2]),
        accent: Some([0x10, 0x20, 0x90]),
        gradient: Some([[0x5a, 0xa0, 0xdc], [0xc8, 0xe2, 0xf6]]),
        round: 0.0,
        style: Some(Style::Retro),
    },
    Skin {
        id: "lava",
        name: "Lava Lamp",
        about: "Warm wax rising slowly, and buttons like jelly",
        base: Some([0x2c, 0x12, 0x28]),
        accent: Some([0xff, 0x8a, 0x30]),
        gradient: Some([[0x4a, 0x10, 0x40], [0x8a, 0x24, 0x30]]),
        round: 2.0,
        style: Some(Style::Lava),
    },
    Skin {
        id: "koi",
        name: "Koi Pond",
        about: "A dark pond in a hotel lobby: click the water to feed the koi",
        base: Some([0x0d, 0x17, 0x1a]),
        accent: Some([0xd8, 0xa6, 0x5a]),
        gradient: Some([[0x0c, 0x2c, 0x30], [0x07, 0x14, 0x18]]),
        round: 1.1,
        style: Some(Style::Koi),
    },
    Skin { id: "classic", name: "Classic", about: "Plain and dark, or whatever you make of it", base: None, accent: None, gradient: None, round: 1.0, style: None },
];

/// A skin by its name in the settings (the usual one, if a newer Hearth wrote something else there).
pub fn skin(id: &str) -> &'static Skin {
    SKINS.iter().find(|s| s.id == id).unwrap_or(&SKINS[0])
}

impl Skin {
    /// Its colours, perhaps with another accent. `works`: the graphics card draws the rest.
    fn look(&self, accent: Option<[u8; 3]>, works: bool) -> Look {
        Look { base: self.base, accent: accent.or(self.accent), gradient: self.gradient.filter(|_| !works), dim: 0, ..Default::default() }
    }

    pub(super) fn theme(&self, accent: Option<[u8; 3]>) -> Theme {
        // Worked out from Hearth's own, not from whichever skin is on now.
        let before = theme::replace_skin(HEARTH);
        let t = Theme::from_look(&self.look(accent, true));
        theme::replace_skin(before);
        if self.style.is_none() {
            return t;
        }
        // Quiet text has more to stand out from here, and no two surfaces may have the same colour.
        Theme { round: self.round, styled: true, over_background: true, muted: mix(t.muted, t.text, 0.45), hover: theme::mark(t.hover, 4), ..t }
    }
}

pub fn theme_of(s: &Settings, works: bool) -> Theme {
    if skin(&s.app_skin).style.is_none() {
        return s.classic.theme(s.app_accent);
    }
    let t = skin(&s.app_skin).theme(s.app_accent);
    Theme { styled: t.styled && works, ..t }
}

/// What a server chose, on top of the app's skin: all of the skin if it chose nothing, and the
/// skin with its accent if it chose only that.
pub fn over_skin(look: Look, s: &Settings, works: bool) -> Look {
    if look.base.is_some() || look.has_background() || effects::known(&look.effect) {
        return look;
    }
    if skin(&s.app_skin).style.is_none() {
        return s.classic.background(look.accent);
    }
    skin(&s.app_skin).look(look.accent.or(s.app_accent), works)
}

impl HearthApp {
    /// Change how the app looks, from now on.
    fn set_skin(&mut self, ctx: &egui::Context, id: &str) {
        if self.settings.app_skin != id {
            self.settings.app_skin = id.to_string();
            // An accent goes with the skin it was picked for.
            self.settings.app_accent = None;
        }
        self.show_skin();
        self.apply_sizes(ctx);
        self.settings.save();
        ctx.request_repaint();
    }

    pub(super) fn show_skin(&self) {
        theme_of(&self.settings, self.material.works()).set_skin();
    }

    /// The style everything on screen is drawn in, if there is one.
    pub(super) fn style_now(&self) -> Option<Style> {
        if !self.material.works() {
            // (It may just have turned out.)
            self.show_skin();
            return None;
        }
        skin(&self.settings.app_skin).style.filter(|_| theme().styled && theme().over_background)
    }

    /// A letter that was caught in the Retro 95 sky.
    pub(super) fn letter_window(&mut self, ctx: &egui::Context) {
        let Some(n) = self.letter else { return };
        let (title, text) = toys::LETTERS[n % toys::LETTERS.len()];
        let mut open = self.style_now() == Some(Style::Retro);
        let mut close = false;
        egui::Window::new("You've got mail!").id(egui::Id::unique("letter")).open(&mut open).collapsible(false).resizable(false).default_width(320.0).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.label(RichText::new("From: Hearth").size(12.0).color(c_muted()));
            ui.label(RichText::new(title).size(16.0).strong());
            ui.add_space(6.0);
            ui.label(text);
            ui.add_space(10.0);
            close = ui.button("OK").clicked();
        });
        if close || !open {
            self.letter = None;
            self.material.letter_read();
        }
    }

    /// The skins as moving pictures, in Settings → Appearance.
    pub(super) fn skin_cards(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut pick = None;
        let moving = self.moving(&ctx);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
            for s in SKINS {
                let on = s.id == skin(&self.settings.app_skin).id;
                let t = if s.style.is_none() { self.settings.classic.theme(None) } else { s.theme(if on { self.settings.app_accent } else { None }) };
                let (rect, resp) = ui.allocate_exact_size(vec2(188.0, 118.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, s.name));
                let pic = Rect::from_min_size(rect.min, vec2(rect.width(), 94.0));
                let p = ui.painter();
                let [a, b] = s.gradient.map_or([t.main, t.main], |g| g.map(from_rgb));
                p.add(pics::rounded(pic, 0.0, None, |q| (pos2(0.0, 0.0), mix(a, b, (q.y - pic.top()) / pic.height()))));
                if let Some(style) = s.style {
                    self.material.sample(ui, pic, style, moving);
                }
                let round = |r: f32| CornerRadius::same((r * t.round) as u8);
                let card = Rect::from_center_size(pic.center(), vec2(118.0, 54.0));
                p.rect(card, round(7.0), t.card.gamma_multiply(0.80), Stroke::new(1.0, t.text.gamma_multiply(0.25)), egui::StrokeKind::Inside);
                p.rect_filled(Rect::from_min_size(card.min + vec2(11.0, 11.0), vec2(58.0, 5.0)), round(2.0), t.text);
                p.rect_filled(Rect::from_min_size(card.min + vec2(11.0, 21.0), vec2(40.0, 4.0)), round(2.0), t.muted);
                p.rect_filled(Rect::from_min_size(card.right_bottom() - vec2(45.0, 22.0), vec2(34.0, 12.0)), round(6.0), t.accent);
                if on || resp.hovered() || resp.has_focus() {
                    p.rect_stroke(pic, CornerRadius::same(2), Stroke::new(2.5, if on { c_accent() } else { c_muted() }), egui::StrokeKind::Outside);
                }
                p.text(pos2(rect.left() + 2.0, rect.bottom() - 11.0), Align2::LEFT_CENTER, s.name, FontId::proportional(13.5), if on { c_accent() } else { c_text() });
                if resp.on_hover_text(s.about).clicked() {
                    pick = Some(s.id);
                }
            }
        });
        if let Some(id) = pick {
            self.set_skin(&ctx, id);
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Only you see this. The 🎨 button at the bottom left switches too.").size(11.5).color(c_muted()));
        if skin(&self.settings.app_skin).style.is_none() {
            self.classic_controls(ui);
            return;
        }
        ui.horizontal(|ui| {
            ui.label("Accent colour");
            let now = theme().accent;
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
                assert!(contrast(t.text, on) >= 7.0, "{}: text {}", s.id, contrast(t.text, on));
                assert!(contrast(t.muted, on) >= if s.style.is_some() { 5.0 } else { 3.0 }, "{}: muted {}", s.id, contrast(t.muted, on));
            }
            assert_eq!(SKINS.iter().filter(|o| o.id == s.id).count(), 1);
            // What's drawn is the skin as it was made.
            t.set_skin();
            assert_eq!(Theme::from_look(&s.look(None, true)), t, "{}", s.id);
            HEARTH.set_skin();
        }
        assert_eq!(skin("classic").theme(None), HEARTH);
        assert_eq!(skin(DEFAULT).id, DEFAULT);
        assert_eq!(skin("from the future").id, DEFAULT);
    }

    #[test]
    fn servers_keep_their_own_look() {
        let s = Settings { app_skin: "liquid".into(), ..Default::default() };
        let red = Look { base: Some([40, 0, 0]), ..Default::default() };
        assert_eq!(over_skin(red.clone(), &s, true), red);
        assert_eq!(over_skin(Look::default(), &s, true), skin("liquid").look(None, true));
        assert_eq!(over_skin(Look { accent: Some([1, 2, 3]), ..Default::default() }, &s, true).accent, Some([1, 2, 3]));
        // And aren't drawn in the app's material, while plain profiles are.
        theme_of(&s, true).set_skin();
        assert!(!Theme::from_look(&red).styled);
        assert!(Theme::from_look(&Look::default()).styled);
        assert!(!theme_of(&s, false).styled);
        HEARTH.set_skin();
    }
}
