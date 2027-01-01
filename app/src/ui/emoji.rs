//! Emojis: coloured ones in names and messages, the picker, and custom emojis and stickers from
//! your own collection or the server's.

use super::*;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{pos2, FontFamily, Id, Key, Rect, TextEdit};
use std::sync::OnceLock;

/// One of the standard emojis.
pub struct Emoji {
    pub text: &'static str,
    pub name: &'static str,
    words: &'static str,
}

/// All standard emojis, by category.
pub fn all() -> &'static [(&'static str, Vec<Emoji>)] {
    static ALL: OnceLock<Vec<(&'static str, Vec<Emoji>)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out: Vec<(&'static str, Vec<Emoji>)> = Vec::new();
        for l in include_str!("../../data/emoji.txt").lines().filter(|l| !l.starts_with('#')) {
            if let Some(c) = l.strip_prefix("= ") {
                out.push((c, Vec::new()));
                continue;
            }
            let mut f = l.split('\t');
            if let (Some(text), Some(name), Some((_, list))) = (f.next(), f.next(), out.last_mut()) {
                list.push(Emoji { text, name, words: f.next().unwrap_or("") });
            }
        }
        out
    })
}

fn flat() -> impl Iterator<Item = &'static Emoji> {
    all().iter().flat_map(|c| &c.1)
}

/// ":red_heart:" for "red heart".
fn short_name(e: &Emoji) -> String {
    clean_emoji_name(e.name)
}

/// The standard emoji written as `:name:`.
fn by_short_name(name: &str) -> Option<&'static str> {
    static MAP: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| flat().map(|e| (short_name(e), e.text)).collect()).get(name).copied()
}

/// How many emojis a text consists of, if it's nothing else.
fn only_emojis(text: &str) -> Option<usize> {
    static SET: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
    let set = SET.get_or_init(|| flat().map(|e| e.text).collect());
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let (mut i, mut n) = (0, 0);
    while i < chars.len() {
        if chars[i] == PLACE {
            i += 1;
        } else {
            let len = (1..=(chars.len() - i).min(10)).rev().find(|l| set.contains(chars[i..i + l].iter().collect::<String>().as_str()))?;
            i += len;
        }
        n += 1;
    }
    (n > 0).then_some(n)
}

/// Where the fonts for coloured emojis usually are.
const COLOR_FONTS: &[&str] = &[
    "/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf",
    "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/twemoji/Twemoji.ttf",
];

/// Text people wrote (names, messages): emojis are in colour.
pub fn people(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("people".into()))
}

pub fn person_text(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(people(size))
}

/// `mono`: everything in the fixed-width font, for skins that look like a terminal.
pub fn install_fonts(ctx: &egui::Context, mono: bool) {
    let mut fonts = egui::FontDefinitions::default();
    if mono {
        if let Some(hack) = fonts.font_data.get("Hack").cloned() {
            // A little smaller, so that it takes about as much room as the usual one.
            let mut small = (*hack).clone();
            small.tweak.scale = 0.88;
            fonts.font_data.insert("hack-small".into(), Arc::new(small));
            fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "hack-small".into());
        }
    }
    let usual = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut names = usual.clone();
    let font = COLOR_FONTS.iter().map(PathBuf::from).find(|p| p.exists()).or_else(|| {
        let o = std::process::Command::new("fc-match").args(["-f", "%{file}", "emoji"]).output().ok()?;
        Some(PathBuf::from(String::from_utf8(o.stdout).ok()?.trim())).filter(|p| p.to_string_lossy().to_lowercase().contains("emoji"))
    });
    if let Some(bytes) = font.and_then(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("color-emoji".into(), Arc::new(egui::FontData::from_owned(bytes)));
        names.insert(if mono { 2 } else { 1 }.min(names.len()), "color-emoji".into());
        // Buttons keep their plain symbols; only what those fonts lack comes from this one.
        for f in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(f).or_default().push("color-emoji".into());
        }
    }
    fonts.families.insert(FontFamily::Name("people".into()), names);
    ctx.set_fonts(fonts);
}

/// Stands in for a custom emoji while text is laid out.
const PLACE: char = '\u{2003}';

/// A text box an emoji can go into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Field {
    Name,
    Status,
    About,
    Composer(u32),
    /// Something worn on camera.
    Prop(usize),
}

impl Field {
    pub fn id(&self) -> Id {
        match self {
            Field::Name => Id::unique("profile-name"),
            Field::Status => Id::unique("profile-status"),
            Field::About => Id::unique("profile-about"),
            Field::Composer(ch) => Id::unique(("composer-text", *ch)),
            Field::Prop(i) => Id::unique(("camera-prop", *i)),
        }
    }
}

pub(super) struct Picker {
    pub field: Field,
    /// The corner of the button it was opened from.
    at: egui::Pos2,
    search: String,
    stickers: bool,
    fresh: bool,
}

#[derive(Clone)]
enum Cell {
    Standard(&'static Emoji),
    Custom(CustomEmoji),
}

enum Row {
    Head(String),
    Cells(Vec<Cell>),
}

impl HearthApp {
    /// The custom emojis (or stickers) at hand: your own, and this server's.
    pub(super) fn collections(&self, sticker: bool) -> Vec<(String, Vec<CustomEmoji>)> {
        let mine: Vec<_> = self.settings.emojis.iter().filter(|e| e.sticker == sticker).cloned().collect();
        let mut out = vec![("Yours".to_string(), mine)];
        if let Some(c) = self.client.as_ref().filter(|c| !c.is_dm()) {
            let s = c.shared.lock().unwrap();
            out.push((s.server_name.clone(), s.emojis.iter().filter(|e| e.sticker == sticker).cloned().collect()));
        }
        out.retain(|c| !c.1.is_empty());
        out
    }

    /// Get a text ready to send: standard `:names:` become emojis, custom ones are looked up.
    pub(super) fn with_emojis(&self, text: &str) -> (String, Vec<EmojiRef>) {
        let custom: Vec<CustomEmoji> = self.collections(false).into_iter().flat_map(|c| c.1).collect();
        let (mut out, mut refs, mut from) = (String::new(), Vec::<EmojiRef>::new(), 0);
        for (a, b, name) in emoji_names(text) {
            out.push_str(&text[from..a]);
            from = b;
            if let Some(e) = custom.iter().find(|e| e.name == name) {
                out.push_str(&text[a..b]);
                if !refs.iter().any(|r| r.name == name) && refs.len() < 50 {
                    refs.push(e.to_ref());
                }
            } else {
                out.push_str(by_short_name(name).unwrap_or(&text[a..b]));
            }
        }
        out.push_str(&text[from..]);
        (out, refs)
    }

    /// A message's text, with its custom emojis in place.
    pub(super) fn message_text(&mut self, ui: &mut Ui, text: &str, emojis: &[EmojiRef]) {
        let mut plain = String::new();
        let mut here: Vec<EmojiRef> = Vec::new();
        let mut from = 0;
        for (a, b, name) in emoji_names(text) {
            // One that can't be read stays as its name.
            if let Some(e) = emojis.iter().find(|e| e.name == name && !self.pic_bad(&e.id)) {
                plain.push_str(&text[from..a].replace(PLACE, " "));
                plain.push(PLACE);
                here.push(e.clone());
                from = b;
            }
        }
        plain.push_str(&text[from..].replace(PLACE, " "));
        let big = only_emojis(&plain).is_some_and(|n| n <= 8);
        let size = if big { 40.0 } else { 14.5 };
        if here.is_empty() {
            ui.add(egui::Label::new(person_text(plain, size)).wrap().selectable(true));
            return;
        }
        let side = if big { 44.0 } else { 22.0 };
        let em = ui.painter().layout_no_wrap(PLACE.to_string(), people(100.0), c_text()).size().x / 100.0;
        let holder = side / em.max(0.2);
        let normal = TextFormat { font_id: people(size), color: ui.visuals().text_color(), valign: egui::Align::Center, ..Default::default() };
        let place = TextFormat { font_id: people(holder), line_height: Some(side), ..normal.clone() };
        let mut job = LayoutJob::default();
        let mut rest = plain.as_str();
        while let Some(i) = rest.find(PLACE) {
            job.append(&rest[..i], 0.0, normal.clone());
            job.append(&rest[i..i + PLACE.len_utf8()], 0.0, place.clone());
            rest = &rest[i + PLACE.len_utf8()..];
        }
        job.append(rest, 0.0, normal);
        let (pos, galley, resp) = egui::Label::new(job).wrap().selectable(true).layout_in_ui(ui);
        let color = ui.visuals().text_color();
        egui::text_selection::LabelSelectionState::label_text_selection(ui, &resp, pos, galley.clone(), color, Stroke::NONE);
        let mut next = here.into_iter();
        for row in &galley.rows {
            for g in row.row.glyphs.iter().filter(|g| g.chr == PLACE) {
                let Some(e) = next.next() else { return };
                let x = pos.x + row.pos.x + g.pos.x + g.advance_width / 2.0;
                let y = pos.y + row.pos.y + row.row.size.y / 2.0;
                let r = Rect::from_center_size(pos2(x, y), vec2(side, side));
                self.paint_pic(ui, r, &e.id);
                if ui.rect_contains_pointer(r) {
                    resp.clone().on_hover_text(format!(":{}:", e.name));
                }
            }
        }
    }

    /// A picture fitted into `rect`, whole.
    pub(super) fn paint_pic(&mut self, ui: &Ui, rect: Rect, id: &str) {
        if !ui.is_rect_visible(rect) {
            return;
        }
        match self.pic(ui.ctx(), id) {
            Some(t) => {
                let s = t.resolution_vec2();
                let r = Rect::from_center_size(rect.center(), s * (rect.width() / s.x).min(rect.height() / s.y));
                ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(rect.shrink(rect.width() * 0.1), corner(4), c_input());
            }
        }
    }

    pub(super) fn emoji_button(&mut self, ui: &mut Ui, field: Field) {
        let r = ui.add(egui::Button::new(person_text("😊", 17.0)).min_size(vec2(30.0, 28.0)).frame(false)).on_hover_text("Emojis and stickers");
        if r.clicked() {
            self.picker = match self.picker.take() {
                Some(p) if p.field == field => None,
                _ => Some(Picker { field, at: r.rect.right_top(), search: String::new(), stickers: false, fresh: true }),
            };
        }
    }

    pub(super) fn open_picker(&mut self, field: Field, at: egui::Pos2) {
        self.picker = Some(Picker { field, at, search: String::new(), stickers: false, fresh: true });
    }

    /// Wear it on camera.
    fn wear(&mut self, i: usize, what: String) {
        let props = &mut self.settings.camera.props;
        match props.get_mut(i) {
            Some(p) => p.what = what,
            None => props.push(crate::camera::Prop { what, spot: crate::camera::Spot::Face, ..Default::default() }),
        }
        self.settings.save();
    }

    /// Put something into a text box, where the cursor is.
    pub(super) fn insert(&mut self, ctx: &egui::Context, field: Field, what: &str) {
        let (text, max) = match field {
            Field::Name => (&mut self.profile_draft.name, MAX_NAME),
            Field::Status => (&mut self.profile_draft.status, MAX_STATUS),
            Field::About => (&mut self.profile_draft.about, MAX_ABOUT),
            Field::Composer(_) => (&mut self.composer, 4000),
            Field::Prop(i) => return self.wear(i, what.to_string()),
        };
        let count = text.chars().count();
        if count + what.chars().count() > max {
            return;
        }
        let mut state = egui::text_edit::TextEditState::load(ctx, field.id()).unwrap_or_default();
        let at = state.cursor.char_range().map_or(count, |r| usize::from(r.primary.index).min(count));
        let byte = text.char_indices().nth(at).map_or(text.len(), |c| c.0);
        text.insert_str(byte, what);
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at + what.chars().count()))));
        state.store(ctx, field.id());
    }

    fn drawable_emojis(&self, ctx: &egui::Context) -> &'static std::collections::HashSet<&'static str> {
        static KNOWN: OnceLock<std::collections::HashSet<&'static str>> = OnceLock::new();
        KNOWN.get_or_init(|| ctx.fonts_mut(|f| flat().filter(|e| e.text.chars().next().is_some_and(|c| f.has_glyph(&people(20.0), c))).map(|e| e.text).collect()))
    }

    pub(super) fn picker_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.picker.take() else { return };
        const W: f32 = 372.0;
        const H: f32 = 400.0;
        const COLS: usize = 9;
        let screen = ctx.content_rect();
        // Above the button if there's room, else below.
        let y = if p.at.y - H - 40.0 > screen.top() { p.at.y - H - 48.0 } else { p.at.y + 34.0 };
        let at = pos2((p.at.x - W).max(screen.left() + 8.0), y.min(screen.bottom() - H - 40.0).max(screen.top() + 8.0));
        let composing = matches!(p.field, Field::Composer(_));
        let (mut picked, mut close, mut create, mut forget) = (None, false, false, None);
        let area = egui::Area::new(Id::unique("emoji-picker")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
            Frame::new().fill(c_card()).stroke(Stroke::new(1.0, c_line())).corner_radius(corner(12)).inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(W - 24.0);
                ui.set_height(H);
                if composing {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut p.stickers, false, "Emojis");
                        ui.selectable_value(&mut p.stickers, true, "Stickers");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            create = ui.button("+ Create").on_hover_text("Make an emoji or sticker from a picture or GIF").clicked();
                        });
                    });
                }
                let r = ui.add(TextEdit::singleline(&mut p.search).id(Id::unique("emoji-search")).hint_text("Search").desired_width(f32::INFINITY));
                if std::mem::take(&mut p.fresh) {
                    r.request_focus();
                }
                let find = p.search.trim().to_lowercase();
                let cols = if p.stickers { 3 } else { COLS };
                let side = (W - 24.0 - 14.0) / cols as f32;
                let mut rows: Vec<Row> = Vec::new();
                let mut add = |title: String, cells: Vec<Cell>| {
                    if !cells.is_empty() {
                        rows.push(Row::Head(title));
                        rows.extend(cells.chunks(cols).map(|c| Row::Cells(c.to_vec())));
                    }
                };
                if composing {
                    for (title, list) in self.collections(p.stickers) {
                        add(title, list.into_iter().filter(|e| e.name.contains(&find)).map(Cell::Custom).collect());
                    }
                }
                if !p.stickers {
                    if find.is_empty() {
                        let recent = self.settings.recent_emojis.iter().filter_map(|t| flat().find(|e| e.text == t)).take(COLS * 2);
                        add("Often used".into(), recent.map(Cell::Standard).collect());
                    }
                    // Newer emojis than this computer's font knows would be empty boxes.
                    let known = self.drawable_emojis(ui.ctx());
                    for (title, list) in all() {
                        let has = |e: &&Emoji| find.is_empty() || find.split_whitespace().all(|w| e.name.contains(w) || e.words.contains(w));
                        add(title.to_string(), list.iter().filter(has).filter(|e| known.contains(e.text)).map(Cell::Standard).collect());
                    }
                }
                if rows.is_empty() {
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| {
                        let t = if !find.is_empty() { "Nothing found." } else { "No stickers yet. Press Create to make one from a picture or GIF." };
                        ui.label(RichText::new(t).color(c_muted()));
                    });
                    return;
                }
                if r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    picked = rows.iter().find_map(|r| if let Row::Cells(c) = r { c.first().cloned() } else { None });
                }
                let resp = egui::ScrollArea::vertical().id_salt(("emoji-list", p.stickers)).auto_shrink([false; 2]).show_viewport(ui, |ui, view| {
                    let height = |r: &Row| if matches!(r, Row::Head(_)) { 26.0 } else { side };
                    ui.set_height(rows.iter().map(height).sum());
                    let top = ui.max_rect().min;
                    let mut y = 0.0;
                    for row in &rows {
                        let h = height(row);
                        let seen = y + h >= view.top() && y <= view.bottom();
                        match row {
                            _ if !seen => {}
                            Row::Head(t) => {
                                ui.painter().text(top + vec2(2.0, y + 16.0), Align2::LEFT_CENTER, t.to_uppercase(), people(11.0), c_muted());
                            }
                            Row::Cells(cells) => {
                                for (i, c) in cells.iter().enumerate() {
                                    let r = Rect::from_min_size(top + vec2(i as f32 * side, y), vec2(side, side));
                                    let name = match c {
                                        Cell::Standard(e) => e.name.to_string(),
                                        Cell::Custom(e) => format!(":{}:{}", e.name, if e.by_name.is_empty() { String::new() } else { format!("\nadded by {}", e.by_name) }),
                                    };
                                    let resp = ui.interact(r, ui.scope_id().with((y as i32, i)), Sense::click());
                                    if resp.hovered() {
                                        ui.painter().rect_filled(r.shrink(1.0), corner(6), c_hover());
                                    }
                                    match c {
                                        Cell::Standard(e) => {
                                            ui.painter().text(r.center(), Align2::CENTER_CENTER, e.text, people(side * 0.62), c_text());
                                        }
                                        Cell::Custom(e) => self.paint_pic(ui, r.shrink(if p.stickers { 6.0 } else { 5.0 }), &e.id),
                                    }
                                    let resp = resp.on_hover_text(name);
                                    if resp.clicked() {
                                        picked = Some(c.clone());
                                    }
                                    if let Cell::Custom(e) = c {
                                        resp.context_menu(|ui| {
                                            if ui.button("Remove").clicked() {
                                                forget = Some(e.clone());
                                                ui.close();
                                            }
                                            if !self.settings.emojis.iter().any(|x| x.id == e.id && x.sticker == e.sticker) && ui.button("Add to yours").clicked() {
                                                self.keep_emoji(e.clone());
                                                ui.close();
                                            }
                                        });
                                    }
                                }
                            }
                        }
                        y += h;
                    }
                });
                let _ = resp;
            });
        });
        close |= ctx.input(|i| i.key_pressed(Key::Escape));
        // Clicked somewhere else.
        close |= ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.response.rect.expand(4.0).contains(q) && !Rect::from_min_max(p.at - vec2(34.0, 4.0), p.at + vec2(4.0, 34.0)).contains(q)))
            && !egui::Popup::is_any_open(ctx);
        if let Some(e) = forget {
            self.remove_emoji(&e);
        }
        if create {
            self.open_maker(ctx, p.stickers);
            return;
        }
        let shift = ctx.input(|i| i.modifiers.shift);
        match picked {
            Some(Cell::Custom(e)) if matches!(p.field, Field::Prop(_)) => {
                if let Field::Prop(i) = p.field {
                    self.wear(i, format!("pic:{}", e.id));
                }
                close = true;
            }
            Some(Cell::Standard(e)) => {
                self.insert(ctx, p.field, e.text);
                self.settings.recent_emojis.retain(|t| t != e.text);
                self.settings.recent_emojis.insert(0, e.text.to_string());
                self.settings.recent_emojis.truncate(18);
                close |= !shift;
            }
            Some(Cell::Custom(e)) if e.sticker => {
                if let (Some(c), Field::Composer(channel)) = (&self.client, p.field) {
                    c.send(&C2S::Send { channel, text: format!(":{}:", e.name), emojis: Vec::new(), sticker: Some(e.to_ref()) });
                }
                close = true;
            }
            Some(Cell::Custom(e)) => {
                self.insert(ctx, p.field, &format!(":{}: ", e.name));
                close |= !shift;
            }
            None => {}
        }
        if !close {
            self.picker = Some(p);
        } else {
            ctx.memory_mut(|m| m.request_focus(p.field.id()));
        }
    }

    /// Emojis for the `:na…` being typed. Tab (or a click) puts in the first one.
    pub(super) fn suggestions(&mut self, ui: &mut Ui, channel: u32) {
        let field = Field::Composer(channel);
        let Some(state) = egui::text_edit::TextEditState::load(ui.ctx(), field.id()) else { return };
        let Some(at) = state.cursor.char_range().map(|r| usize::from(r.primary.index)) else { return };
        let before: String = self.composer.chars().take(at).collect();
        let Some(i) = before.rfind(':') else { return };
        let word = &before[i + 1..];
        let inside = !word.is_empty() && word.len() >= 2 && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        // Not in the middle of a word ("10:30"), nor right after a finished `:name:`.
        if !inside || before[..i].chars().last().is_some_and(|c| c.is_alphanumeric() || c == ':') || emoji_names(&before).iter().any(|e| e.1 == i + 1) {
            return;
        }
        let custom = self.collections(false).into_iter().flat_map(|c| c.1).filter(|e| e.name.contains(word)).map(|e| (e.name.clone(), Cell::Custom(e)));
        let mut list: Vec<(String, Cell)> = custom.collect();
        let mut standard: Vec<(String, Cell)> = flat().map(|e| (short_name(e), Cell::Standard(e))).filter(|e| e.0.contains(word)).collect();
        standard.sort_by_key(|e| (!e.0.starts_with(word), e.0.len()));
        list.extend(standard);
        list.truncate(7);
        if list.is_empty() {
            return;
        }
        let mut picked = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)).then_some(0);
        ui.horizontal(|ui| {
            for (n, (name, c)) in list.iter().enumerate() {
                let label = format!("      :{name}:");
                let r = ui.add(egui::Button::new(RichText::new(label).size(12.5)).selected(n == 0));
                let at = Rect::from_center_size(pos2(r.rect.left() + 17.0, r.rect.center().y), vec2(18.0, 18.0));
                match c {
                    Cell::Standard(e) => {
                        ui.painter().text(at.center(), Align2::CENTER_CENTER, e.text, people(15.0), c_text());
                    }
                    Cell::Custom(e) => self.paint_pic(ui, at, &e.id),
                }
                if r.on_hover_text(if n == 0 { "Tab puts it in" } else { "Click to put it in" }).clicked() {
                    picked = Some(n);
                }
            }
        });
        ui.add_space(4.0);
        if let Some((name, c)) = picked.and_then(|n| list.into_iter().nth(n)) {
            let len = word.chars().count() + 1;
            let from = at - len;
            let byte = |n: usize, t: &str| t.char_indices().nth(n).map_or(t.len(), |c| c.0);
            let (a, b) = (byte(from, &self.composer), byte(at, &self.composer));
            self.composer.replace_range(a..b, "");
            let mut state = state;
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(from))));
            state.store(ui.ctx(), field.id());
            let text = match c {
                Cell::Standard(e) => e.text.to_string(),
                Cell::Custom(_) => format!(":{name}: "),
            };
            self.insert(ui.ctx(), field, &text);
            ui.ctx().memory_mut(|m| m.request_focus(field.id()));
        }
    }

    /// Add to your own collection, usable everywhere.
    pub(super) fn keep_emoji(&mut self, e: CustomEmoji) {
        // Make sure the picture stays, also when it came from someone else.
        if let Some(b) = crate::pictures::read(&e.id) {
            let _ = crate::pictures::keep(&b);
        }
        self.settings.emojis.retain(|x| !(x.name == e.name && x.sticker == e.sticker));
        self.settings.emojis.push(CustomEmoji { by: String::new(), by_name: String::new(), ..e });
        self.settings.save();
    }

    fn remove_emoji(&mut self, e: &CustomEmoji) {
        let own = |x: &CustomEmoji| x.name == e.name && x.id == e.id && x.sticker == e.sticker && e.by_name.is_empty() && e.by.is_empty();
        if self.settings.emojis.iter().any(own) {
            self.settings.emojis.retain(|x| !own(x));
            self.settings.save();
        } else if let Some(c) = &self.client {
            c.send(&C2S::RemoveEmoji { id: e.id.clone() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_complete_and_searchable() {
        assert_eq!(all().len(), 9);
        assert!(flat().count() > 1800);
        assert_eq!(by_short_name("red_heart"), Some("❤️"));
        assert!(flat().any(|e| e.words.contains("lol") && e.text == "😂"));
    }

    #[test]
    fn messages_of_only_emojis_are_found() {
        assert_eq!(only_emojis("😂😂 ❤️"), Some(3));
        assert_eq!(only_emojis("👨‍👩‍👧"), Some(1));
        assert_eq!(only_emojis("ok 😂"), None);
        assert_eq!(only_emojis("12"), None);
        assert_eq!(only_emojis(" "), None);
    }
}
