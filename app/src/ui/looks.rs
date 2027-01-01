//! Choosing a look: ready-made ones, colours, background and effect. Used for your profile page
//! and for a whole server ("Customize server").

use super::pics::Target;
use super::*;
use egui::{pos2, Rect};

/// A server's look while it's being changed. The server on screen shows it right away; the
/// others see it once it's saved.
pub(super) struct LookDraft {
    pub addr: String,
    pub look: Look,
    pub icon: Option<String>,
}

fn color_row(ui: &mut Ui, label: &str, value: &mut Option<[u8; 3]>, usual: Color32) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(90.0, 24.0), Sense::hover());
        ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(13.0), c_text());
        let mut c = value.unwrap_or([usual.r(), usual.g(), usual.b()]);
        if ui.color_edit_button_srgb(&mut c).changed() {
            *value = Some(c);
        }
        if value.is_some() && ui.small_button("Automatic").clicked() {
            *value = None;
        }
    });
}

/// The ready-made looks. Returns whether one was picked.
pub(super) fn ready_made(ui: &mut Ui, look: &mut Look) -> bool {
    let mut picked = false;
    section_label(ui, "READY-MADE");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for p in theme::PRESETS {
            let l = theme::preset(p);
            let t = theme::Theme::from_look(&l);
            let (rect, resp) = ui.allocate_exact_size(vec2(86.0, 52.0), Sense::click());
            let [a, b] = l.gradient.map_or([t.main, t.side], |g| g.map(theme::from_rgb));
            ui.painter().add(pics::rounded(rect, 8.0, None, |q| (pos2(0.0, 0.0), theme::mix(a, b, (q.y - rect.top()) / rect.height()))));
            ui.painter().circle_filled(rect.left_top() + vec2(16.0, 17.0), 6.0, t.accent);
            ui.painter().text(rect.left_bottom() + vec2(10.0, -13.0), Align2::LEFT_CENTER, p.0, FontId::proportional(12.0), t.text);
            let on = look.base == l.base && look.accent == l.accent && look.gradient == l.gradient && look.effect == l.effect && look.picture.is_none();
            if on || resp.hovered() {
                ui.painter().rect_stroke(rect, corner(8), Stroke::new(2.0, if on { c_accent() } else { c_muted() }), egui::StrokeKind::Outside);
            }
            if resp.clicked() {
                *look = l;
                picked = true;
            }
        }
    });
    picked
}

impl HearthApp {
    /// All the controls of a look.
    pub(super) fn look_controls(&mut self, ui: &mut Ui, look: &mut Look, target: Target) {
        ready_made(ui, look);
        ui.add_space(12.0);
        self.look_details(ui, look, target);
    }

    /// Colours, background and effect.
    pub(super) fn look_details(&mut self, ui: &mut Ui, look: &mut Look, target: Target) {
        let ctx = ui.ctx().clone();
        let now = theme::Theme::from_look(look);
        section_label(ui, "COLOURS");
        color_row(ui, if target == Target::ProfileBackground { "Page" } else { "Theme" }, &mut look.base, now.main);
        color_row(ui, "Accent", &mut look.accent, now.accent);
        ui.add_space(12.0);
        section_label(ui, "BACKGROUND");
        let busy = self.pic_job.as_ref().is_some_and(|j| j.target == target);
        ui.horizontal(|ui| {
            if ui.selectable_label(!look.has_background(), "Plain").clicked() {
                (look.gradient, look.picture) = (None, None);
            }
            if ui.selectable_label(look.picture.is_none() && look.gradient.is_some(), "Two colours").clicked() {
                look.picture = None;
                look.gradient.get_or_insert_with(|| {
                    let c = |c: Color32| [c.r(), c.g(), c.b()];
                    [c(theme::mix(now.main, now.accent, 0.35)), c(now.rail)]
                });
            }
            if ui.add_enabled(!busy, egui::Button::new(if look.picture.is_some() { "Other picture…" } else { "Picture or GIF…" }).selected(look.picture.is_some())).clicked() {
                self.choose_picture(&ctx, target);
            }
            if busy {
                ui.spinner();
            }
        });
        if let (Some(g), None) = (&mut look.gradient, &look.picture) {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut g[0]);
                ui.label("to");
                ui.color_edit_button_srgb(&mut g[1]);
                if ui.small_button("⇅").on_hover_text("Swap").clicked() {
                    g.swap(0, 1);
                }
            });
        }
        if look.has_background() {
            ui.horizontal(|ui| {
                ui.label("Dim it");
                ui.add(egui::Slider::new(&mut look.dim, 0..=95).suffix(" %"));
            });
        }
        ui.add_space(12.0);
        section_label(ui, "EFFECT");
        ui.horizontal_wrapped(|ui| {
            for (name, label, _) in effects::ALL {
                if ui.selectable_label(look.effect == *name, *label).clicked() {
                    look.effect = name.to_string();
                    look.effect_color = None;
                }
            }
        });
        if effects::known(&look.effect) {
            let c = theme::from_rgb(effects::usual_color(&look.effect));
            color_row(ui, "Its colour", &mut look.effect_color, c);
            ui.horizontal(|ui| {
                ui.label("How much");
                ui.add(egui::Slider::new(&mut look.amount, 0..=100).suffix(" %"));
            });
        }
    }

    /// What's on screen as it should look: the server's own look, or the one being tried out, or
    /// else the app's skin.
    pub(super) fn server_look(&self) -> Look {
        skins::over_skin(self.own_look(), &self.settings, self.material.works())
    }

    /// What the server on screen chose for itself: nothing, when the app's skin is to be seen.
    fn own_look(&self) -> Look {
        let Some(c) = self.client.as_ref().filter(|_| self.page.is_none()) else { return Look::default() };
        if c.status() != ConnStatus::Connected {
            return Look::default();
        }
        if let Some(d) = self.look_draft.as_ref().filter(|d| d.addr == c.addr) {
            return d.look.clone();
        }
        if !self.settings.show_themes {
            return Look::default();
        }
        // A private conversation looks like the other person's profile.
        if c.is_dm() {
            return c.shared.lock().unwrap().members.get(&crate::dm::THEM).map(|m| m.profile.look.clone()).unwrap_or_default();
        }
        c.shared.lock().unwrap().settings.look.clone()
    }

    pub(super) fn open_customize(&mut self) {
        let Some(c) = self.client.clone() else { return };
        if !c.modern() {
            self.toast("This server runs an older Hearth. Update it on the host computer to customize it.");
            return;
        }
        let s = c.shared.lock().unwrap();
        self.look_draft = Some(LookDraft { addr: c.addr.clone(), look: s.settings.look.clone(), icon: s.settings.icon.clone() });
        drop(s);
        self.server_draft = None;
        self.view = MainView::Text;
    }

    /// "Customize server", next to the server itself, which shows every change at once.
    pub(super) fn customize_panel(&mut self, ui: &mut Ui) {
        let Some(mut d) = self.look_draft.take() else { return };
        let Some(client) = self.client.clone().filter(|c| c.addr == d.addr) else { return };
        let (saved, name) = {
            let s = client.shared.lock().unwrap();
            ((s.settings.look.clone(), s.settings.icon.clone()), s.server_name.clone())
        };
        let (mut save, mut close) = (false, false);
        egui::Panel::right("customize").exact_size(330.0).resizable(false).frame(Frame::new().fill(c_side()).inner_margin(Margin::same(14))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Customize server").size(17.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close = ui.button("✖").on_hover_text("Close without saving").clicked());
            });
            ui.label(RichText::new("You see it now, everyone else once you save.").size(12.0).color(c_muted()));
            egui::Panel::bottom("customize-save").frame(Frame::new().inner_margin(Margin { top: 10, ..Default::default() })).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let changed = (&d.look, &d.icon) != (&saved.0, &saved.1);
                    save = ui.add_enabled(changed, accent_button("Save for everyone").min_size(vec2(150.0, 32.0))).clicked();
                    if changed && ui.add(egui::Button::new("Undo").min_size(vec2(0.0, 32.0))).clicked() {
                        (d.look, d.icon) = saved.clone();
                    }
                });
            });
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 8.0);
                ui.add_space(8.0);
                section_label(ui, "SERVER PICTURE");
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                    self.server_icon(ui, rect, 16.0, d.icon.as_deref(), &name, c_accent_dark());
                    ui.vertical(|ui| {
                        if ui.button("Choose picture or GIF…").clicked() {
                            self.choose_picture(&ui.ctx().clone(), Target::ServerIcon);
                        }
                        if d.icon.is_some() && ui.button("Remove").clicked() {
                            d.icon = None;
                        }
                    });
                });
                ui.add_space(12.0);
                self.look_controls(ui, &mut d.look, Target::ServerBackground);
            });
        });
        if save {
            client.send(&C2S::SetLook { look: d.look.clone(), icon: d.icon.clone() });
            self.toast("Saved. Everyone on the server sees it now.");
        }
        if !save && !close {
            self.look_draft = Some(d);
        }
    }

    /// A server's picture, or its initials.
    pub(super) fn server_icon(&mut self, ui: &Ui, rect: Rect, radius: f32, icon: Option<&str>, name: &str, fill: Color32) {
        if let Some(t) = icon.and_then(|id| self.pic(ui.ctx(), id)) {
            let at = |q: egui::Pos2| (((q - rect.min) / rect.size()).to_pos2(), Color32::WHITE);
            ui.painter().add(pics::rounded(rect, radius, Some(t.id()), at));
            return;
        }
        ui.painter().rect_filled(rect, CornerRadius::same(radius as u8), fill);
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, initials(name), emoji::people(rect.width() / 3.0), if contrast(c_text(), fill) >= 2.2 { c_text() } else { text_on(fill) });
    }
}
