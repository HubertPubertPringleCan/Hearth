//! Private messages on screen: the list of conversations, adding friends, and calls coming in.
//! The conversation itself is the ordinary chat screen (see `dm`).

use super::emoji::{people, person_text};
use super::profile::Page;
use super::*;
use crate::dm::{self, Chat, Link};
use egui::{Align, Layout, Rect, TextEdit};
use std::sync::Mutex;

/// The "Add a friend" box.
#[derive(Default)]
pub(super) struct FriendBox {
    code: String,
    /// My own code, once it's made.
    mine: Arc<Mutex<Option<String>>>,
    making: bool,
    progress: Arc<Mutex<Option<String>>>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

pub(super) fn link_words(c: &Chat) -> (String, Color32) {
    let ms = c.ping.map(|p| format!(" · {p} ms")).unwrap_or_default();
    match c.link {
        Link::Direct => (format!("Connected directly{ms}"), c_green()),
        Link::Relayed => (format!("Connected through a server you share{ms}"), c_green()),
        Link::Away => ("Not reachable right now".into(), c_muted()),
    }
}

/// A conversation in a list: picture, name, last message, unread count.
fn chat_row(app: &mut HearthApp, ui: &mut Ui, c: &Chat, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
    let fill = if selected { c_hover() } else if resp.hovered() { c_card() } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, corner(8), fill);
    let av = Rect::from_min_size(rect.min + vec2(8.0, 7.0), vec2(36.0, 36.0));
    app.paint_avatar(ui, av, &c.profile, 0.0);
    let dot = av.right_bottom() - vec2(5.0, 5.0);
    ui.painter().circle_filled(dot, 6.5, if selected { c_hover() } else { c_side() });
    ui.painter().circle_filled(dot, 4.5, if c.link == Link::Away { c_muted().gamma_multiply(0.6) } else { c_green() });
    let room = rect.width() - 60.0 - if c.unread > 0 { 30.0 } else { 0.0 };
    let line = |text: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), people(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        ui.painter().layout_job(job)
    };
    ui.painter().galley(rect.min + vec2(54.0, 7.0), line(&c.profile.name, 14.5, if c.unread > 0 || selected { c_text() } else { c_text().gamma_multiply(0.85) }), c_text());
    let sub = if c.blocked { "Blocked".to_string() } else { c.preview.clone() };
    ui.painter().galley(rect.min + vec2(54.0, 27.0), line(&sub, 12.0, c_muted()), c_muted());
    if c.unread > 0 {
        badge(ui, rect.right_center() - vec2(18.0, 0.0), c.unread);
    }
    resp
}

/// A red count.
pub(super) fn badge(ui: &Ui, at: egui::Pos2, n: u32) {
    ui.painter().circle_filled(at, 9.0, c_live());
    ui.painter().text(at, Align2::CENTER_CENTER, n.min(99).to_string(), FontId::proportional(10.5), Color32::WHITE);
}

impl HearthApp {
    /// The conversation on screen.
    pub(super) fn open_dm(&self) -> Option<String> {
        self.client.as_ref()?.addr.strip_prefix(dm::PREFIX).map(|s| s.to_string())
    }

    pub(super) fn open_chat(&mut self, id: &str) {
        let ctx = self.ctx.clone();
        self.member_popup = None;
        self.connect(&ctx, format!("{}{id}", dm::PREFIX), String::new());
    }

    /// The messages button on the rail: to the last conversation, or the page to start one.
    pub(super) fn open_messages(&mut self) {
        self.leave_full_screen();
        self.page = Some(Page::Messages);
    }

    pub(super) fn messages_page(&mut self, ui: &mut Ui) {
        egui::CentralPanel::default().frame(Frame::new().fill(c_main_bg())).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(28.0);
                    let w = (ui.available_width() - 40.0).min(680.0);
                    ui.allocate_ui_with_layout(vec2(w, 10.0), Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new("Messages").size(30.0).strong());
                        ui.label(RichText::new("Just the two of you: encrypted from one computer to the other, and kept only on those two. Written while a friend is away, a message is delivered once you're both online.").color(c_muted()));
                        ui.add_space(16.0);
                        self.chat_list_card(ui, w);
                        ui.add_space(16.0);
                        self.friend_card(ui, w);
                        ui.add_space(24.0);
                    });
                });
            });
        });
    }

    fn chat_list_card(&mut self, ui: &mut Ui, w: f32) {
        let chats = dm::list();
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.label(RichText::new("Conversations").size(18.0).strong());
            if chats.is_empty() {
                ui.label(RichText::new("None yet. Click someone on a server and press Message, or add a friend below.").color(c_muted()));
            }
            for c in chats {
                if self.chat_row_menu(ui, &c, false).clicked() {
                    self.open_chat(&c.id);
                }
            }
        });
    }

    fn chat_row_menu(&mut self, ui: &mut Ui, c: &Chat, selected: bool) -> egui::Response {
        let resp = chat_row(self, ui, c, selected);
        resp.context_menu(|ui| {
            if ui.button(if c.blocked { "Unblock" } else { "Block" }).clicked() {
                dm::set_blocked(&c.id, !c.blocked);
                ui.close();
            }
            ui.menu_button("Delete conversation…", |ui| {
                ui.label("Its messages and files on this computer are gone for good.");
                if ui.add(colored_button("Delete", c_live())).clicked() {
                    if self.open_dm().as_deref() == Some(&c.id) {
                        self.disconnect();
                        self.open_messages();
                    }
                    self.parked.remove(&format!("{}{}", dm::PREFIX, c.id));
                    dm::delete(&c.id);
                    ui.close();
                }
            });
        });
        resp
    }

    fn friend_card(&mut self, ui: &mut Ui, w: f32) {
        let ctx = ui.ctx().clone();
        if !self.friend.making && self.friend.mine.lock().unwrap().is_none() {
            // Making the network key for the code takes a moment.
            if let Some(c) = dm::my_contact() {
                self.friend.making = true;
                let (cell, name, secret, ctx) = (self.friend.mine.clone(), self.settings.profile.name.clone(), self.settings.tailnet_api_token.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let k = crate::mesh::friend_key(&secret).ok().flatten();
                    *cell.lock().unwrap() = Some(dm::encode_friend(&dm::FriendCode { n: name, c, k }));
                    ctx.request_repaint();
                });
            }
        }
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.label(RichText::new("Add a friend").size(18.0).strong());
            ui.label(RichText::new("Paste the friend code they sent you. Afterwards you reach each other directly, without a server.").color(c_muted()));
            ui.add_space(6.0);
            let mut go = false;
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut self.friend.code).hint_text("hearth-friend1:…").desired_width(ui.available_width() - 90.0));
                go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                go |= ui.add(accent_button("Add").min_size(vec2(74.0, 28.0))).clicked();
            });
            if go && !self.friend.code.trim().is_empty() {
                let text = self.friend.code.clone();
                self.add_friend(&ctx, &text);
            }
            if let Some(p) = self.friend.progress.lock().unwrap().clone() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(p).color(c_accent()));
                });
            }
            match &*self.friend.result.lock().unwrap() {
                Some(Ok(t)) => {
                    ui.label(RichText::new(format!("✔ {t}")).color(c_green()));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("✖ {e}")).color(c_live()));
                }
                None => {}
            }
            ui.add_space(14.0);
            section_label(ui, "YOUR FRIEND CODE");
            let mine = self.friend.mine.lock().unwrap().clone();
            ui.horizontal(|ui| match &mine {
                Some(code) => {
                    if ui.add(egui::Button::new("Copy my friend code").min_size(vec2(0.0, 30.0))).clicked() {
                        ctx.copy_text(code.clone());
                        self.toast("Friend code copied. Send it to your friend.");
                    }
                    if ui.button("Make a new one").clicked() {
                        *self.friend.mine.lock().unwrap() = None;
                        self.friend.making = false;
                    }
                }
                None => {
                    ui.spinner();
                }
            });
            let code = mine.as_deref().and_then(dm::decode_friend);
            let note = match &code {
                Some(c) if c.k.is_some() => "It lets your friend onto your Hearth network, so send it only to them.",
                Some(c) if !c.c.addrs.is_empty() => "It works for friends who are on one of your private networks. For everyone else, finish the invite setup of a server you host first: then the code brings them onto your network by itself.",
                _ => "This computer isn't on a private network yet, so friends can only reach you through a server you're both on. Turn on the Hearth network on the home page to be reachable directly.",
            };
            ui.label(RichText::new(note).size(12.0).color(c_muted()));
        });
    }

    /// Use a friend code (from the box, or pressed in a chat).
    pub(super) fn add_friend(&mut self, ctx: &egui::Context, text: &str) {
        let Some(code) = dm::decode_friend(text) else {
            *self.friend.result.lock().unwrap() = Some(Err("That isn't a friend code. Copy the whole code your friend sent.".into()));
            return;
        };
        let profile = Profile { name: if code.n.trim().is_empty() { "Friend".into() } else { code.n.clone() }, ..Default::default() };
        let Some(id) = dm::add(profile, "", code.c.clone()) else {
            *self.friend.result.lock().unwrap() = Some(Err("That's your own friend code: send it to your friend instead.".into()));
            return;
        };
        self.friend.code.clear();
        *self.friend.result.lock().unwrap() = None;
        let (progress, result, device, ctx) = (self.friend.progress.clone(), self.friend.result.clone(), self.settings.device.clone(), ctx.clone());
        std::thread::spawn(move || {
            *progress.lock().unwrap() = Some(format!("Connecting to {}…", code.n));
            ctx.request_repaint();
            let r = crate::mesh::meet_friend(&code, &device, progress.clone());
            *progress.lock().unwrap() = None;
            *result.lock().unwrap() = Some(r.map(|_| format!("{} is added.", code.n)));
            dm::read(&id);
            ctx.request_repaint();
        });
        // Look at the networks again soon: there may be a new one.
        self.mesh_checked = None;
    }

    /// The left side while a conversation is on screen: all conversations.
    pub(super) fn chat_list(&mut self, ui: &mut Ui, narrow: bool) {
        let open = self.open_dm();
        if narrow {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    if ui.button("»").on_hover_text("Expand the list").clicked() {
                        self.set_sidebar_collapsed(false);
                    }
                    for c in dm::list() {
                        ui.add_space(4.0);
                        let r = self.avatar(ui, &c.profile, 40.0, 0.0);
                        if open.as_deref() == Some(&c.id) {
                            ui.painter().circle_stroke(r.rect.center(), 21.5, Stroke::new(2.0, c_accent()));
                        }
                        if c.unread > 0 {
                            badge(ui, r.rect.right_top() + vec2(-5.0, 7.0), c.unread);
                        }
                        if r.on_hover_text(&c.profile.name).clicked() {
                            self.open_chat(&c.id);
                        }
                    }
                });
            });
            return;
        }
        Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Messages").size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("«").on_hover_text("Collapse to icons").clicked() {
                        self.set_sidebar_collapsed(true);
                    }
                    if ui.button("+").on_hover_text("Add a friend").clicked() {
                        self.open_messages();
                    }
                });
            });
        });
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for c in dm::list() {
                    if self.chat_row_menu(ui, &c, open.as_deref() == Some(&c.id)).clicked() {
                        self.open_chat(&c.id);
                    }
                }
            });
        });
    }

    /// Top bar of a conversation.
    pub(super) fn dm_bar(&mut self, ui: &mut Ui, id: &str) {
        let Some(c) = dm::chat(id) else { return };
        let Some(client) = self.client.clone() else { return };
        ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            if self.avatar(ui, &c.profile, 30.0, 0.0).on_hover_text("Profile").clicked() {
                self.member_popup = Some(dm::THEM);
            }
            ui.label(person_text(&c.profile.name, 16.0).strong());
            let (text, color) = link_words(&c);
            dot_label(ui, RichText::new(text).size(12.0).color(c_muted()), color);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if self.view != MainView::Text && ui.button("Chat").clicked() {
                    self.view = MainView::Text;
                }
                if self.my_call.is_none() {
                    if ui.add_enabled(c.link != Link::Away, colored_button("✆ Call", c_go())).on_disabled_hover_text("They aren't reachable right now").clicked() {
                        self.join_call(&client, dm::CHANNEL);
                    }
                } else if self.view == MainView::Text && ui.add(colored_button("Back to the call", c_go())).clicked() {
                    self.view = MainView::Call(dm::CHANNEL);
                }
                if c.pending > 0 && c.link == Link::Away {
                    let t = if c.pending == 1 { "1 message waits until you're both online".to_string() } else { format!("{} messages wait until you're both online", c.pending) };
                    ui.label(RichText::new(t).size(12.0).color(c_accent()));
                }
            });
        });
    }

    pub(super) fn dm_unread(&self) -> u32 {
        dm::list().iter().filter(|c| !c.blocked).map(|c| c.unread).sum()
    }

    /// Someone is calling: a card on top of everything, with a sound.
    pub(super) fn ringing(&mut self, ctx: &egui::Context) {
        let Some(c) = dm::list().into_iter().find(|c| c.ringing) else { return };
        if self.chimed.elapsed() > Duration::from_secs(3) && self.settings.notify != NotifyMode::Off {
            self.chimed = Instant::now();
            self.play_cue(Cue::Ring);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let (mut answer, mut no) = (false, false);
        egui::Area::new(egui::Id::unique("ringing")).order(egui::Order::Tooltip).anchor(Align2::CENTER_TOP, vec2(0.0, 18.0)).show(ctx, |ui| {
            Frame::new().fill(c_card()).stroke(Stroke::new(1.5, c_green())).corner_radius(corner(14)).inner_margin(Margin::same(14)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    self.avatar(ui, &c.profile, 40.0, 0.6);
                    ui.label(person_text(format!("{} is calling", c.profile.name), 16.0).strong());
                    ui.add_space(12.0);
                    answer = ui.add(colored_button("✆ Answer", c_go()).min_size(vec2(90.0, 32.0))).clicked();
                    no = ui.add(egui::Button::new("Not now").min_size(vec2(0.0, 32.0))).clicked();
                });
            });
        });
        if answer || no {
            dm::stop_ringing(&c.id);
        }
        if answer {
            self.open_chat(&c.id);
            if let Some(client) = self.client.clone().filter(|x| x.is_dm()) {
                self.join_call(&client, dm::CHANNEL);
            }
        }
    }
}
