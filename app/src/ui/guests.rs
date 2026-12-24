//! A server's guest list: codes for new people and new devices, who's waiting, who's on it, and
//! the settings for getting in. Those who aren't admins see only their own devices.

use super::*;
use crate::client::Shared;
use crate::proto::{Guest, GuestDevice, Guests};
use egui::{Align, Layout, TextEdit};
use std::sync::{Mutex, Weak};

/// What a code was asked for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    /// Someone new, under this name.
    Invite { label: String },
    /// One more device. `account` None: one's own.
    Device { account: Option<String>, name: String },
    /// Only where the server is now.
    Address,
}

/// Whether a code that arrived is the one asked for, and not a late answer to something else.
fn answers(ask: &Ask, until: u64, label: &str) -> bool {
    match ask {
        Ask::Invite { label: l } => until > 0 && label == l,
        // The server names these after the account, which for one's own isn't known here.
        Ask::Device { account: None, .. } => until > 0 && label.ends_with("'s new device"),
        Ask::Device { name, .. } => until > 0 && label == format!("{name}'s new device"),
        Ask::Address => until == 0,
    }
}

/// The router's state, as the server reports it, in plain words.
fn router_words(router: &str, port: u16) -> String {
    let by_hand = format!("Open port {port} on your router by hand (forward it to the host's computer)");
    match router {
        "off" => format!("Hearth isn't asking your router to open the port. {by_hand}, or turn on the automatic way in the server's settings."),
        "trying" => "Asking your router to open the port…".into(),
        "forwarded" => format!("Your router opened port {port}."),
        other => format!("Your router didn't open the port ({}). {by_hand}.", other.trim_start_matches("failed: ")),
    }
}

/// What's asked of the server, gathered while drawing.
enum Do {
    Code(Ask),
    Send(C2S),
}

#[derive(Default)]
pub(super) struct GuestsWin {
    addr: String,
    /// The connection the list was asked from (a new one has to ask again).
    asked: Weak<Mutex<Shared>>,
    /// Just opened to make a code: show that part.
    to_invite: bool,
    name: String,
    hours: u32,
    admin: bool,
    ask: Option<(Ask, Instant)>,
    answer: Option<(Ask, Result<(String, u64), String>)>,
    /// Person or device about to be removed.
    sure: Option<String>,
    /// The address field, while it differs from the server's.
    address: Option<String>,
}

impl GuestsWin {
    /// The code (or the reason there's none) for this request, under the part that asked.
    fn answer_for(&self, ask: &Ask) -> Option<&Result<(String, u64), String>> {
        self.answer.as_ref().filter(|(a, _)| a == ask).map(|(_, r)| r)
    }

    fn invite_answer(&self) -> Option<(&str, &Result<(String, u64), String>)> {
        match &self.answer {
            Some((Ask::Invite { label }, r)) => Some((label, r)),
            _ => None,
        }
    }

    /// Take the server's reply out of the connection, if it answers what was asked.
    fn receive(&mut self, reply: Option<Result<(String, u64, String), String>>) -> Option<String> {
        let ask = self.ask.as_ref()?.0.clone();
        let result = match reply {
            Some(Ok((code, until, label))) if answers(&ask, until, &label) => Ok((code, until)),
            Some(Err(e)) => Err(e),
            _ if self.ask.as_ref()?.1.elapsed() > Duration::from_secs(10) => Err("The server didn't answer. Try again.".into()),
            _ => return None,
        };
        self.ask = None;
        let copy = result.as_ref().ok().filter(|_| ask == Ask::Address).map(|(c, _)| c.clone());
        if matches!(ask, Ask::Invite { .. }) && result.is_ok() {
            self.name.clear();
            self.admin = false;
        }
        self.answer = Some((ask, result));
        copy
    }
}

fn dot(ui: &mut Ui, online: bool) {
    let (r, resp) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    if online {
        ui.painter().circle_filled(r.center(), 4.0, C_GREEN);
    } else {
        ui.painter().circle_stroke(r.center(), 3.5, Stroke::new(1.5, c_muted()));
    }
    resp.on_hover_text(if online { "Online" } else { "Not online" });
}

fn note(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(11.5).color(c_muted()));
}

fn panel(ui: &mut Ui, edge: Option<Color32>, add: impl FnOnce(&mut Ui)) {
    let mut f = Frame::new().fill(c_main()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10));
    if let Some(c) = edge {
        f = f.stroke(Stroke::new(2.0, c));
    }
    f.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

fn red_button(ui: &mut Ui, text: &str) -> bool {
    ui.add(colored_button(text, C_LIVE)).clicked()
}

fn code_box(ui: &mut Ui, code: &str, copied: &mut bool, lines: &[&str]) {
    Frame::new().fill(c_input()).corner_radius(CornerRadius::same(6)).inner_margin(Margin::same(8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(code).monospace().size(11.0)).wrap());
        if ui.add(accent_button("Copy code")).clicked() {
            ui.ctx().copy_text(code.to_string());
            *copied = true;
        }
        for l in lines {
            ui.label(RichText::new(*l).size(12.0));
        }
    });
}

/// A device code (or why there's none), with what to do on the other device.
fn device_answer(ui: &mut Ui, answer: Option<&Result<(String, u64), String>>, whose: &str, copied: &mut bool) {
    match answer {
        Some(Ok((code, until))) => {
            let good = format!("Works once, and is good until: {}.", local_time(*until));
            let how = format!("On the new device, enter {whose} account number in Settings > Account, then paste this into Server Code under Join a server.");
            code_box(ui, code, copied, &[&good, &how]);
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(C_LIVE));
        }
        None => {}
    }
}

/// One device of a list. Returns whether it's to be removed.
fn device_row(ui: &mut Ui, d: &GuestDevice, sure: &mut Option<String>) -> bool {
    let mut remove = false;
    ui.horizontal(|ui| {
        dot(ui, d.online);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if d.this {
                ui.label(RichText::new("this device").size(11.5).color(c_muted()));
            } else if sure.as_deref() != Some(&d.key) && ui.small_button("Remove").on_hover_text("This device can't get in any more").clicked() {
                *sure = Some(d.key.clone());
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let name = if d.name.is_empty() { "A device" } else { &d.name };
                ui.add(egui::Label::new(emoji::person_text(name, 13.0)).truncate());
            });
        });
    });
    let last = if d.online { "online now".to_string() } else { format!("last here: {}", local_time(d.last)) };
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            note(ui, format!("Added: {} · {last}", local_time(d.added)));
        });
    });
    if sure.as_deref() == Some(&d.key) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Remove this device? It's out at once.");
            if red_button(ui, "Remove device") {
                remove = true;
                *sure = None;
            }
            if ui.button("Cancel").clicked() {
                *sure = None;
            }
        });
    }
    remove
}

fn name_of(p: &Guest) -> &str {
    if p.profile.name.is_empty() { "Someone" } else { &p.profile.name }
}

impl HearthApp {
    /// Open the guest list of the server on screen (`invite`: at the part for new people).
    pub(super) fn open_guests(&mut self, invite: bool) {
        let Some(c) = &self.client else { return };
        let mut w = self.guests_win.take().filter(|w| w.addr == c.addr).unwrap_or_else(|| GuestsWin { addr: c.addr.clone(), hours: 24, ..Default::default() });
        // Nothing from the last time it was open.
        (w.asked, w.ask, w.answer, w.sure, w.address) = (Weak::new(), None, None, None, None);
        w.to_invite = invite;
        self.guests_win = Some(w);
    }

    /// Someone's picture and name, cut off where the row ends.
    fn person_row(&mut self, ui: &mut Ui, p: &Guest, buttons: impl FnOnce(&mut Ui)) {
        ui.horizontal(|ui| {
            self.avatar(ui, &p.profile, 30.0, 0.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                buttons(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Room for what follows the name.
                    let room = (ui.available_width() - if p.admin { 90.0 } else { 50.0 }).max(40.0);
                    ui.scope(|ui| {
                        ui.set_max_width(room);
                        ui.add(egui::Label::new(emoji::person_text(name_of(p), 14.0).strong()).truncate());
                    });
                    if p.admin {
                        pill(ui, "HOST", c_accent_dark()).on_hover_text("Can manage the server");
                    }
                    if p.me {
                        ui.label(RichText::new("you").size(11.5).color(c_muted()));
                    }
                    dot(ui, p.online);
                });
            });
        });
    }

    pub(super) fn guests_window(&mut self, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else { return };
        if self.guests_win.as_ref().is_none_or(|w| w.addr != client.addr) || self.page.is_some() || client.status() != ConnStatus::Connected {
            return;
        }
        let Some(mut w) = self.guests_win.take() else { return };
        let (server, is_admin, port, features, list, reply) = {
            let mut s = client.shared.lock().unwrap();
            if w.asked.as_ptr() != Arc::as_ptr(&client.shared) && s.settings.features >= 2 {
                w.asked = Arc::downgrade(&client.shared);
                s.new_code = None;
                client.send(&C2S::GetGuests);
            }
            (s.server_name.clone(), s.is_admin, s.settings.port, s.settings.features, s.guests.clone(), s.new_code.take())
        };
        if features < 2 {
            self.toast("This server runs an older Hearth without a guest list. Update it on the host computer.");
            return;
        }
        if let Some(code) = w.receive(reply) {
            ctx.copy_text(code);
            self.toast("Address code copied");
        }
        if w.ask.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        let screen = ctx.content_rect().size();
        let width = (screen.x - 80.0).min(520.0);
        let mut open = true;
        let mut todo = Vec::new();
        let mut copied = false;
        egui::Window::new(if is_admin { "Guests" } else { "My devices" })
            .id(egui::Id::unique("guests-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.add(egui::Label::new(emoji::person_text(&server, 15.0).strong()).truncate());
                let Some(g) = &list else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Getting the list…");
                    });
                    return;
                };
                egui::ScrollArea::vertical().max_height(screen.y - 130.0).min_scrolled_height(screen.y - 130.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.set_width(width - 12.0);
                    if is_admin {
                        self.guests_admin(ui, &mut w, g, port, &mut todo, &mut copied);
                    } else {
                        self.guests_own(ui, &mut w, g, &mut todo, &mut copied);
                    }
                });
            });
        if copied {
            self.toast("Code copied");
        }
        for d in todo {
            match d {
                Do::Send(m) => client.send(&m),
                // One at a time, so an answer can't be taken for another's.
                Do::Code(ask) if w.ask.is_none() => {
                    client.shared.lock().unwrap().new_code = None;
                    w.answer = None;
                    client.send(&match &ask {
                        Ask::Invite { label } => C2S::MakeCode { admin: w.admin, hours: w.hours, label: label.clone() },
                        Ask::Device { account, .. } => C2S::MakeDeviceCode { account: account.clone() },
                        Ask::Address => C2S::MakeAddressCode,
                    });
                    w.ask = Some((ask, Instant::now()));
                }
                Do::Code(_) => {}
            }
        }
        if open {
            self.guests_win = Some(w);
        }
    }

    fn guests_admin(&mut self, ui: &mut Ui, w: &mut GuestsWin, g: &Guests, port: u16, todo: &mut Vec<Do>, copied: &mut bool) {
        let waiting: Vec<(&Guest, &GuestDevice)> = g.people.iter().flat_map(|p| p.devices.iter().filter(|d| d.waiting).map(move |d| (p, d))).collect();
        if !waiting.is_empty() {
            ui.add_space(6.0);
            panel(ui, Some(c_accent()), |ui| {
                ui.label(RichText::new("Waiting to be let in").size(16.0).strong());
                for (p, d) in &waiting {
                    self.person_row(ui, p, |ui| {
                        if ui.button("Turn away").clicked() {
                            todo.push(Do::Send(C2S::Approve { key: d.key.clone(), yes: false }));
                        }
                        if ui.add(accent_button("Let in")).clicked() {
                            todo.push(Do::Send(C2S::Approve { key: d.key.clone(), yes: true }));
                        }
                    });
                    note(ui, format!("On {}, asked: {}", if d.name.is_empty() { "a device" } else { &d.name }, local_time(d.added)));
                    // The name and picture are their own choice; the code is what you gave out.
                    note(ui, if d.code.is_empty() { "Used a code that wasn't made for anyone by name.".to_string() } else { format!("Used the code you made for: {}", d.code) });
                }
                note(ui, "Anyone can pick any name. If you're not sure, ask your friend another way before you let them in.");
            });
        }

        ui.add_space(10.0);
        if std::mem::take(&mut w.to_invite) && waiting.is_empty() {
            ui.scroll_to_cursor(Some(Align::TOP));
        }
        section_label(ui, "INVITE SOMEONE");
        panel(ui, None, |ui| {
            if !g.internet {
                ui.label(
                    RichText::new(
                        "Right now codes only work for people on the host's home or private network. To let them in from anywhere, open this \
                         server's ⚙ Settings on the host's computer and pick \"From anywhere, with a code\".",
                    )
                    .size(12.0)
                    .color(c_accent()),
                );
            }
            ui.horizontal(|ui| {
                ui.label("Who is it for?");
                ui.add(TextEdit::singleline(&mut w.name).hint_text("their name").char_limit(40).desired_width(f32::INFINITY));
            });
            ui.horizontal(|ui| {
                ui.label("Good for");
                for (hours, text) in [(1, "1 hour"), (24, "1 day"), (24 * 7, "1 week")] {
                    ui.selectable_value(&mut w.hours, hours, text);
                }
            });
            ui.checkbox(&mut w.admin, "Can manage the server");
            if w.admin {
                ui.label(RichText::new("They can invite and remove people and change the server. Only for someone you trust fully.").size(11.5).color(C_LIVE));
            }
            if ui.add_enabled(w.ask.is_none(), accent_button("Make a code")).clicked() {
                todo.push(Do::Code(Ask::Invite { label: w.name.trim().to_string() }));
            }
            match w.invite_answer() {
                Some((label, Ok((code, until)))) => {
                    let whom = if label.is_empty() { "New code".to_string() } else { format!("Code for {label}") };
                    ui.add(egui::Label::new(emoji::person_text(whom, 13.0).strong()).truncate());
                    let good = format!("Good until: {}.", local_time(*until));
                    code_box(ui, code, copied, &["Works once, for one person: send it privately.", &good]);
                    note(ui, "They paste it into Server Code under Join a server in Hearth and press Join.");
                }
                Some((_, Err(e))) => {
                    ui.label(RichText::new(e).color(C_LIVE));
                }
                None => {}
            }
        });

        ui.add_space(10.0);
        section_label(ui, "PEOPLE");
        for p in g.people.iter().filter(|p| !p.removed && (p.devices.is_empty() || p.devices.iter().any(|d| !d.waiting))) {
            ui.push_id(&p.account, |ui| panel(ui, None, |ui| self.guest_person(ui, w, p, todo, copied)));
        }

        let now = now_secs();
        let codes: Vec<_> = g.codes.iter().filter(|c| c.until > now).collect();
        if !codes.is_empty() {
            ui.add_space(10.0);
            section_label(ui, "CODES NOT USED YET");
            panel(ui, None, |ui| {
                for c in codes {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Cancel").on_hover_text("The code stops working").clicked() {
                                todo.push(Do::Send(C2S::CancelCode { id: c.id.clone() }));
                                w.answer = None;
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                // Named here: the server cuts its own wording short for long names.
                                let device_of = c.account.as_ref().and_then(|a| g.people.iter().find(|p| p.account == *a));
                                let label = match device_of {
                                    Some(p) => format!("New device for {}", name_of(p)),
                                    None if c.label.is_empty() => "Someone".into(),
                                    None => c.label.clone(),
                                };
                                ui.add(egui::Label::new(emoji::person_text(label, 13.0)).truncate());
                            });
                        });
                    });
                    note(ui, format!("Good until: {}{}", local_time(c.until), if c.admin { " · can manage the server" } else { "" }));
                }
            });
        }

        ui.add_space(10.0);
        section_label(ui, "GETTING IN");
        panel(ui, None, |ui| {
            let mut approve = g.approve;
            if ui.checkbox(&mut approve, "Ask me before letting new people in").changed() {
                todo.push(Do::Send(C2S::SetDoor { approve, address: g.address.clone() }));
            }
            ui.add_space(6.0);
            ui.label("Your own address (optional)");
            note(ui, "If you opened the port by hand, or have a name for your home's internet connection, type it here so codes use it.");
            let mut text = w.address.clone().unwrap_or_else(|| g.address.clone());
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut text).hint_text("home.example.org").char_limit(120).desired_width((ui.available_width() - 80.0).max(100.0)));
                let changed = text.trim() != g.address;
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(changed, egui::Button::new("Save")).clicked() || enter) && changed {
                    todo.push(Do::Send(C2S::SetDoor { approve: g.approve, address: text.trim().to_string() }));
                }
            });
            w.address = (text != g.address).then_some(text);
            ui.add_space(6.0);
            if g.addrs.is_empty() {
                note(ui, "Nobody else can reach this server right now.");
            } else {
                ui.label("Can be reached at");
                for a in &g.addrs {
                    ui.add(egui::Label::new(RichText::new(a).monospace().size(11.5)).truncate());
                }
            }
            if g.internet {
                note(ui, router_words(&g.router, port));
            }
            ui.add_space(6.0);
            if ui.add_enabled(w.ask.is_none(), egui::Button::new("Copy address code")).clicked() {
                todo.push(Do::Code(Ask::Address));
            }
            note(ui, "For when your address changes: it tells people already on the list where the server is. Safe to give to everybody, and it never lets anyone new in.");
            match w.answer_for(&Ask::Address) {
                Some(Ok((code, _))) => code_box(ui, code, copied, &["Copied. They paste it into Server Code under Join a server."]),
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(C_LIVE));
                }
                None => {}
            }
        });

        let removed: Vec<&Guest> = g.people.iter().filter(|p| p.removed).collect();
        if !removed.is_empty() {
            ui.add_space(10.0);
            egui::CollapsingHeader::new(format!("Removed ({})", removed.len())).id_salt("removed-guests").show(ui, |ui| {
                note(ui, "They can't get in. A new code lets one of them back in.");
                for p in removed {
                    self.person_row(ui, p, |_| {});
                }
            });
        }
    }

    /// One person in an admin's list, with their devices and what can be done.
    fn guest_person(&mut self, ui: &mut Ui, w: &mut GuestsWin, p: &Guest, todo: &mut Vec<Do>, copied: &mut bool) {
        self.person_row(ui, p, |_| {});
        for d in p.devices.iter().filter(|d| !d.waiting) {
            if device_row(ui, d, &mut w.sure) {
                todo.push(Do::Send(C2S::RemoveDevice { key: d.key.clone() }));
                w.answer = None;
            }
        }
        if p.devices.is_empty() {
            note(ui, "No devices on the list: came in from the host's computer, home or private network.");
        }
        // Someone who joined without an account number can't have a second device.
        let can_add = !p.account.starts_with("device:");
        let ask = Ask::Device { account: Some(p.account.clone()), name: p.profile.name.clone() };
        ui.horizontal_wrapped(|ui| {
            if can_add && ui.add_enabled(w.ask.is_none(), egui::Button::new("Add a device")).on_hover_text("A code for one more device of this account").clicked() {
                todo.push(Do::Code(ask.clone()));
            }
            if !p.me {
                if ui.button(if p.admin { "Not admin any more" } else { "Make admin" }).clicked() {
                    todo.push(Do::Send(C2S::SetAdmin { account: p.account.clone(), admin: !p.admin }));
                }
                if ui.button(RichText::new("Remove person").color(C_LIVE)).clicked() {
                    w.sure = Some(p.account.clone());
                }
            }
        });
        if w.sure.as_deref() == Some(&p.account) {
            ui.label(format!("Remove {}? They're out at once. A new code lets them back in.", name_of(p)));
            ui.horizontal(|ui| {
                if red_button(ui, "Yes, remove") {
                    todo.push(Do::Send(C2S::RemovePerson { account: p.account.clone() }));
                    (w.sure, w.answer) = (None, None);
                }
                if ui.button("Cancel").clicked() {
                    w.sure = None;
                }
            });
        }
        device_answer(ui, w.answer_for(&ask), if p.me { "your" } else { "their" }, copied);
    }

    /// For everyone else: their own devices.
    fn guests_own(&mut self, ui: &mut Ui, w: &mut GuestsWin, g: &Guests, todo: &mut Vec<Do>, copied: &mut bool) {
        w.to_invite = false;
        section_label(ui, "YOUR DEVICES ON THIS SERVER");
        let me = g.people.iter().find(|p| p.me);
        let devices = me.map(|p| p.devices.as_slice()).unwrap_or_default();
        panel(ui, None, |ui| {
            for d in devices {
                if device_row(ui, d, &mut w.sure) {
                    todo.push(Do::Send(C2S::RemoveDevice { key: d.key.clone() }));
                    w.answer = None;
                }
            }
            // Only a device that came in with a code can vouch for another.
            if !devices.iter().any(|d| d.this) {
                note(ui, "This device didn't come in with a code, so it can't add others. Ask the host for a device code.");
                return;
            }
            let ask = Ask::Device { account: None, name: String::new() };
            if ui.add_enabled(w.ask.is_none(), accent_button("Add another device")).clicked() {
                todo.push(Do::Code(ask.clone()));
            }
            device_answer(ui, w.answer_for(&ask), "your", copied);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_answer_is_not_shown_under_another() {
        let ann = Ask::Device { account: Some("a".into()), name: "Ann".into() };
        assert!(answers(&ann, 5, "Ann's new device"));
        assert!(!answers(&ann, 5, "Ben's new device"));
        assert!(!answers(&Ask::Invite { label: "Sam".into() }, 5, "Kim"));
        assert!(answers(&Ask::Invite { label: String::new() }, 5, ""));
        assert!(!answers(&Ask::Invite { label: String::new() }, 0, ""), "an address code isn't an invite");
        assert!(answers(&Ask::Address, 0, ""));
        assert!(!answers(&Ask::Address, 5, ""));

        let mut w = GuestsWin { ask: Some((ann.clone(), Instant::now())), ..Default::default() };
        w.receive(Some(Ok(("x".into(), 5, "Ben's new device".into()))));
        assert!(w.answer_for(&ann).is_none() && w.ask.is_some());
        w.receive(Some(Ok(("y".into(), 5, "Ann's new device".into()))));
        assert_eq!(w.answer_for(&ann), Some(&Ok(("y".into(), 5))));
        assert!(w.answer_for(&Ask::Address).is_none());
    }

    #[test]
    fn the_router_in_plain_words() {
        assert!(router_words("off", 7000).contains("port 7000"));
        assert!(router_words("forwarded", 7000).contains("opened"));
        let failed = router_words("failed: no gateway", 7000);
        assert!(failed.contains("(no gateway)") && !failed.contains("failed:"));
    }
}
