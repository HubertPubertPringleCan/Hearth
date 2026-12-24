//! Staying in a call while looking at other servers. The server on screen is `HearthApp`'s own
//! (`client`, `view`, …). When you go somewhere else during a call, all of that is put aside as
//! an `Away` and kept running: its sound, streams and windows carry on, and a bar at the bottom of
//! the window has the call's buttons. It ends when you leave the call or join another.

use super::*;
use egui::{Align, Layout};

/// A server put aside because its call is still going.
#[derive(Default)]
pub(super) struct Away {
    client: Option<Client>,
    my_call: Option<u32>,
    view: Option<MainView>,
    watching: BTreeSet<u32>,
    decoder_attempts: HashMap<u32, usize>,
    focus_stream: Option<u32>,
    pops: HashMap<u32, Arc<std::sync::Mutex<watch::Pop>>>,
    zooms: HashMap<u32, watch::Zoom>,
    test_people: std::collections::BTreeMap<u32, crate::testbot::TestPerson>,
    test_channel: u32,
    join_password: String,
    composer: String,
    drafts: HashMap<u32, Vec<drafts::DraftFile>>,
    thumbs: HashMap<u64, TextureHandle>,
    fulls: HashMap<u64, TextureHandle>,
}

impl Away {
    pub(super) fn into_client(self) -> Option<Client> {
        self.client
    }

    /// Conversations stay when servers don't; those are hung up on.
    pub(super) fn keep_without_staying(&self) -> bool {
        let dm = self.client.as_ref().is_some_and(|c| c.is_dm());
        if let Some(c) = self.client.as_ref().filter(|_| !dm) {
            c.disconnect();
        }
        dm
    }
}

impl HearthApp {
    /// Trade places with the server put aside (twice: back to normal).
    fn swap_away(&mut self) {
        let Some(mut a) = self.away.take() else { return };
        self.exchange(&mut a);
        self.in_away = !self.in_away;
        self.away = Some(a);
    }

    fn exchange(&mut self, a: &mut Away) {
        use std::mem::swap;
        let theirs = a.view.unwrap_or(MainView::Text);
        a.view = Some(std::mem::replace(&mut self.view, theirs));
        swap(&mut self.client, &mut a.client);
        swap(&mut self.my_call, &mut a.my_call);
        swap(&mut self.watching, &mut a.watching);
        swap(&mut self.decoder_attempts, &mut a.decoder_attempts);
        swap(&mut self.focus_stream, &mut a.focus_stream);
        swap(&mut self.pops, &mut a.pops);
        swap(&mut self.zooms, &mut a.zooms);
        swap(&mut self.test_people, &mut a.test_people);
        swap(&mut self.test_channel, &mut a.test_channel);
        swap(&mut self.join_password, &mut a.join_password);
        swap(&mut self.composer, &mut a.composer);
        swap(&mut self.drafts, &mut a.drafts);
        swap(&mut self.thumbs, &mut a.thumbs);
        swap(&mut self.fulls, &mut a.fulls);
    }

    /// Do something with the server the call is on, whether it's on screen or put aside.
    pub(super) fn on_call_server<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let swap = self.away.is_some() && !self.in_away;
        if swap {
            self.swap_away();
        }
        let r = f(self);
        if swap {
            self.swap_away();
        }
        r
    }

    /// The server whose call you're in (else the one on screen).
    pub(super) fn call_client(&self) -> Option<Client> {
        match &self.away {
            Some(a) if !self.in_away => a.client.clone(),
            _ => self.client.clone(),
        }
    }

    pub(super) fn call_addr(&self) -> Option<String> {
        match &self.away {
            Some(a) => a.client.as_ref().map(|c| c.addr.clone()),
            None => self.my_call.and(self.client.as_ref()).map(|c| c.addr.clone()),
        }
    }

    /// Leave the screen of the current server. It stays connected in the background, and so does a
    /// call there.
    pub(super) fn go_elsewhere(&mut self) {
        self.page = None;
        self.picker = None;
        self.look_draft = None;
        let Some(c) = self.client.clone() else { return };
        let connected = c.status() == ConnStatus::Connected;
        self.leave_full_screen();
        self.close_server_windows();
        if self.my_call.is_some() && connected && self.away.is_none() {
            c.set_hidden(true);
            let mut a = Box::<Away>::default();
            self.exchange(&mut a);
            self.away = Some(a);
        } else {
            self.park();
        }
    }

    /// Put the server on screen (without a call) aside, connected if that's wanted.
    fn park(&mut self) {
        let Some(c) = self.client.clone() else { return };
        let refused = matches!(c.status(), ConnStatus::Failed(e) if e.starts_with(crate::client::REJECTED));
        if refused || !(c.is_dm() || self.settings.stay_connected) {
            self.disconnect();
            return;
        }
        for u in std::mem::take(&mut self.watching) {
            c.send(&C2S::Unwatch { user: u });
        }
        c.video.lock().unwrap().clear();
        *c.audio.lock().unwrap() = None;
        c.set_hidden(true);
        self.my_call = None;
        self.rejoin = None;
        self.focus_stream = None;
        self.pops.clear();
        self.zooms.clear();
        self.test_people.clear();
        self.view = MainView::Text;
        let mut a = Box::<Away>::default();
        self.exchange(&mut a);
        self.parked.insert(c.addr, a);
    }

    /// Put a server on screen: at once if it's still connected, else by connecting now.
    pub(super) fn show_server(&mut self, ctx: &egui::Context, addr: &str, password: String) {
        let mut a = self.parked.remove(addr).unwrap_or_default();
        let gone = a.client.as_ref().is_none_or(|c| matches!(c.status(), ConnStatus::Failed(_)));
        if let Some(id) = addr.strip_prefix(crate::dm::PREFIX) {
            a.client = crate::dm::client(id);
        } else if gone {
            a.client = Some(self.new_client(ctx, addr, &password));
        }
        a.join_password = password;
        self.exchange(&mut a);
        if let Some(c) = &self.client {
            c.set_hidden(false);
        }
    }

    /// Back to the server the call is on.
    pub(super) fn return_to_call(&mut self) {
        let Some(mut a) = self.away.take() else { return };
        // What's on screen now has no call; the share belongs to the one that has.
        let share = self.share.take();
        self.go_elsewhere();
        self.share = share;
        self.exchange(&mut a);
        if let Some(c) = &self.client {
            c.set_hidden(false);
        }
    }

    /// Hang up on the server put aside.
    pub(super) fn end_away(&mut self) {
        let Some(mut a) = self.away.take() else { return };
        self.exchange(&mut a);
        if let Some(c) = self.client.clone() {
            self.leave_call(&c);
        }
        self.park();
        self.exchange(&mut a);
    }

    /// Every server and conversation this window holds a connection to.
    pub(super) fn every_client(&self) -> Vec<Client> {
        let servers = self.parked.values().filter_map(|a| a.client.clone());
        self.client.iter().cloned().chain(self.away.iter().filter_map(|a| a.client.clone())).chain(servers).filter(|c| !c.is_dm()).collect()
    }

    /// How long until a lost server is tried again (None: now).
    fn due(&mut self, addr: &str) -> bool {
        let r = self.retry.entry(addr.to_string()).or_insert((Instant::now() + Duration::from_secs(2), Duration::from_secs(4)));
        if r.0 > Instant::now() {
            return false;
        }
        *r = (Instant::now() + r.1, (r.1 * 2).min(Duration::from_secs(120)));
        true
    }

    /// Keep the server on screen connected: when it's lost, try again by itself and go back into
    /// the call.
    pub(super) fn screen_upkeep(&mut self, ctx: &egui::Context) {
        let Some(c) = self.client.clone() else { return };
        if let Some(id) = c.addr.strip_prefix(crate::dm::PREFIX) {
            if self.page.is_none() && ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                crate::dm::read(id);
            }
            return;
        }
        match c.status() {
            ConnStatus::Connected => {
                self.retry.remove(&c.addr);
                if let Some(ch) = self.rejoin.take() {
                    let view = self.view;
                    if c.shared.lock().unwrap().channels.iter().any(|x| x.id == ch) {
                        self.join_call(&c, ch);
                    }
                    self.view = view;
                }
                self.remember_look(&c);
            }
            ConnStatus::Failed(e) if !e.starts_with(crate::client::REJECTED) => {
                ctx.request_repaint_after(Duration::from_secs(1));
                if let Some(ch) = self.my_call.take() {
                    self.rejoin = Some(ch);
                    if self.away.is_none() {
                        if let Some(s) = self.share.take() {
                            s.stop();
                        }
                    }
                }
                if self.due(&c.addr) {
                    self.watching.clear();
                    self.client = Some(self.new_client(ctx, &c.addr, &self.join_password.clone()));
                }
            }
            _ => {}
        }
    }

    /// Keep a server's name and picture for the list on the left.
    fn remember_look(&mut self, c: &Client) {
        let (icon, name) = {
            let s = c.shared.lock().unwrap();
            if let Some(d) = self.settings.doors.get_mut(&c.addr) {
                // The code's pass is used up, and the server knows best where it is.
                if d.pass.is_some() || (!s.addrs.is_empty() && d.addrs != s.addrs) {
                    d.pass = None;
                    if !s.addrs.is_empty() {
                        d.addrs = s.addrs.clone();
                    }
                    self.settings.save();
                }
            }
            (s.settings.icon.clone(), s.server_name.clone())
        };
        if let Some(s) = self.settings.saved.iter_mut().find(|s| s.addr == c.addr && (s.icon != icon || s.label != name)) {
            (s.icon, s.label) = (icon, name);
            self.settings.save();
        }
    }

    /// The servers that aren't on screen: notifications, and connecting them (again).
    pub(super) fn parked_upkeep(&mut self, ctx: &egui::Context) {
        let mut aside: Vec<Client> = self.parked.values().filter_map(|a| a.client.clone()).filter(|c| !c.is_dm()).collect();
        let open = self.client.as_ref().map(|c| c.addr.clone());
        aside.extend(crate::dm::clients().into_iter().filter(|c| Some(&c.addr) != open.as_ref()));
        for c in &aside {
            let quiet = {
                let mut s = c.shared.lock().unwrap();
                if !c.is_dm() {
                    s.notices.clear();
                }
                s.incoming.is_empty()
            };
            if !quiet {
                let members = c.shared.lock().unwrap().members.clone();
                self.notifications(ctx, c, &members, false);
            }
        }
        // Where I can be messaged changed: tell the servers.
        let contact = crate::dm::my_contact();
        if contact != self.told_contact {
            if let Some(contact) = &contact {
                for c in self.every_client().iter().filter(|c| c.status() == ConnStatus::Connected) {
                    c.send(&C2S::UpdateContact { contact: contact.clone() });
                }
            }
            self.told_contact = contact;
        }
        if self.servers_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.servers_checked = Some(Instant::now());
        // Test hook: pictures of single servers stay as they are unless asked for.
        if !self.settings.stay_connected || (self.screenshot.is_some() && std::env::var_os("HEARTH_TEST_STAY").is_none()) {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(5));
        let call = self.call_addr();
        for s in self.settings.saved.clone() {
            if open.as_ref() == Some(&s.addr) || call.as_ref() == Some(&s.addr) || self.left.contains(&s.addr) {
                continue;
            }
            match self.parked.get(&s.addr).and_then(|a| a.client.clone()).map(|c| (c.status(), c)) {
                Some((ConnStatus::Connected, c)) => {
                    self.retry.remove(&s.addr);
                    self.remember_look(&c);
                }
                Some((ConnStatus::Failed(e), old)) if !e.starts_with(crate::client::REJECTED) => {
                    if self.due(&s.addr) {
                        let c = self.new_client(ctx, &s.addr, &s.password);
                        c.set_hidden(true);
                        // What was unread stays unread.
                        c.shared.lock().unwrap().unread = std::mem::take(&mut old.shared.lock().unwrap().unread);
                        if let Some(a) = self.parked.get_mut(&s.addr) {
                            a.client = Some(c);
                        }
                    }
                }
                Some(_) => {}
                None => {
                    let c = self.new_client(ctx, &s.addr, &s.password);
                    c.set_hidden(true);
                    self.parked.insert(s.addr.clone(), Box::new(Away { client: Some(c), join_password: s.password.clone(), ..Default::default() }));
                }
            }
        }
        // Servers taken off the list.
        let saved: BTreeSet<String> = self.settings.saved.iter().map(|s| s.addr.clone()).collect();
        self.parked.retain(|addr, a| {
            let keep = saved.contains(addr) || addr.starts_with(crate::dm::PREFIX);
            if let Some(c) = a.client.as_ref().filter(|_| !keep) {
                c.disconnect();
            }
            keep
        });
    }

    /// Unread messages on a server, and whether it's connected right now.
    pub(super) fn server_state(&self, addr: &str) -> (u32, bool) {
        let on = |c: &Client| c.addr == addr;
        let c = self.client.iter().chain(self.away.iter().filter_map(|a| a.client.as_ref())).chain(self.parked.get(addr).and_then(|a| a.client.as_ref())).find(|c| on(c));
        c.map_or((0, false), |c| {
            let s = c.shared.lock().unwrap();
            (s.unread.values().sum(), s.status == ConnStatus::Connected)
        })
    }

    pub(super) fn away_upkeep(&mut self, ctx: &egui::Context) {
        if self.away.is_none() {
            return;
        }
        self.swap_away();
        self.session_upkeep(ctx);
        let lost = self.client.as_ref().is_none_or(|c| matches!(c.status(), ConnStatus::Failed(_)));
        let over = self.my_call.is_none();
        self.swap_away();
        if lost || over {
            self.toast(if lost { "The call ended: the connection to its server was lost." } else { "The call ended." });
            self.end_away();
        } else if std::mem::take(&mut self.want_call) {
            self.return_to_call();
        }
    }

    /// The bar at the bottom while the call is on a server that isn't on screen.
    pub(super) fn call_bar(&mut self, ui: &mut Ui) {
        if self.away.is_none() {
            return;
        }
        let (mut open, mut leave) = (false, false);
        self.swap_away();
        egui::Panel::bottom("callbar").exact_size(48.0).resizable(false).frame(Frame::new().fill(Color32::from_rgb(0x18, 0x22, 0x1c)).inner_margin(Margin::symmetric(12, 4))).show(ui, |ui| {
            let Some(client) = self.client.clone() else { return };
            let (server, call, ping, me, people) = {
                let s = client.shared.lock().unwrap();
                let call = s.channels.iter().find(|c| Some(c.id) == self.my_call).map(|c| c.name.clone()).unwrap_or_default();
                let people: Vec<Member> = s.members.values().filter(|m| m.call.is_some() && m.call == self.my_call).cloned().collect();
                (s.server_name.clone(), call, s.ping_ms, s.me, people)
            };
            ui.horizontal_centered(|ui| {
                dot_label(ui, RichText::new(format!("In a call: {call}")).color(C_GREEN).strong(), C_GREEN);
                ui.label(RichText::new(format!("{server}{}", ping.map(|p| format!(" · {p} ms")).unwrap_or_default())).color(c_muted()).size(12.5));
                let room = ((ui.available_width() - 470.0) / 32.0).max(0.0) as usize;
                for m in people.iter().take(room.min(8)) {
                    let level = self.talk_level(&client, m.id, me);
                    self.avatar(ui, &m.profile, 26.0, level).on_hover_text(m.name());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    leave = ui.add(colored_button("✆ Leave call", C_LIVE)).clicked();
                    open = ui.add(colored_button("Back to the call", C_GO)).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center).with_main_align(Align::Max), |ui| self.call_buttons(ui, &client));
                });
            });
        });
        self.swap_away();
        if leave {
            self.end_away();
        } else if open {
            self.return_to_call();
        }
    }
}
