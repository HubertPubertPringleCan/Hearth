//! Profile pages: your own to edit, with the finished page next to the controls, and everyone
//! else's to look at.

use super::emoji::{people, person_text, Field};
use super::pics::Target;
use super::*;
use crate::client::pick_files;
use egui::{Align, Layout, Rect, TextEdit};

/// A page that takes the place of the server (or the home screen).
pub(super) enum Page {
    /// Editing your own profile.
    Me,
    /// Somebody's profile.
    Person(Box<Member>),
    /// Private messages: everyone you talk to, and adding friends.
    Messages,
}

impl HearthApp {
    pub(super) fn open_profile(&mut self) {
        self.profile_draft = self.settings.profile.clone();
        self.page = Some(Page::Me);
        self.show_settings = false;
        self.member_popup = None;
        self.picker = None;
        self.leave_full_screen();
    }

    pub(super) fn page_view(&mut self, ui: &mut Ui) {
        match self.page.take() {
            Some(Page::Me) => {
                self.page = Some(Page::Me);
                self.my_profile(ui);
            }
            Some(Page::Person(m)) => {
                // As they are now, while they're around.
                let now = self.client.as_ref().and_then(|c| c.shared.lock().unwrap().members.values().find(|x| x.id == m.id && x.account == m.account).cloned());
                let m = now.map(Box::new).unwrap_or(m);
                self.page = Some(Page::Person(m.clone()));
                self.person_view(ui, &m);
            }
            Some(Page::Messages) => {
                self.page = Some(Page::Messages);
                self.messages_page(ui);
            }
            None => {}
        }
    }

    fn page_title(&mut self, ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Self, &mut Ui)) {
        egui::Panel::top("page-title").exact_size(56.0).resizable(false).frame(Frame::new().fill(c_side()).inner_margin(Margin::symmetric(18, 0))).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(person_text(title, 19.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new("Close").min_size(vec2(70.0, 32.0))).clicked() || (self.picker.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape)) && ui.memory(|m| m.focused().is_none())) {
                        self.page = None;
                    }
                    buttons(self, ui);
                });
            });
        });
    }

    fn my_profile(&mut self, ui: &mut Ui) {
        let changed = self.profile_draft != self.settings.profile;
        self.page_title(ui, "Your profile", |s, ui| {
            let ok = changed && !s.profile_draft.name.trim().is_empty();
            if ui.add_enabled(ok, accent_button("Save profile").min_size(vec2(120.0, 32.0))).clicked() {
                s.save_profile();
            }
            if changed {
                if ui.add(egui::Button::new("Undo changes").min_size(vec2(0.0, 32.0))).clicked() {
                    s.profile_draft = s.settings.profile.clone();
                }
                ui.label(RichText::new("Not saved yet").color(c_accent()).size(12.5));
            }
        });
        let w = (ui.available_width() * 0.42).clamp(330.0, 440.0);
        egui::Panel::left("profile-controls").exact_size(w).resizable(false).frame(Frame::new().fill(c_main())).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                Frame::new().inner_margin(Margin::symmetric(18, 14)).show(ui, |ui| self.profile_controls(ui));
            });
        });
        egui::CentralPanel::default().frame(Frame::new().fill(c_rail())).show(ui, |ui| {
            let p = self.profile_draft.clone();
            self.person_page(ui, &p, "This is how others see your page", |_, _| {});
        });
    }

    fn profile_controls(&mut self, ui: &mut Ui) {
        section_label(ui, "PICTURE");
        ui.horizontal(|ui| {
            let p = self.profile_draft.clone();
            self.avatar(ui, &p, 72.0, 0.0);
            ui.vertical(|ui| {
                if ui.button("Choose picture…").clicked() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let (c2, parent) = (ui.ctx().clone(), self.parent_window());
                    std::thread::spawn(move || {
                        let _ = tx.send(pick_files("Choose a profile picture", parent, crate::client::Pick::Image));
                        c2.request_repaint();
                    });
                    self.picking_avatar = Some(rx);
                }
                if self.profile_draft.avatar.is_some() && ui.button("Remove picture").clicked() {
                    self.profile_draft.avatar = None;
                }
            });
        });
        ui.add_space(12.0);
        let mut line = |s: &mut Self, ui: &mut Ui, title: &str, field: Field, hint: &str| {
            section_label(ui, title);
            ui.horizontal(|ui| {
                let w = ui.available_width() - 40.0;
                let (text, max) = match field {
                    Field::Name => (&mut s.profile_draft.name, MAX_NAME),
                    _ => (&mut s.profile_draft.status, MAX_STATUS),
                };
                ui.add(TextEdit::singleline(text).id(field.id()).font(people(15.0)).char_limit(max).hint_text(hint).desired_width(w));
                s.emoji_button(ui, field);
            });
            ui.add_space(10.0);
        };
        line(self, ui, "NAME", Field::Name, "Your name");
        line(self, ui, "STATUS", Field::Status, "What are you up to?");
        section_label(ui, "ABOUT ME");
        ui.horizontal_top(|ui| {
            let w = ui.available_width() - 40.0;
            ui.add(
                TextEdit::multiline(&mut self.profile_draft.about)
                    .id(Field::About.id())
                    .font(people(14.5))
                    .char_limit(MAX_ABOUT)
                    .hint_text("Anything you'd like people to know")
                    .desired_rows(4)
                    .desired_width(w),
            );
            self.emoji_button(ui, Field::About);
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label("Name colour");
            let mut c = self.profile_draft.color.unwrap_or_else(|| {
                let c = hash_color(&self.profile_draft.name);
                [c.r(), c.g(), c.b()]
            });
            if ui.color_edit_button_srgb(&mut c).changed() {
                self.profile_draft.color = Some(c);
            }
            if self.profile_draft.color.is_some() && ui.small_button("Automatic").clicked() {
                self.profile_draft.color = None;
            }
        });
        ui.add_space(16.0);
        let mut look = self.profile_draft.look.clone();
        self.look_controls(ui, &mut look, Target::ProfileBackground);
        self.profile_draft.look = look;
        ui.add_space(20.0);
    }

    pub(super) fn save_profile(&mut self) {
        self.profile_draft.clean();
        self.settings.profile = self.profile_draft.clone();
        self.settings.save();
        crate::dm::set_profile(self.settings.profile.clone());
        for c in self.every_client() {
            c.send(&C2S::UpdateProfile { profile: self.settings.profile.clone() });
        }
        self.toast("Profile saved");
    }

    /// Someone's page: their background and effect, with what they say about themselves on it.
    fn person_page(&mut self, ui: &mut Ui, p: &Profile, note: &str, more: impl FnOnce(&mut Self, &mut Ui)) {
        let rect = ui.max_rect();
        self.paint_look(ui, rect, &p.look, 0.0);
        theme::with(ui, &p.look, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((rect.height() * 0.09).min(70.0));
                    let w = (rect.width() - 48.0).clamp(220.0, 540.0);
                    ui.allocate_ui_with_layout(vec2(w, 10.0), Layout::top_down(Align::Center), |ui| {
                        Frame::new().fill(theme::over(c_card())).corner_radius(CornerRadius::same(18)).inner_margin(Margin::same(26)).show(ui, |ui| {
                            ui.set_width(w - 52.0);
                            self.avatar(ui, p, 128.0, 0.0);
                            ui.add_space(6.0);
                            let name = if p.name.trim().is_empty() { "Your name" } else { &p.name };
                            ui.add(egui::Label::new(person_text(name, 30.0).strong().color(theme::readable(profile_color(p), c_card(), 3.0))).wrap());
                            if !p.status.is_empty() {
                                ui.add(egui::Label::new(person_text(&p.status, 15.0).color(c_muted())).wrap());
                            }
                            if !p.about.trim().is_empty() {
                                ui.add_space(14.0);
                                Frame::new().fill(theme::over(c_input())).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(16)).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                        section_label(ui, "ABOUT ME");
                                        ui.add_space(2.0);
                                        ui.add(egui::Label::new(person_text(&p.about, 14.5)).wrap().selectable(true));
                                    });
                                });
                            }
                            more(self, ui);
                        });
                    });
                    if !note.is_empty() {
                        ui.add_space(10.0);
                        ui.label(RichText::new(note).size(12.0).color(c_muted()));
                    }
                    ui.add_space(30.0);
                });
            });
        });
    }

    fn person_view(&mut self, ui: &mut Ui, m: &Member) {
        self.page_title(ui, &format!("{}'s profile", m.name()), |_, _| {});
        egui::CentralPanel::default().frame(Frame::new().fill(c_rail())).show(ui, |ui| {
            self.person_page(ui, &m.profile, "", |s, ui| {
                ui.add_space(14.0);
                s.message_button(ui, m);
            });
        });
    }

    /// "Message", for people who can be messaged privately.
    pub(super) fn message_button(&mut self, ui: &mut Ui, m: &Member) {
        let me = self.client.as_ref().is_some_and(|c| c.shared.lock().unwrap().me == m.id);
        if me || self.client.as_ref().is_some_and(|c| c.is_dm()) {
            return;
        }
        if ui
            .add_enabled(m.contact.is_some(), accent_button("Message").min_size(vec2(120.0, 32.0)))
            .on_hover_text("Private: encrypted, and kept only on your two computers")
            .on_disabled_hover_text("They're using a web browser or an older Hearth, which can't do private messages")
            .clicked()
        {
            match crate::dm::open_with(m) {
                Some(id) => self.open_chat(&id),
                None => self.toast("Private messages aren't available right now."),
            }
        }
    }

    /// The small card that opens when clicking someone, in their own look.
    pub(super) fn member_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.member_popup else { return };
        let Some(client) = self.client.clone() else { return };
        let (member, me) = {
            let s = client.shared.lock().unwrap();
            (s.members.get(&id).cloned(), s.me)
        };
        let Some(m) = member else {
            self.member_popup = None;
            return;
        };
        let key = Self::member_key(&m);
        let (mut watch, mut close, mut page) = (false, false, false);
        let area = egui::Area::new(egui::Id::unique("member-card")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| {
            const W: f32 = 340.0;
            // As tall as it was the last time it was drawn.
            let known = egui::Id::unique(("member-card-height", id));
            let height = ui.ctx().data(|d| d.get_temp::<f32>(known));
            let rect = Rect::from_min_size(ui.max_rect().min, vec2(W, height.unwrap_or(260.0)));
            ui.painter().rect_filled(rect.expand(1.0), CornerRadius::same(15), c_line());
            self.paint_look(ui, rect, &m.profile.look, 14.0);
            let r = theme::with(ui, &m.profile.look, |ui| {
                Frame::new().inner_margin(Margin::same(18)).show(ui, |ui| {
                    ui.set_width(W - 36.0);
                    Frame::new().fill(if theme::theme().over_background { c_card().gamma_multiply(0.8) } else { Color32::TRANSPARENT }).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let level = self.talk_level(&client, id, me);
                            self.avatar(ui, &m.profile, 68.0, level);
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(person_text(m.name(), 19.0).strong().color(theme::readable(profile_color(&m.profile), c_card(), 3.0))).wrap());
                                if !m.profile.status.is_empty() {
                                    ui.add(egui::Label::new(person_text(&m.profile.status, 13.0).color(c_muted())).wrap());
                                }
                                let mut line = m.device.clone();
                                if m.web {
                                    line.push_str(" · web");
                                }
                                if m.is_host {
                                    line.push_str(" · host");
                                }
                                ui.label(RichText::new(line).size(11.5).color(c_muted()));
                            });
                        });
                        if !m.profile.about.trim().is_empty() {
                            ui.add_space(4.0);
                            let short: String = m.profile.about.trim().chars().take(140).collect();
                            let more = if short.chars().count() < m.profile.about.trim().chars().count() { "…" } else { "" };
                            ui.add(egui::Label::new(person_text(format!("{short}{more}"), 13.0)).wrap());
                        }
                        if id != me {
                            ui.add_space(8.0);
                            ui.spacing_mut().slider_width = 200.0;
                            let mut v = *self.settings.voice_volumes.get(&key).unwrap_or(&1.0) * 100.0;
                            ui.label("Voice volume");
                            if ui.add(egui::Slider::new(&mut v, 0.0..=200.0).fixed_decimals(0).suffix(" %")).changed() {
                                self.settings.voice_volumes.insert(key.clone(), v / 100.0);
                                self.settings.save();
                            }
                            let mut sv = *self.settings.stream_volumes.get(&key).unwrap_or(&1.0) * 100.0;
                            ui.label("Stream volume");
                            if ui.add(egui::Slider::new(&mut sv, 0.0..=200.0).fixed_decimals(0).suffix(" %")).changed() {
                                self.settings.stream_volumes.insert(key.clone(), sv / 100.0);
                                self.settings.save();
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if id == me {
                            page = ui.add(accent_button("Edit my profile")).clicked();
                        } else {
                            self.message_button(ui, &m);
                            page = ui.add(egui::Button::new("Profile").min_size(vec2(0.0, 32.0))).clicked();
                            watch = m.stream.is_some() && ui.add(egui::Button::new("🖥 Watch").min_size(vec2(0.0, 32.0))).clicked();
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = ui.add(egui::Button::new("✖")).on_hover_text("Close").clicked());
                    });
                })
            });
            let h = r.response.rect.height();
            if height.is_none_or(|x| (x - h).abs() > 0.5) {
                ui.ctx().data_mut(|d| d.insert_temp(known, h));
                ui.ctx().request_repaint();
            }
        });
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p)));
        // (The press that opened it doesn't count: that was the frame before it was drawn.)
        if close || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.member_popup = None;
        }
        if page {
            self.member_popup = None;
            if id == me {
                self.open_profile();
            } else {
                self.leave_full_screen();
                self.page = Some(Page::Person(Box::new(m)));
            }
        } else if watch {
            self.member_popup = None;
            self.watch(id);
        }
    }
}
