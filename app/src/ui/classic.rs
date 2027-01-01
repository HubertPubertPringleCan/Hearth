//! The Classic look, made your own: every colour, the background, corners, outlines, the font and
//! how large and how close together everything is. In Settings → Appearance, while Classic is on.

use super::pics::Target;
use super::*;
use crate::proto::Look;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Classic {
    /// The page colour and accent, which the other colours follow from, and the background.
    pub look: Look,
    /// Parts with a colour of their own, by their name in `PARTS`.
    pub colors: BTreeMap<String, [u8; 3]>,
    /// All in percent of what Hearth has by itself.
    pub round: u16,
    pub space: u16,
    pub text: u16,
    pub zoom: u16,
    /// How solid panels are over a background, in percent.
    pub solid: u8,
    /// How thick the outline of buttons, cards and text boxes is.
    pub edge: f32,
    /// How round pictures of people are, in percent (0: square).
    pub people: u8,
    /// A font of this computer: its name and file. None: Hearth's own.
    pub font: Option<Font>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Font {
    pub name: String,
    pub file: String,
    pub index: u32,
}

/// A Classic look kept under a name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Saved {
    pub name: String,
    pub classic: Classic,
}

/// Keep a look under a name, in place of the one that had it.
fn save_as(all: &mut Vec<Saved>, name: &str, classic: &Classic) {
    let s = Saved { name: name.to_string(), classic: classic.clone() };
    match all.iter_mut().find(|o| o.name == name) {
        Some(o) => *o = s,
        None => all.push(s),
    }
}

/// A name no saved look has yet.
fn free_name(all: &[Saved]) -> String {
    (1..).map(|i| format!("My look {i}")).find(|n| all.iter().all(|s| s.name != *n)).unwrap()
}

/// The fixed-width font Hearth brings along.
const MONO: &str = "Hack";

impl Default for Classic {
    fn default() -> Self {
        Classic { look: Look::default(), colors: BTreeMap::new(), round: 100, space: 100, text: 100, zoom: 100, solid: 86, edge: 0.0, people: 100, font: None }
    }
}

type Part = (&'static str, &'static str, &'static str, fn(&mut Theme) -> &mut Color32);

/// What can have a colour of its own: (group, name in the settings, what it's called, where it is).
const PARTS: &[(&str, &[Part])] = &[
    (
        "SURFACES",
        &[
            ("rail", "Server bar", "The narrow bar at the far left", |t| &mut t.rail),
            ("side", "Channel list and top bar", "Also the list of people", |t| &mut t.side),
            ("main", "Page and chat", "What you read on", |t| &mut t.main),
            ("panel", "Your corner", "Your name and buttons at the bottom left", |t| &mut t.panel),
            ("card", "Cards and windows", "Also menus", |t| &mut t.card),
            ("title", "Window titles", "The bar at the top of a window", |t| &mut t.title),
            ("stage", "Behind streams and calls", "", |t| &mut t.stage),
        ],
    ),
    (
        "TEXT",
        &[
            ("text", "Text", "", |t| &mut t.text),
            ("muted", "Quiet text", "Hints, times and headings", |t| &mut t.muted),
            ("link", "Links", "", |t| &mut t.link),
        ],
    ),
    (
        "BUTTONS AND BOXES",
        &[
            ("accent", "Main buttons", "Also what's switched on", |t| &mut t.accent),
            ("on_accent", "Text on main buttons", "", |t| &mut t.on_accent),
            ("button", "Other buttons", "", |t| &mut t.button),
            ("hover", "Under the pointer", "Buttons and rows you point at, and the open channel", |t| &mut t.hover),
            ("accent_dark", "Selected", "Selected text, tabs and pressed buttons", |t| &mut t.accent_dark),
            ("input", "Text boxes", "", |t| &mut t.input),
        ],
    ),
    (
        "LINES AND SIGNALS",
        &[
            ("line", "Dividing lines", "", |t| &mut t.line),
            ("outline", "Outlines", "Around windows, and around buttons and cards if they have one", |t| &mut t.outline),
            ("live", "Live, errors and leaving", "", |t| &mut t.live),
            ("go", "Joining", "Buttons that join a call", |t| &mut t.go),
            ("green", "Online", "People who are there, and things that work", |t| &mut t.green),
        ],
    ),
];

impl Classic {
    pub fn theme(&self, accent: Option<[u8; 3]>) -> Theme {
        let before = theme::replace_skin(HEARTH);
        let mut t = Theme::from_look(&Look { base: self.look.base, accent: self.look.accent.or(accent), ..Default::default() });
        theme::replace_skin(before);
        for (name, .., place) in PARTS.iter().flat_map(|g| g.1) {
            if let Some(c) = self.colors.get(*name) {
                *place(&mut t) = theme::from_rgb(*c);
            }
        }
        t.round = self.round.min(300) as f32 / 100.0;
        t.solid = self.solid.min(100) as f32 / 100.0;
        t.edge = if self.edge.is_finite() { self.edge.clamp(0.0, 4.0) } else { 0.0 };
        t.people = self.people.min(100) as f32 / 100.0;
        t
    }

    /// The background alone: the colours are in the theme.
    pub fn background(&self, accent: Option<[u8; 3]>) -> Look {
        Look { base: None, accent, ..self.look.clone() }
    }

    fn sizes(&self) -> (f32, f32, f32) {
        (self.space.clamp(50, 200) as f32 / 100.0, self.text.clamp(70, 160) as f32 / 100.0, self.zoom.clamp(70, 180) as f32 / 100.0)
    }

    /// Where text can hardly be read.
    fn faint(t: &Theme) -> Vec<String> {
        let on = [("Page and chat", t.main), ("Channel list and top bar", t.side), ("Cards and windows", t.card), ("Text boxes", t.input), ("Other buttons", t.button)];
        let mut out: Vec<String> = on.iter().filter(|o| theme::contrast(t.text, o.1) < 3.0).map(|o| format!("Text on {}", o.0)).collect();
        if theme::contrast(t.on_accent, t.accent) < 2.0 {
            out.push("Text on Main buttons".into());
        }
        out
    }
}

/// The fonts of this computer: one ordinary cut of each.
fn fonts() -> &'static [Font] {
    static ALL: OnceLock<Vec<Font>> = OnceLock::new();
    ALL.get_or_init(|| {
        let out = std::process::Command::new("fc-list").args(["-f", "%{family[0]}\t%{style[0]}\t%{index}\t%{file}\n"]).output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        read_fonts(&text)
    })
}

fn read_fonts(text: &str) -> Vec<Font> {
    let mut all: BTreeMap<String, (u8, Font)> = BTreeMap::new();
    for l in text.lines() {
        let v: Vec<&str> = l.split('\t').collect();
        let [name, cut, index, file] = v[..] else { continue };
        let ending = file.rsplit('.').next().unwrap_or_default().to_lowercase();
        if name.is_empty() || name.starts_with('.') || name.contains("Emoji") || !["ttf", "otf", "ttc", "otc"].contains(&ending.as_str()) {
            continue;
        }
        let rank = match cut {
            "Regular" | "Book" | "Roman" | "Normal" => 0,
            "Medium" | "Light" | "" => 1,
            _ => 2,
        };
        // (The upper half is which ready-made variation it is.)
        let f = Font { name: name.into(), file: file.into(), index: index.parse::<u32>().unwrap_or(0) & 0xffff };
        if all.get(name).is_none_or(|o| rank < o.0) {
            all.insert(name.into(), (rank, f));
        }
    }
    all.into_values().filter(|f| f.0 < 2).map(|f| f.1).collect()
}

fn part_row(ui: &mut Ui, classic: &mut Classic, now: &mut Theme, part: &Part) -> bool {
    let (name, label, about, place) = part;
    let mut changed = false;
    ui.horizontal(|ui| {
        let c = *place(now);
        let mut rgb = classic.colors.get(*name).copied().unwrap_or([c.r(), c.g(), c.b()]);
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            classic.colors.insert(name.to_string(), rgb);
            changed = true;
        }
        let r = ui.label(*label);
        if !about.is_empty() {
            r.on_hover_text(*about);
        }
        if classic.colors.contains_key(*name) && ui.small_button("Automatic").clicked() {
            classic.colors.remove(*name);
            changed = true;
        }
    });
    changed
}

impl HearthApp {
    /// How large and how close together things are, and the font: for the skin that's on.
    pub(super) fn apply_sizes(&self, ctx: &egui::Context) {
        let usual = Classic::default();
        let c = if skins::skin(&self.settings.app_skin).id == "classic" { &self.settings.classic } else { &usual };
        set_sizes(ctx, c);
    }

    /// The looks you saved, and saving the one that's on.
    fn saved_looks(&mut self, ui: &mut Ui, c: &mut Classic) {
        section_label(ui, "YOUR OWN");
        let all = self.settings.classic_saved.clone();
        let (mut replace, mut delete) = (None, None);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, s) in all.iter().enumerate() {
                let t = s.classic.theme(None);
                let on = s.classic == *c;
                let (rect, resp) = ui.allocate_exact_size(vec2(118.0, 52.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &s.name));
                let look = Look { base: Some([t.main.r(), t.main.g(), t.main.b()]), effect: String::new(), ..s.classic.look.clone() };
                self.paint_look(ui, rect, &look, 8.0);
                ui.painter().circle_filled(rect.left_top() + vec2(16.0, 17.0), 6.0, t.accent);
                let name = egui::WidgetText::from(RichText::new(&s.name).size(12.0).color(t.text)).into_galley(ui, Some(egui::TextWrapMode::Truncate), 100.0, FontId::proportional(12.0));
                ui.painter().galley(egui::pos2(rect.left() + 9.0, rect.bottom() - 7.0 - name.size().y), name, t.text);
                if on || resp.hovered() || resp.has_focus() {
                    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(2.0, if on { c_accent() } else { c_muted() }), egui::StrokeKind::Outside);
                }
                // (After the card, so that it lies on top of it.)
                let dots = ui.interact(egui::Rect::from_min_size(rect.right_top() + vec2(-30.0, 4.0), vec2(26.0, 22.0)), resp.id.with("more"), Sense::click());
                dots.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("More about {}", s.name)));
                if dots.hovered() || dots.has_focus() {
                    ui.painter().rect_filled(dots.rect, CornerRadius::same(5), t.text.gamma_multiply(0.2));
                }
                for k in [-1.0, 0.0, 1.0] {
                    ui.painter().circle_filled(dots.rect.center() + vec2(k * 5.0, 0.0), 1.6, t.text);
                }
                egui::Popup::menu(&dots).show(|ui| {
                    if ui.add_enabled(!on, egui::Button::new("Replace with what's on now")).clicked() {
                        replace = Some(s.name.clone());
                    }
                    if ui.button(RichText::new("Delete").color(c_live())).clicked() {
                        delete = Some(i);
                    }
                });
                if resp.on_hover_text(&s.name).clicked() {
                    *c = s.classic.clone();
                }
            }
        });
        let id = egui::Id::unique("classic-name");
        let mut name: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        ui.horizontal(|ui| {
            let hint = free_name(&all);
            let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text(&hint).char_limit(40).desired_width(190.0));
            let known = all.iter().any(|s| s.name == name.trim());
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button(if known { "Replace that one" } else { "Save this look" }).clicked() || enter {
                replace = Some(if name.trim().is_empty() { hint } else { name.trim().to_string() });
                name.clear();
            }
        });
        ui.data_mut(|d| d.insert_temp(id, name));
        if let Some(n) = &replace {
            save_as(&mut self.settings.classic_saved, n, c);
            self.toast(format!("Saved as “{n}”."));
        }
        if let Some(i) = delete {
            self.settings.classic_saved.remove(i);
        }
        if replace.is_some() || delete.is_some() {
            self.settings.save();
        }
    }

    /// All there is to change about Classic.
    pub(super) fn classic_controls(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let before = self.settings.classic.clone();
        let mut c = before.clone();
        // An accent from before there was all this.
        if let Some(a) = self.settings.app_accent.take() {
            c.look.accent.get_or_insert(a);
        }
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.label("Everything about Classic can be changed. You see it at once.");
            // In fixed colours, so it can be found whatever the others have become.
            let b = egui::Button::new(RichText::new("Reset Classic").color(Color32::WHITE)).fill(Color32::from_rgb(0x50, 0x52, 0x5a));
            reset = ui.add_enabled(c != Classic::default(), b).clicked();
        });
        let mut now = theme::theme_of_skin();
        for f in Classic::faint(&now) {
            ui.label(RichText::new(format!("⚠ Hard to read: {f}")).color(c_live()));
        }
        ui.add_space(8.0);
        if looks::ready_made(ui, &mut c.look) {
            // It's meant as a whole.
            c.colors.clear();
        }
        ui.add_space(12.0);
        self.saved_looks(ui, &mut c);
        ui.add_space(12.0);
        self.look_details(ui, &mut c.look, Target::AppBackground);
        if c.look.has_background() || effects::known(&c.look.effect) {
            ui.horizontal(|ui| {
                ui.label("Solid panels");
                ui.add(egui::Slider::new(&mut c.solid, 0..=100).suffix(" %")).on_hover_text("How much of the background the panels hide");
            });
        }
        ui.add_space(12.0);
        ui.label(RichText::new("The colours below follow from Theme and Accent until you choose your own.").size(11.5).color(c_muted()));
        for (group, parts) in PARTS {
            ui.add_space(8.0);
            section_label(ui, group);
            for p in *parts {
                part_row(ui, &mut c, &mut now, p);
            }
        }
        ui.add_space(12.0);
        section_label(ui, "SHAPES");
        egui::Grid::new("classic-shapes").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
            ui.label("Round corners");
            ui.add(egui::Slider::new(&mut c.round, 0..=250).suffix(" %"));
            ui.end_row();
            ui.label("Outlines");
            ui.add(egui::Slider::new(&mut c.edge, 0.0..=4.0).step_by(0.5).fixed_decimals(1).suffix(" px"));
            ui.end_row();
            ui.label("Round pictures of people");
            ui.add(egui::Slider::new(&mut c.people, 0..=100).suffix(" %"));
            ui.end_row();
        });
        ui.add_space(12.0);
        section_label(ui, "TEXT AND SIZE");
        // Sizes take effect on letting go: the slider would run away from under the pointer.
        let id = egui::Id::unique("classic-sizes");
        let mut sizes: [u16; 3] = ui.data(|d| d.get_temp(id)).unwrap_or([c.text, c.space, c.zoom]);
        let mut dragging = false;
        egui::Grid::new("classic-sizes").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
            ui.label("Font");
            let name = c.font.as_ref().map_or("Hearth's own", |f| f.name.as_str()).to_string();
            egui::ComboBox::from_id_salt("classic-font").selected_text(name).width(220.0).height(300.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut c.font, None, "Hearth's own");
                ui.selectable_value(&mut c.font, Some(Font { name: MONO.into(), ..Default::default() }), "Typewriter");
                for f in fonts() {
                    ui.selectable_value(&mut c.font, Some(f.clone()), &f.name);
                }
            });
            ui.end_row();
            for (i, (label, range)) in [("Size of text", 70..=160), ("Room between things", 50..=200), ("Size of everything", 70..=180)].into_iter().enumerate() {
                ui.label(label);
                let r = ui.add(egui::Slider::new(&mut sizes[i], range).step_by(5.0).suffix(" %"));
                dragging |= r.dragged() || r.has_focus() && ui.input(|i| i.pointer.any_down());
                ui.end_row();
            }
        });
        if dragging {
            ui.data_mut(|d| d.insert_temp(id, sizes));
        } else {
            [c.text, c.space, c.zoom] = sizes;
            ui.data_mut(|d| d.remove::<[u16; 3]>(id));
        }
        if reset {
            c = Classic::default();
        }
        if c != before {
            self.settings.classic = c;
            self.show_skin();
            self.apply_sizes(&ctx);
            self.unsaved = Some(Instant::now());
            ctx.request_repaint();
        }
    }
}

/// What was last put to use, so that fonts aren't loaded again for nothing.
pub fn set_sizes(ctx: &egui::Context, c: &Classic) {
    let (space, text, zoom) = c.sizes();
    let id = egui::Id::unique("sizes-in-use");
    let (font, old): (Option<(Option<Font>, f32)>, Option<f32>) = ctx.data(|d| (d.get_temp(id), d.get_temp(id.with("zoom"))));
    if font.as_ref() != Some(&(c.font.clone(), text)) {
        emoji::install_fonts(ctx, load_font(c.font.as_ref()), text);
        ctx.data_mut(|d| d.insert_temp(id, (c.font.clone(), text)));
    }
    // (Ctrl and + change this as well: left alone unless it was set here.)
    if old.unwrap_or(1.0) != zoom {
        ctx.set_zoom_factor(zoom);
        ctx.data_mut(|d| d.insert_temp(id.with("zoom"), zoom));
    }
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = (vec2(8.0, 6.0) * space).round();
        s.spacing.button_padding = (vec2(10.0, 5.0) * space).round();
        s.spacing.interact_size.y = 26.0 * (1.0 + (space - 1.0) * 0.5) * text.max(1.0);
        s.spacing.interact_size.y = s.spacing.interact_size.y.round();
    });
}

/// A font's data, if it can be used. A broken one must not keep Hearth from starting.
fn load_font(f: Option<&Font>) -> Option<egui::FontData> {
    let f = f?;
    if f.file.is_empty() {
        return egui::FontDefinitions::default().font_data.get(MONO).map(|d| {
            let mut d = (**d).clone();
            // A little smaller, so that it takes about as much room as the usual one.
            d.tweak.scale = 0.88;
            d
        });
    }
    let mut data = egui::FontData::from_owned(std::fs::read(&f.file).ok()?);
    data.index = f.index;
    let tried = data.clone();
    let fine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut d = egui::FontDefinitions::empty();
        d.font_data.insert("try".into(), std::sync::Arc::new(tried));
        for k in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            d.families.insert(k, vec!["try".into()]);
        }
        let mut fonts = egui::epaint::text::Fonts::new(Default::default(), d);
        fonts.with_pixels_per_point(1.0).layout_no_wrap("Hearth".into(), FontId::proportional(14.0), Color32::WHITE).size().x > 1.0
    }));
    if !matches!(fine, Ok(true)) {
        crate::settings::log_line(&format!("the font {} can't be used", f.name));
        return None;
    }
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_can_have_its_own_colour() {
        assert_eq!(Classic::default().theme(None), HEARTH);
        let mut seen = std::collections::HashSet::new();
        for (name, .., place) in PARTS.iter().flat_map(|g| g.1) {
            assert!(seen.insert(*name));
            let mut c = Classic::default();
            c.colors.insert(name.to_string(), [1, 2, 3]);
            let mut t = c.theme(None);
            assert_eq!(*place(&mut t), Color32::from_rgb(1, 2, 3), "{name}");
            // Nothing else changed.
            *place(&mut t) = *place(&mut HEARTH.clone());
            assert_eq!(t, HEARTH, "{name}");
        }
    }

    #[test]
    fn it_is_drawn_as_it_was_made() {
        let mut s = Settings { app_skin: "classic".into(), ..Default::default() };
        s.classic.look = Look { base: Some([30, 40, 70]), accent: Some([250, 200, 0]), gradient: Some([[1, 2, 3], [4, 5, 6]]), ..Default::default() };
        s.classic.colors.insert("accent_dark".into(), [9, 9, 9]);
        s.classic.colors.insert("on_accent".into(), [7, 7, 7]);
        let t = skins::theme_of(&s, true);
        t.set_skin();
        let look = skins::over_skin(Look::default(), &s, true);
        assert!(look.has_background());
        assert_eq!(Theme::from_look(&look), Theme { over_background: true, ..t });
        // Another page colour: a server's. Nothing of mine may make its text unreadable.
        let t = Theme::from_look(&Look { base: Some([240, 240, 240]), ..Default::default() });
        for on in [t.main, t.button, t.input, t.title, t.card] {
            assert!(theme::contrast(t.text, on) > 4.5);
        }
        HEARTH.set_skin();
    }

    #[test]
    fn looks_are_kept_by_name() {
        let mut all = vec![];
        let (a, b) = (Classic::default(), Classic { round: 0, ..Default::default() });
        assert_eq!(free_name(&all), "My look 1");
        save_as(&mut all, "My look 1", &a);
        save_as(&mut all, "Cosy", &a);
        assert_eq!(free_name(&all), "My look 2");
        save_as(&mut all, "Cosy", &b);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].classic, b);
        let s = Settings { classic_saved: all.clone(), ..Default::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.classic_saved, all);
    }

    #[test]
    fn it_survives_being_saved_and_nonsense() {
        let mut c = Classic { round: 9999, edge: f32::NAN, zoom: 0, font: Some(Font { name: "x".into(), file: "/nowhere".into(), index: 0 }), ..Default::default() };
        c.colors.insert("from the future".into(), [1, 2, 3]);
        let t = c.theme(None);
        assert!(t.round <= 3.0 && t.edge == 0.0 && c.sizes().2 >= 0.7);
        assert!(load_font(c.font.as_ref()).is_none());
        let bad = std::env::temp_dir().join(format!("hearth-font-{}.ttf", std::process::id()));
        std::fs::write(&bad, b"not a font").unwrap();
        assert!(load_font(Some(&Font { name: "bad".into(), file: bad.to_string_lossy().into(), index: 0 })).is_none());
        std::fs::remove_file(bad).unwrap();
        c.edge = 1.5;
        let back: Classic = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        assert_eq!(serde_json::from_str::<Classic>("{}").unwrap(), Classic::default());
    }

    #[test]
    fn one_ordinary_cut_of_each_font_is_offered() {
        let f = read_fonts("A\tBold\t0\t/a-b.ttf\nA\tRegular\t65536\t/a.ttf\nB\tBold\t0\t/b.ttf\nC\tBook\t1\t/c.ttc\nD\tRegular\t0\t/d.pcf.gz\nNoto Color Emoji\tRegular\t0\t/e.ttf\nbroken");
        assert_eq!(f.iter().map(|f| (f.name.as_str(), f.file.as_str(), f.index)).collect::<Vec<_>>(), [("A", "/a.ttf", 0), ("C", "/c.ttc", 1)]);
    }
}
