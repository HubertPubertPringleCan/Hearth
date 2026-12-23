//! The server view: channels, the user area, members, chat, call screens and the stream stage.

use super::watch::Press;
use super::*;
use crate::client::{human_size, overall_progress, pick_files, FileState, AUTO_PREVIEW_BYTES};
use egui::{Align, Key, KeyboardShortcut, Layout, Modifiers, Rect, TextEdit};

impl HearthApp {
    pub(super) fn server_view(&mut self, ui: &mut Ui, full: bool) {
        let look = self.server_look();
        if theme().over_background {
            // Nothing moves behind a stream.
            let mut look = look;
            if self.view == MainView::Stage {
                look.effect.clear();
            }
            if self.view != MainView::Stage {
                self.paint_look(ui, ui.available_rect_before_wrap(), &look, 0.0);
            }
        }
        if self.look_draft.is_some() && !full {
            self.customize_panel(ui);
        }
        let dm = self.open_dm();
        if !full {
            if dm.is_some() {
                let narrow = self.settings.sidebar_collapsed;
                egui::Panel::left("chats")
                    .exact_size(if narrow { strip::STRIP_W } else { self.settings.sidebar_width.clamp(220.0, 320.0) })
                    .resizable(false)
                    .frame(Frame::new().fill(over(c_side())))
                    .show(ui, |ui| self.dm_side(ui, narrow));
            } else if self.settings.sidebar_collapsed {
                egui::Panel::left("channels-strip")
                    .exact_size(strip::STRIP_W)
                    .resizable(false)
                    .frame(Frame::new().fill(over(c_side())))
                    .show(ui, |ui| self.server_strip(ui));
            } else {
                self.resizable_sidebar(ui);
            }
            if self.view == MainView::Text && dm.is_none() && self.look_draft.is_none() && ui.available_width() > 900.0 {
                egui::Panel::right("members")
                    .exact_size(230.0)
                    .resizable(false)
                    .frame(Frame::new().fill(over(c_side())))
                    .show(ui, |ui| self.members_panel(ui));
            }
            egui::Panel::top("topbar")
                .exact_size(48.0)
                .frame(Frame::new().fill(over(c_main())).stroke(Stroke::new(1.0, over(c_rail()))))
                .show(ui, |ui| match &dm {
                    Some(id) => self.dm_bar(ui, id),
                    None => self.top_bar(ui),
                });
        }
        match self.view {
            MainView::Text => {
                let ch = self.client.as_ref().map(|c| c.shared.lock().unwrap().current_channel).unwrap_or(0);
                self.chat(ui, ch);
            }
            MainView::Call(ch) => self.call_screen(ui, ch),
            MainView::Stage => self.stage(ui),
        }
    }

    /// The left side of a conversation: the others, and your own area below.
    fn dm_side(&mut self, ui: &mut Ui, narrow: bool) {
        let Some(client) = self.client.clone() else { return };
        if narrow {
            let short = ui.available_height() < 620.0;
            self.strip_tools(ui, &client, crate::dm::ME, short);
        } else {
            self.me_area(ui, &client, crate::dm::ME);
        }
        self.chat_list(ui, narrow);
    }

    fn me_area(&mut self, ui: &mut Ui, client: &Client, me: u32) {
        egui::Panel::bottom("me")
            .exact_size(if self.on_call_screen() { 84.0 } else if self.my_call.is_some() { 118.0 } else { 62.0 })
            .frame(Frame::new().fill(over(c_panel())).inner_margin(Margin::symmetric(10, 8)))
            .show(ui, |ui| self.me_panel(ui, client, me));
    }

    /// The full channel list, as wide as last dragged.
    fn resizable_sidebar(&mut self, ui: &mut Ui) {
        // The channel list can be dragged wider or narrower. The chat always keeps room: in a
        // small window the list gives way first, and grows back to the chosen width when the
        // window does.
        const SIDE_MIN: f32 = 180.0;
        const SIDE_MAX: f32 = 480.0;
        const CHAT_MIN: f32 = 340.0;
        let room = (ui.available_width() - CHAT_MIN).clamp(SIDE_MIN, SIDE_MAX);
        let wanted = self.settings.sidebar_width.clamp(SIDE_MIN, SIDE_MAX);
        let width = wanted.min(room);
        let panel_id = ui.scope_id().with_salt(egui::IdSalt::new("channels"));
        let dragging = ui.ctx().is_being_dragged(panel_id.with("__resize"));
        if !dragging {
            // Show the chosen width (or what fits) rather than the size from the last frame.
            let state = egui::containers::panel::PanelState::load(ui.ctx(), panel_id);
            if state.map_or(true, |st| (st.outer_rect.width() - width).abs() > 0.5) {
                let top = ui.max_rect().min;
                let rect = Rect::from_min_size(top, vec2(width, ui.max_rect().height()));
                ui.ctx().data_mut(|d| d.insert_persisted(panel_id, egui::containers::panel::PanelState { outer_rect: rect }));
            }
        }
        let resp = egui::Panel::left("channels")
            .resizable(true)
            .default_size(width)
            .size_range(SIDE_MIN..=room)
            .frame(Frame::new().fill(over(c_side())))
            .show(ui, |ui| self.server_sidebar(ui));
        if dragging {
            let w = resp.response.rect.width().round();
            if (w - self.settings.sidebar_width).abs() >= 1.0 {
                self.settings.sidebar_width = w;
                self.sidebar_dirty = true;
            }
        } else if self.sidebar_dirty {
            self.sidebar_dirty = false;
            self.settings.save();
        }
        // Dragged far past its narrowest: fold it up.
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let before = panel_id.with("width-before-drag");
        if !dragging {
            ui.ctx().data_mut(|d| d.insert_temp(before, self.settings.sidebar_width));
        } else if pointer.is_some_and(|p| p.x < resp.response.rect.left() + SIDE_MIN * 0.55) {
            // Expanding brings back the width from before this drag.
            if let Some(w) = ui.ctx().data(|d| d.get_temp(before)) {
                self.settings.sidebar_width = w;
            }
            self.set_sidebar_collapsed(true);
        }
    }

    fn server_sidebar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let Some(client) = self.client.clone() else { return };
        let (server_name, channels, current, unread, members, me, is_admin, guest_list) = {
            let s = client.shared.lock().unwrap();
            (s.server_name.clone(), s.channels.clone(), s.current_channel, s.unread.clone(), s.members.clone(), s.me, s.is_admin, s.settings.features >= 2)
        };
        let addr = client.addr.clone();

        self.me_area(ui, &client, me);

        Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                // A long name is shortened so the buttons always fit.
                let room = ui.available_width() - if is_admin { 130.0 } else { 44.0 };
                ui.scope(|ui| {
                    ui.set_max_width(room.max(40.0));
                    ui.add(egui::Label::new(emoji::person_text(&server_name, 16.0).strong()).truncate());
                });
                if is_admin {
                    pill(ui, "HOST", c_accent_dark());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("«").on_hover_text("Collapse to icons").clicked() {
                        self.set_sidebar_collapsed(true);
                    }
                    if is_admin && ui.button("⚙").on_hover_text("Server settings").clicked() {
                        self.server_draft = Some(ServerDraft::default());
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if guest_list {
                        let (label, tip) = if is_admin { ("Guests", "Who can get in, and codes") } else { ("Devices", "Your devices on this server") };
                        if ui.small_button(label).on_hover_text(tip).clicked() {
                            self.open_guests(false);
                        }
                    }
                    let tip = if is_admin && guest_list { "Make a code for a friend" } else { "Copy the address to invite people" };
                    if ui.small_button("Invite").on_hover_text(tip).clicked() {
                        self.invite_here(&ctx, &addr, is_admin && guest_list);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&addr).size(11.5).color(c_muted())).truncate());
                    });
                });
            });
        });
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::ZERO, over(c_rail()));

        let mut watch = None;
        let mut popup = None;
        let mut join = None;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(8, 10)).show(ui, |ui| {
                section_label(ui, "TEXT CHANNELS");
                for ch in channels.iter().filter(|c| c.kind == ChannelKind::Text) {
                    let selected = ch.id == current && self.view == MainView::Text;
                    let count = unread.get(&ch.id).copied().unwrap_or(0);
                    if channel_row(ui, "#", &ch.name, selected, count).clicked() {
                        let mut s = client.shared.lock().unwrap();
                        s.current_channel = ch.id;
                        s.unread.remove(&ch.id);
                        self.view = MainView::Text;
                    }
                }
                ui.add_space(12.0);
                section_label(ui, "VOICE CHANNELS");
                for ch in channels.iter().filter(|c| c.kind == ChannelKind::Voice) {
                    let selected = self.view == MainView::Call(ch.id);
                    let count = unread.get(&ch.id).copied().unwrap_or(0);
                    let resp = channel_row(ui, "🔊", &ch.name, selected, count);
                    if resp.clicked() {
                        client.shared.lock().unwrap().unread.remove(&ch.id);
                        self.view = MainView::Call(ch.id);
                    }
                    if resp.double_clicked() && self.my_call != Some(ch.id) {
                        join = Some(ch.id);
                    }
                    for m in members.values().filter(|m| m.call == Some(ch.id)) {
                        let level = self.talk_level(&client, m.id, me);
                        ui.horizontal(|ui| {
                            ui.add_space(22.0);
                            if self.avatar(ui, &m.profile, 24.0, level).clicked() {
                                popup = Some(m.id);
                            }
                            let r = ui.add(egui::Label::new(emoji::person_text(m.name(), 14.0).color(if level > 0.0 { c_text() } else { c_muted() })).sense(Sense::click()));
                            if r.clicked() {
                                popup = Some(m.id);
                            }
                            if m.deafened {
                                ui.label(RichText::new("🎧").color(C_LIVE)).on_hover_text("Deafened");
                            } else if m.muted {
                                ui.label(RichText::new("🔇").color(C_LIVE)).on_hover_text("Muted");
                            }
                        });
                        // A stream gets its own row: click to watch.
                        if m.stream.is_some() {
                            if stream_row(ui, m.name(), m.id == me).clicked() && m.id != me {
                                watch = Some(m.id);
                            }
                        }
                    }
                }
                for m in members.values().filter(|m| m.call.is_none() && m.stream.is_some()) {
                    if stream_row(ui, m.name(), m.id == me).clicked() && m.id != me {
                        watch = Some(m.id);
                    }
                }
            });
        });
        if let Some(u) = watch {
            self.watch(u);
        }
        if let Some(u) = popup {
            self.member_popup = Some(u);
        }
        if let Some(ch) = join {
            self.join_call(&client, ch);
        }
    }

    /// How this window reaches the server over the Hearth network: direct or through a relay.
    pub(super) fn path_label(&self) -> Option<String> {
        let addr = self.client.as_ref()?.addr.clone();
        let host = addr.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or(addr);
        let mesh = self.mesh.lock().unwrap().clone()?;
        let peer = mesh.peers.iter().find(|p| p.ip.as_deref() == Some(host.as_str()))?;
        Some(match peer.direct {
            Some(true) => "direct connection".into(),
            Some(false) => "through a relay (slower: lower the bitrate if it stutters)".into(),
            None => return None,
        })
    }

    /// "Invite" inside a server: a code where there's a guest list to put people on, else the address.
    pub(super) fn invite_here(&mut self, ctx: &egui::Context, addr: &str, code: bool) {
        if code {
            self.open_guests(true);
        } else {
            ctx.copy_text(self.invite_address(addr));
            self.toast("Invite address copied");
        }
    }

    pub(super) fn invite_address(&self, addr: &str) -> String {
        if addr.starts_with("127.0.0.1") || addr.starts_with("localhost") {
            let port: u16 = addr.rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
            if let Some(st) = self.host_status.iter().flatten().find(|s| s.port == port) {
                let tail = self.tailnet.lock().unwrap().clone().filter(|t| t.connected());
                if st.access != crate::server::Access::Internet {
                    if let Some(host) = tail.and_then(|t| t.dns_name.or(t.ipv4)) {
                        return format!("{host}:{}", st.port);
                    }
                    return format!("{}:{}", st.lan_ip, st.port);
                }
                let ip = st.public_ip.clone().unwrap_or_else(|| st.lan_ip.clone());
                return format!("{ip}:{}", st.port);
            }
        }
        addr.to_string()
    }

    /// Bottom-left: profile, notifications and settings; once in a call, voice controls.
    fn me_panel(&mut self, ui: &mut Ui, client: &Client, me: u32) {
        let on_call_screen = self.on_call_screen();
        if let Some(call) = self.my_call {
            let call_name = client
                .shared
                .lock()
                .unwrap()
                .channels
                .iter()
                .find(|c| c.id == call)
                .map(|c| c.name.clone())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                dot_label(ui, RichText::new(format!("Voice: {call_name}")).color(C_GREEN).strong().size(12.5), C_GREEN);
                if let Some(p) = client.shared.lock().unwrap().ping_ms {
                    ui.label(RichText::new(format!("{p} ms")).color(c_muted()).size(11.5));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !on_call_screen && ui.add(colored_button("✆ Leave", C_LIVE)).on_hover_text("Leave the call").clicked() {
                        self.leave_call(client);
                    }
                });
            });
            // The call screen has these buttons already.
            if !on_call_screen {
                ui.horizontal(|ui| self.call_buttons(ui, client));
            }
        }
        ui.horizontal(|ui| {
            let p = self.settings.profile.clone();
            let level = self.talk_level(client, me, me);
            if self.avatar(ui, &p, 34.0, level).on_hover_text("Edit profile").clicked() {
                self.open_profile();
            }
            // The buttons on the right keep their place; long names are cut short.
            let room = ui.available_width() - if self.my_call.is_none() { 84.0 } else { 44.0 };
            ui.vertical(|ui| {
                ui.set_max_width(room.max(30.0));
                ui.add(egui::Label::new(emoji::person_text(&p.name, 14.0).strong()).truncate());
                let status = if self.share.as_ref().map_or(false, |s| s.phase() == SharePhase::Live) {
                    "Streaming".to_string()
                } else if self.my_call.is_some() {
                    "In a call".to_string()
                } else if !p.status.is_empty() {
                    p.status.clone()
                } else {
                    "Online".to_string()
                };
                ui.add(egui::Label::new(emoji::person_text(status, 11.5).color(c_muted())).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("⚙").on_hover_text("Settings").clicked() {
                    self.open_settings(if self.my_call.is_some() { SettingsTab::Audio } else { SettingsTab::Account });
                }
                if self.my_call.is_none() {
                    if ui.button("🔔").on_hover_text("Notifications").clicked() {
                        self.open_settings(SettingsTab::Notifications);
                    }
                }
            });
        });
    }

    /// Mute, deafen, soundboard and screen sharing, small.
    pub(super) fn call_buttons(&mut self, ui: &mut Ui, client: &Client) {
        let mic = egui::Button::new(RichText::new(if self.muted { "🔇" } else { "🎤" }).size(16.0)).selected(self.muted);
        if ui.add(mic).on_hover_text(if self.muted { "Unmute" } else { "Mute" }).clicked() {
            self.muted = !self.muted;
            client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
        }
        let deaf = egui::Button::new(RichText::new("🎧").size(16.0)).selected(self.deafened);
        if ui.add(deaf).on_hover_text(if self.deafened { "Undeafen" } else { "Deafen (hear nothing)" }).clicked() {
            self.deafened = !self.deafened;
            client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
        }
        let ctx = ui.ctx().clone();
        self.soundboard_button(ui, &ctx, false, egui::Vec2::ZERO);
        match self.share.as_ref().map(|s| s.phase()) {
            Some(SharePhase::Live) => {
                if ui.add(colored_button("⏹ Stop", C_LIVE)).on_hover_text("Stop sharing your screen").clicked() {
                    if let Some(s) = self.share.take() {
                        s.stop();
                    }
                }
                if ui.button("⚙").on_hover_text("Stream quality").clicked() {
                    self.show_golive = true;
                }
            }
            Some(_) => {
                ui.spinner();
                ui.label(RichText::new("Pick a screen in the picker window…").color(c_accent()).size(12.0));
                if ui.small_button("Cancel").clicked() {
                    if let Some(s) = self.share.take() {
                        s.stop();
                    }
                }
            }
            None => {
                if ui.add(accent_button("🖥 Share screen")).clicked() {
                    self.show_golive = true;
                }
            }
        }
    }

    /// The screen of the call you're in is showing (it has all the call's buttons).
    pub(super) fn on_call_screen(&self) -> bool {
        self.my_call.is_some_and(|c| self.view == MainView::Call(c))
    }

    pub(super) fn open_settings(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.show_settings = true;
    }

    fn members_panel(&mut self, ui: &mut Ui) {
        let Some(client) = self.client.clone() else { return };
        let (members, me) = {
            let s = client.shared.lock().unwrap();
            (s.members.clone(), s.me)
        };
        let mut popup = None;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::symmetric(10, 14)).show(ui, |ui| {
                section_label(ui, &format!("ONLINE — {}", members.len()));
                ui.add_space(4.0);
                for m in members.values() {
                    let level = self.talk_level(&client, m.id, me);
                    let mut on_picture = false;
                    let resp = ui
                        .horizontal(|ui| {
                            on_picture = self.avatar(ui, &m.profile, 32.0, level).clicked();
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(emoji::person_text(m.name(), 14.0).color(readable(profile_color(&m.profile), c_side(), 3.0)).strong());
                                    if m.is_host {
                                        pill(ui, "HOST", c_accent_dark());
                                    }
                                });
                                let sub = if m.stream.is_some() {
                                    "Sharing their screen".to_string()
                                } else if m.call.is_some() {
                                    "In a call".to_string()
                                } else if !m.profile.status.is_empty() {
                                    m.profile.status.clone()
                                } else if m.web {
                                    format!("{} · web", m.device)
                                } else {
                                    "Online".to_string()
                                };
                                ui.add(egui::Label::new(emoji::person_text(sub, 11.0).color(c_muted())).truncate());
                            });
                            if m.stream.is_some() {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| pill(ui, "LIVE", C_LIVE));
                            }
                        })
                        .response
                        .interact(Sense::click());
                    if resp.clicked() || on_picture {
                        popup = Some(m.id);
                    }
                    ui.add_space(2.0);
                }
            });
        });
        if let Some(u) = popup {
            self.member_popup = Some(u);
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let Some(client) = self.client.clone() else { return };
        let (title, live_count) = {
            let s = client.shared.lock().unwrap();
            let id = match self.view {
                MainView::Call(id) => id,
                _ => s.current_channel,
            };
            let t = s.channels.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_default();
            (t, s.members.values().filter(|m| m.stream.is_some() && m.id != s.me).count())
        };
        ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            match self.view {
                MainView::Text => {
                    ui.label(RichText::new("#").size(20.0).color(c_muted()));
                    ui.label(RichText::new(&title).size(16.0).strong());
                }
                MainView::Call(_) => {
                    ui.label(RichText::new("🔊").size(16.0));
                    ui.label(RichText::new(&title).size(16.0).strong());
                    ui.label(RichText::new("call").color(c_muted()));
                }
                MainView::Stage => {
                    ui.label(RichText::new("📺").size(16.0));
                    ui.label(RichText::new("Streams").size(16.0).strong());
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if ui.button("Leave server").on_hover_text("Disconnect. Click it on the left to come back").clicked() {
                    self.left.insert(client.addr.clone());
                    self.disconnect();
                    return;
                }
                let stage_label = if live_count > 0 { format!("📺 Streams ({live_count} live)") } else { "📺 Streams".into() };
                if ui.selectable_label(self.view == MainView::Stage, stage_label).clicked() {
                    self.view = MainView::Stage;
                }
                if self.test_person.is_some()
                    && ui.selectable_label(self.show_test_stream, "Test stream").on_hover_text("What the test person shares, and its quality").clicked()
                {
                    self.show_test_stream = !self.show_test_stream;
                }
            });
        });
    }

    // ------------------------------------------------------------ call screen

    /// A voice channel's own screen: who is in it (with talking rings), stream tiles, and
    /// the call's own chat underneath.
    fn call_screen(&mut self, ui: &mut Ui, ch: u32) {
        let ctx = ui.ctx().clone();
        let Some(client) = self.client.clone() else { return };
        let (members, me) = {
            let s = client.shared.lock().unwrap();
            (s.members.clone(), s.me)
        };
        let in_call: Vec<Member> = members.values().filter(|m| m.call == Some(ch)).cloned().collect();
        let tiles = in_call.len() + in_call.iter().filter(|m| m.stream.is_some()).count();
        let tile = vec2(170.0, 112.0);
        let cols = ((ui.available_width() - 24.0) / (tile.x + 10.0)).floor().max(1.0) as usize;
        let rows = tiles.div_ceil(cols).clamp(1, 3);
        let stage_h = rows as f32 * (tile.y + 10.0) + 64.0;
        let mut watch = None;
        let mut popup = None;
        egui::Panel::top("callstage")
            .exact_size(stage_h)
            .frame(Frame::new().fill(if theme() == HEARTH { Color32::from_rgb(0x11, 0x12, 0x15) } else { over(c_rail()) }).inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(stage_h - 56.0).auto_shrink([false; 2]).show(ui, |ui| {
                    if in_call.is_empty() {
                        ui.label(RichText::new("Nobody is in this call yet.").color(c_muted()));
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                        for m in &in_call {
                            let level = self.talk_level(&client, m.id, me);
                            let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                            let border = if level > 0.0 { Stroke::new(2.0, C_GREEN) } else { Stroke::NONE };
                            ui.painter().rect(rect, CornerRadius::same(12), c_card(), border, egui::StrokeKind::Inside);
                            let av = Rect::from_center_size(rect.center() - vec2(0.0, 12.0), vec2(60.0, 60.0));
                            self.paint_avatar(ui, av, &m.profile, level);
                            ui.painter().text(rect.center_bottom() - vec2(0.0, 16.0), Align2::CENTER_CENTER, m.name(), emoji::people(13.5), c_text());
                            let icon = if m.deafened { "🎧" } else if m.muted { "🔇" } else { "" };
                            if !icon.is_empty() {
                                ui.painter().text(rect.right_bottom() - vec2(14.0, 16.0), Align2::CENTER_CENTER, icon, FontId::proportional(13.0), C_LIVE);
                            }
                            if resp.on_hover_text("Volume and profile").clicked() {
                                popup = Some(m.id);
                            }
                            // The stream is its own tile: click it to watch.
                            if let Some(info) = &m.stream {
                                let (rect, resp) = ui.allocate_exact_size(tile, Sense::click());
                                if self.pops.contains_key(&m.id) {
                                    // It has its own window: not shown a second time here.
                                    ui.painter().rect_filled(rect, CornerRadius::same(12), c_card().gamma_multiply(0.6));
                                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Popped", FontId::proportional(16.0), c_muted());
                                    if resp.on_hover_text(format!("{}'s screen is in its own window. Click to bring that window to the front.", m.name())).clicked() {
                                        watch = Some(m.id);
                                    }
                                    continue;
                                }
                                ui.painter().rect(rect, CornerRadius::same(12), Color32::from_rgb(0x1b, 0x1c, 0x20), Stroke::new(1.5, C_LIVE), egui::StrokeKind::Inside);
                                let mut drew = false;
                                if self.watching.contains(&m.id) {
                                    if let Some((frame, ts, _, _)) = self.stream_picture(m.id) {
                                        let s = ((rect.width() - 8.0) / ts.x).min((rect.height() - 8.0) / ts.y);
                                        self.video.paint(&ui.painter_at(rect), Rect::from_center_size(rect.center(), ts * s), Default::default(), watch::Place::Call, frame);
                                        drew = true;
                                    }
                                }
                                if !drew {
                                    ui.painter().text(rect.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, "🖥", FontId::proportional(30.0), c_text());
                                    ui.painter().text(rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, format!("{}'s screen", m.name()), emoji::people(13.0), c_text());
                                    ui.painter().text(rect.center() + vec2(0.0, 34.0), Align2::CENTER_CENTER, format!("{}p · {} fps", info.height, info.fps), FontId::proportional(11.0), c_muted());
                                }
                                let tag = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(36.0, 18.0));
                                ui.painter().rect_filled(tag, CornerRadius::same(4), C_LIVE);
                                ui.painter().text(tag.center(), Align2::CENTER_CENTER, "LIVE", FontId::proportional(10.5), Color32::WHITE);
                                if resp.on_hover_text(if m.id == me { "Your stream" } else { "Watch this stream" }).clicked() && m.id != me {
                                    watch = Some(m.id);
                                }
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if self.my_call == Some(ch) {
                        if ui.add(egui::Button::new(if self.muted { "🔇 Unmute" } else { "🎤 Mute" }).selected(self.muted)).clicked() {
                            self.muted = !self.muted;
                            client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
                        }
                        if ui.add(egui::Button::new(if self.deafened { "🎧 Undeafen" } else { "🎧 Deafen" }).selected(self.deafened)).clicked() {
                            self.deafened = !self.deafened;
                            client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
                        }
                        let ctx2 = ui.ctx().clone();
                        self.soundboard_button(ui, &ctx2, true, egui::Vec2::ZERO);
                        match self.share.as_ref().map(|s| s.phase()) {
                            Some(SharePhase::Live) => {
                                if ui.add(colored_button("⏹ Stop sharing", C_LIVE)).clicked() {
                                    if let Some(s) = self.share.take() {
                                        s.stop();
                                    }
                                }
                                if ui.button("⚙ Stream quality").clicked() {
                                    self.show_golive = true;
                                }
                            }
                            Some(_) => {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Your desktop opened a screen picker: choose a screen or window and press Share. Can't see it? Look behind this window or in the taskbar.")
                                        .color(c_accent()),
                                );
                                if ui.button("Cancel").clicked() {
                                    if let Some(s) = self.share.take() {
                                        s.stop();
                                    }
                                }
                            }
                            None => {
                                if ui.add(accent_button("🖥 Share screen")).clicked() {
                                    self.show_golive = true;
                                }
                            }
                        }
                        if ui.add(colored_button("✆ Leave call", C_LIVE)).clicked() {
                            self.leave_call(&client);
                        }
                    } else if ui.add(colored_button("Join call", C_GO).min_size(vec2(120.0, 30.0))).clicked() {
                        self.join_call(&client, ch);
                    }
                    let bot_on = self.test_person.as_ref().map_or(false, |t| t.addr == client.addr);
                    let label = if bot_on { "Remove test person" } else { "+ Add test person" };
                    if !client.is_dm() && ui
                        .button(label)
                        .on_hover_text("A pretend member who joins this call and repeats what you say one second later. It can also share a test stream: real gameplay or a test picture, at any quality.")
                        .clicked()
                    {
                        self.test_person = if bot_on {
                            None
                        } else {
                            self.show_test_stream = true;
                            Some(crate::testbot::TestPerson::start(&client.addr, &self.join_password, self.settings.test_video.clone(), ctx.clone()))
                        };
                    }
                    if let Some(t) = &self.test_person {
                        ui.label(RichText::new(t.status.lock().unwrap().clone()).size(11.5).color(c_muted()));
                    }
                    if let Some(err) = client.audio.lock().unwrap().as_ref().and_then(|a| a.error.lock().unwrap().clone()) {
                        ui.label(RichText::new(err).color(C_LIVE).size(12.0));
                    }
                });
            });
        if let Some(u) = watch {
            self.watch(u);
        }
        if let Some(u) = popup {
            self.member_popup = Some(u);
        }
        self.chat(ui, ch);
    }

    // ------------------------------------------------------------ chat

    pub(super) fn chat(&mut self, ui: &mut Ui, channel: u32) {
        let ctx = ui.ctx().clone();
        let Some(client) = self.client.clone() else { return };
        let (channel_name, voice, messages, uploads, members) = {
            let s = client.shared.lock().unwrap();
            let c = s.channels.iter().find(|c| c.id == channel);
            let ups: Vec<(u64, String, u64, u64, Option<String>)> =
                s.uploads.iter().map(|(id, u)| (*id, u.name.clone(), u.size, u.sent, u.failed.clone())).collect();
            (
                c.map(|c| c.name.clone()).unwrap_or_default(),
                c.map_or(false, |c| c.kind == ChannelKind::Voice),
                s.messages.get(&channel).cloned().unwrap_or_default(),
                ups,
                s.members.clone(),
            )
        };

        if self.screenshot.is_some() {
            // Test hooks: files in the message box, and a picture "pasted" from a file.
            if let Ok(list) = std::env::var("HEARTH_TEST_DRAFTS") {
                if !self.drafts.contains_key(&channel) && self.frames < 45 {
                    for f in list.split(',').filter(|f| !f.is_empty()) {
                        self.add_draft(&ctx, channel, PathBuf::from(f), false);
                    }
                    if let Some(img) = std::env::var("HEARTH_TEST_PASTE_IMAGE").ok().and_then(|p| image::open(p).ok()) {
                        let t = img.to_rgba8();
                        let ci = ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
                        ctx.input_mut(|i| i.events.push(egui::Event::PasteImage(Arc::new(ci))));
                    }
                    self.composer = std::env::var("HEARTH_TEST_TEXT").unwrap_or_default();
                }
            }
        }
        self.take_pastes(&ctx, channel);
        let mut send_now = self.screenshot.is_some() && self.frames == 45 && std::env::var_os("HEARTH_TEST_SEND").is_some();
        let mut attach = false;
        egui::Panel::bottom(egui::Id::new(("composer", channel)))
            .frame(Frame::new().fill(c_main_bg()).inner_margin(Margin { left: 16, right: 16, top: 4, bottom: 16 }))
            .show(ui, |ui| {
                // One combined bar for everything being sent; like the original updater's
                // progress (0x294fae) it only ever moves forward.
                let active: Vec<(u64, u64)> = uploads.iter().filter(|u| u.4.is_none()).map(|u| (u.3, u.2)).collect();
                if active.is_empty() {
                    self.upload_progress = 0.0;
                } else {
                    self.upload_progress = self.upload_progress.max(overall_progress(&active));
                    let sent: u64 = active.iter().map(|a| a.0).sum();
                    let total: u64 = active.iter().map(|a| a.1).sum();
                    let label = if active.len() == 1 {
                        format!(
                            "Uploading {} · {} of {}",
                            uploads.iter().find(|u| u.4.is_none()).map(|u| u.1.as_str()).unwrap_or(""),
                            human_size(sent),
                            human_size(total)
                        )
                    } else {
                        format!("Uploading {} files · {} of {}", active.len(), human_size(sent), human_size(total))
                    };
                    ui.add(egui::ProgressBar::new(self.upload_progress).desired_width(ui.available_width()).text(label));
                }
                for (id, name, _, _, failed) in &uploads {
                    if let Some(e) = failed {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("Couldn't send {name}:")).size(12.5));
                            ui.label(RichText::new(e).color(C_LIVE).size(12.0));
                            if ui.small_button("Cancel").clicked() {
                                client.shared.lock().unwrap().uploads.remove(id);
                            }
                        });
                    }
                }
                self.draft_strip(ui, channel);
                self.suggestions(ui, channel);
                Frame::new().fill(c_input()).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("+").size(18.0).strong()).corner_radius(CornerRadius::same(14)).min_size(vec2(28.0, 28.0)))
                            .on_hover_text("Add pictures or files (or drop them on the window, or paste a picture)")
                            .clicked()
                        {
                            attach = true;
                        }
                        let hint = if client.is_dm() {
                            format!("Message {channel_name}")
                        } else if voice {
                            "Message the call".to_string()
                        } else {
                            format!("Message #{channel_name}")
                        };
                        let w = ui.available_width() - 40.0;
                        let edit = TextEdit::multiline(&mut self.composer)
                            .id(emoji::Field::Composer(channel).id())
                            .font(emoji::people(14.5))
                            .hint_text(hint)
                            .desired_rows(1)
                            .desired_width(w)
                            .frame(Frame::NONE)
                            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                        let resp = ui.add(edit);
                        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift) {
                            send_now = true;
                            resp.request_focus();
                        }
                        self.emoji_button(ui, emoji::Field::Composer(channel));
                    });
                });
            });
        // A new press always opens a new picker (an earlier one that never answered is dropped).
        if attach {
            let (tx, rx) = std::sync::mpsc::channel();
            let (c2, parent) = (ctx.clone(), self.parent_window());
            std::thread::spawn(move || {
                let _ = tx.send(pick_files("Add pictures or files", parent, crate::client::Pick::Any));
                c2.request_repaint();
            });
            self.picking = Some((rx, channel));
        }
        if send_now {
            let text = self.composer.trim().to_string();
            if !self.send_drafts(&client, channel, text.clone()) && !text.is_empty() {
                let (text, emojis) = self.with_emojis(&text);
                client.send(&C2S::Send { channel, text, emojis, sticker: None });
            }
            self.composer.clear();
        }

        let mut fetch: Vec<(Attachment, bool)> = Vec::new();
        let mut popup = None;
        let mut act = None;
        egui::CentralPanel::default().frame(Frame::new().fill(c_main_bg())).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("messages", &client.addr, channel))
                .auto_shrink([false; 2])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add_space(16.0);
                    Frame::new().inner_margin(Margin::symmetric(16, 0)).show(ui, |ui| {
                        if client.is_dm() {
                            ui.label(emoji::person_text(&channel_name, 24.0).strong());
                            ui.label(RichText::new("Only the two of you can read this. It's kept on your two computers and nowhere else.").color(c_muted()));
                        } else if voice {
                            ui.label(RichText::new(format!("🔊 {channel_name} chat")).size(20.0).strong());
                            ui.label(RichText::new("The call's own chat: links, pictures and files for the people in the call.").color(c_muted()));
                        } else {
                            ui.label(RichText::new(format!("Welcome to #{channel_name}")).size(24.0).strong());
                            ui.label(RichText::new("This is the start of the channel. Messages, pictures and files posted here are kept by the host.").color(c_muted()));
                        }
                        ui.add_space(12.0);
                        let mut prev: Option<&ChatMessage> = None;
                        for m in &messages {
                            let grouped = prev.map_or(false, |p| p.author_name == m.author_name && m.time.saturating_sub(p.time) < 300);
                            if !grouped {
                                ui.add_space(10.0);
                            }
                            let profile = members
                                .get(&m.author)
                                .filter(|x| x.name() == m.author_name)
                                .map(|x| x.profile.clone())
                                .unwrap_or_else(|| Profile { name: m.author_name.clone(), ..Default::default() });
                            ui.horizontal_top(|ui| {
                                if grouped {
                                    ui.add_space(56.0);
                                } else {
                                    if self.avatar(ui, &profile, 40.0, 0.0).clicked() && members.contains_key(&m.author) {
                                        popup = Some(m.author);
                                    }
                                    ui.add_space(8.0);
                                }
                                ui.vertical(|ui| {
                                    if !grouped {
                                        ui.horizontal(|ui| {
                                            ui.label(emoji::person_text(&m.author_name, 14.5).strong().color(readable(profile_color(&profile), c_main(), 3.0)));
                                            ui.label(RichText::new(local_time(m.time)).size(11.0).color(c_muted()));
                                        });
                                    }
                                    if let Some(st) = m.sticker.as_ref().filter(|s| !self.pic_bad(&s.id)) {
                                        let (r, resp) = ui.allocate_exact_size(vec2(170.0, 170.0), Sense::hover());
                                        self.paint_pic(ui, r, &st.id);
                                        resp.on_hover_text(&st.name);
                                    } else if !m.text.is_empty() {
                                        self.message_text(ui, &m.text, &m.emojis);
                                        self.code_buttons(ui, &m.text, &mut act);
                                    }
                                    if let Some(att) = &m.attachment {
                                        self.attachment(ui, &client, att, &mut fetch);
                                    }
                                });
                            });
                            prev = Some(m);
                        }
                        ui.add_space(12.0);
                    });
                });
        });
        match act {
            Some(Code::Server(inv)) => self.accept_invite(&ctx, *inv),
            Some(Code::Friend(text)) => {
                self.add_friend(&ctx, &text);
                self.open_messages();
            }
            None => {}
        }
        for (att, disk) in fetch {
            client.fetch(&att, disk);
        }
        if let Some(u) = popup {
            self.member_popup = Some(u);
        }
    }

    /// Server and friend codes in a message get a button.
    fn code_buttons(&mut self, ui: &mut Ui, text: &str, act: &mut Option<Code>) {
        if !text.contains("hearth") {
            return;
        }
        let code = |t: &str| crate::mesh::decode_invite(t);
        if let Some(inv) = text.split_whitespace().find_map(code) {
            let busy = self.mesh_busy.load(std::sync::atomic::Ordering::Relaxed);
            if ui.add_enabled(!busy, accent_button(format!("Join {}", inv.n)).min_size(vec2(120.0, 30.0))).clicked() {
                *act = Some(Code::Server(Box::new(inv)));
            }
        } else if let Some(f) = crate::dm::decode_friend(text) {
            if ui.add(accent_button(format!("Add {} as a friend", f.n)).min_size(vec2(120.0, 30.0))).clicked() {
                *act = Some(Code::Friend(text.to_string()));
            }
        }
    }

    fn attachment(&mut self, ui: &mut Ui, client: &Client, att: &Attachment, fetch: &mut Vec<(Attachment, bool)>) {
        enum View {
            None,
            Loading(u64, u64),
            Image(Arc<ColorImage>),
            Saved(PathBuf),
            Failed(String),
        }
        let view = match client.shared.lock().unwrap().files.get(&att.file_id) {
            None => View::None,
            Some(FileState::Loading { received, size }) => View::Loading(*received, *size),
            Some(FileState::Image { thumb, .. }) => View::Image(thumb.clone()),
            Some(FileState::Saved(p)) => View::Saved(p.clone()),
            Some(FileState::Failed(e)) => View::Failed(e.clone()),
        };
        if att.image {
            match view {
                View::None => {
                    if att.size <= AUTO_PREVIEW_BYTES {
                        fetch.push((att.clone(), false));
                        ui.spinner();
                    } else if ui.button(format!("🖼 Show picture ({})", human_size(att.size))).clicked() {
                        fetch.push((att.clone(), false));
                    }
                }
                View::Loading(r, s) => {
                    ui.add(egui::ProgressBar::new(if s == 0 { 0.0 } else { r as f32 / s as f32 }).desired_width(220.0).text(att.name.clone()));
                }
                View::Image(thumb) => {
                    let tex = self
                        .thumbs
                        .entry(att.file_id)
                        .or_insert_with(|| ui.ctx().load_texture(format!("thumb{}", att.file_id), thumb.clone(), TextureOptions::LINEAR));
                    let size = tex.resolution_vec2();
                    let scale = (400.0 / size.x).min(300.0 / size.y).min(1.0);
                    let resp = ui.add(egui::Image::new(&*tex).fit_to_exact_size(size * scale).corner_radius(CornerRadius::same(8)).sense(Sense::click()));
                    if resp.on_hover_text("Click to view full size").clicked() {
                        self.image_viewer = Some(att.file_id);
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} · {}", att.name, human_size(att.size))).size(11.0).color(c_muted()));
                        if ui.small_button("Save").clicked() {
                            fetch.push((att.clone(), true));
                        }
                    });
                }
                View::Saved(p) => {
                    ui.label(RichText::new(format!("✔ Saved to {}", p.display())).color(C_GREEN).size(12.0));
                }
                View::Failed(e) => {
                    ui.label(RichText::new(format!("{} — {e}", att.name)).color(C_LIVE).size(12.0));
                }
            }
            return;
        }
        Frame::new().fill(c_card()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_max_width(420.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("📄").size(26.0));
                ui.vertical(|ui| {
                    ui.label(RichText::new(&att.name).strong().color(c_accent()));
                    ui.label(RichText::new(human_size(att.size)).size(11.5).color(c_muted()));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &view {
                    View::Loading(r, s) => {
                        ui.add(egui::ProgressBar::new(if *s == 0 { 0.0 } else { *r as f32 / *s as f32 }).desired_width(90.0));
                    }
                    View::Saved(p) => {
                        if ui.button("📂 Show").on_hover_text(p.display().to_string()).clicked() {
                            if let Some(dir) = p.parent() {
                                let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                            }
                        }
                        ui.label(RichText::new("✔ Saved").color(C_GREEN));
                    }
                    View::Failed(e) => {
                        ui.label(RichText::new(e).color(C_LIVE).size(11.5));
                    }
                    _ => {
                        if ui.button("⬇ Download").clicked() {
                            fetch.push((att.clone(), true));
                        }
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------ stage

    /// The latest decoded picture of a watched stream: the picture itself, its size, the pictures
    /// shown per second and the incoming kbps. None until the first picture is decoded.
    pub(super) fn stream_picture(&self, user: u32) -> Option<(Arc<std::sync::Mutex<media::VideoFrame>>, egui::Vec2, f32, f32)> {
        let client = self.client.as_ref()?;
        let video = client.video.lock().unwrap();
        let frame = video.get(&user)?.frame.clone();
        let f = frame.lock().unwrap();
        if f.seq == 0 {
            return None;
        }
        let out = (vec2(f.width as f32, f.height as f32), f.fps, f.kbps_in);
        drop(f);
        Some((frame, out.0, out.1, out.2))
    }

    fn stage(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let Some(client) = self.client.clone() else { return };
        let (members, me) = {
            let s = client.shared.lock().unwrap();
            (s.members.clone(), s.me)
        };
        let mut live: Vec<Member> = members.values().filter(|m| m.stream.is_some() && m.id != me).cloned().collect();
        let preview_on = self.settings.show_preview && self.share.as_ref().map_or(false, |s| s.phase() == SharePhase::Live);
        if preview_on {
            if let Some(m) = members.get(&me) {
                let mut m = m.clone();
                if m.stream.is_none() {
                    m.stream = self.share.as_ref().and_then(|s| s.status.lock().unwrap().info.clone());
                }
                live.insert(0, m);
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && self.theater {
            self.leave_full_screen();
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::from_rgb(0x11, 0x12, 0x15)).inner_margin(Margin::same(12)))
            .show(ui, |ui| {
                if live.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.3);
                        ui.label(RichText::new("📺").size(48.0));
                        ui.label(RichText::new("Nobody is sharing their screen right now").size(20.0).strong());
                        ui.label(RichText::new("When someone goes live, their stream shows up here. Join a call and press Share screen to go live yourself.").color(c_muted()));
                    });
                    return;
                }
                let focus = self.focus_stream.filter(|u| live.iter().any(|m| m.id == *u));
                let avail = ui.available_rect_before_wrap();
                let mut actions: Vec<(u32, Press)> = Vec::new();
                if let Some(f) = focus {
                    let strip_h = if live.len() > 1 && !self.theater { 150.0 } else { 0.0 };
                    let main_rect = Rect::from_min_max(avail.min, avail.max - vec2(0.0, strip_h));
                    let m = live.iter().find(|m| m.id == f).unwrap().clone();
                    self.tile(ui, &ctx, main_rect, &m, me, true, &mut actions);
                    if strip_h > 0.0 {
                        let others: Vec<_> = live.iter().filter(|m| m.id != f).cloned().collect();
                        let w = 240.0;
                        for (i, m) in others.iter().enumerate() {
                            let r = Rect::from_min_size(egui::pos2(avail.min.x + i as f32 * (w + 10.0), avail.max.y - strip_h + 10.0), vec2(w, strip_h - 10.0));
                            self.tile(ui, &ctx, r, m, me, false, &mut actions);
                        }
                    }
                } else {
                    let n = live.len();
                    let cols = if n == 1 { 1 } else if n <= 4 { 2 } else { 3 };
                    let rows = n.div_ceil(cols);
                    let gap = 10.0;
                    let cw = (avail.width() - gap * (cols as f32 - 1.0)) / cols as f32;
                    let ch = (avail.height() - gap * (rows as f32 - 1.0)) / rows as f32;
                    for (i, m) in live.iter().enumerate() {
                        let (c, r) = (i % cols, i / cols);
                        let rect = Rect::from_min_size(avail.min + vec2(c as f32 * (cw + gap), r as f32 * (ch + gap)), vec2(cw, ch));
                        self.tile(ui, &ctx, rect, m, me, false, &mut actions);
                    }
                }
                ui.allocate_rect(avail, Sense::hover());
                for (u, a) in actions {
                    match a {
                        Press::Watch => self.watch(u),
                        Press::Stop => self.unwatch(u),
                        Press::Focus => self.focus_stream = Some(u),
                        Press::All => {
                            self.focus_stream = None;
                            self.leave_full_screen();
                        }
                        Press::FullScreen => {
                            self.focus_stream = Some(u);
                            self.theater = !self.theater;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.theater));
                        }
                        Press::PopOut => self.pop_out(u),
                        Press::PutBack => {
                            if let Some(p) = self.pops.get(&u) {
                                p.lock().unwrap().press(Press::PutBack);
                            }
                        }
                        Press::Sharpen => self.toggle_sharpen(),
                        Press::Smooth => self.toggle_smooth(),
                        Press::Volume(v) => {
                            if let Some(m) = members.get(&u) {
                                self.settings.stream_volumes.insert(Self::member_key(m), v);
                                self.settings.save();
                            }
                        }
                        Press::Zoom => {}
                    }
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(&mut self, ui: &mut Ui, _ctx: &egui::Context, rect: Rect, m: &Member, me: u32, focused: bool, actions: &mut Vec<(u32, Press)>) {
        let info = m.stream.clone().unwrap_or(StreamInfo { width: 16, height: 9, fps: 0, kbps: 0, encoder: String::new(), audio: false });
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(10), Color32::BLACK);
        let popped = self.pops.contains_key(&m.id);
        let watching = (self.watching.contains(&m.id) || m.id == me) && !popped;
        let mut stats = String::new();
        let mut zoom = self.zooms.get(&m.id).copied().unwrap_or_default();
        let mut size = None;
        if watching {
            let picture = self.stream_picture(m.id).map(|(f, ts, _, _)| (f, ts));
            size = picture.as_ref().map(|p| p.1);
            if size.is_some() {
                stats = self.stream_stats(m.id, &info);
            } else {
                painter.text(rect.center(), Align2::CENTER_CENTER, "Connecting to the stream…", FontId::proportional(15.0), c_muted());
            }
            let id = ui.scope_id().with(("tile", m.id));
            let (sharpen, smooth) = (self.settings.stream_sharpen, self.settings.stream_smooth);
            watch::surface(ui, rect, id, &self.video.clone(), watch::Place::Stage, picture, &mut zoom, sharpen, smooth);
        } else {
            painter.rect_filled(rect.shrink(1.0), CornerRadius::same(10), if popped { c_card().gamma_multiply(0.6) } else { c_card() });
            let c = rect.center();
            let av = Rect::from_center_size(c - vec2(0.0, 30.0), vec2(60.0, 60.0));
            self.paint_avatar(ui, av, &m.profile, 0.0);
            let what = if popped { "Popped".to_string() } else { format!("{} is sharing their screen", m.name()) };
            painter.text(c + vec2(0.0, 16.0), Align2::CENTER_CENTER, what, emoji::people(15.0), c_text());
            painter.text(
                c + vec2(0.0, 36.0),
                Align2::CENTER_CENTER,
                format!("{}p · {} fps · {:.1} Mbps{}", info.height, info.fps, info.kbps as f32 / 1000.0, if info.audio { " · with sound" } else { "" }),
                FontId::proportional(12.0),
                c_muted(),
            );
            let b = Rect::from_center_size(c + vec2(0.0, 70.0), vec2(140.0, 32.0));
            let (label, press) = if popped { ("Bring it back", Press::PutBack) } else { ("Watch stream", Press::Watch) };
            if ui.put(b, accent_button(label)).clicked() {
                actions.push((m.id, press));
            }
        }
        let tag = Rect::from_min_size(rect.min + vec2(10.0, 10.0), vec2(40.0, 20.0));
        painter.rect_filled(tag, CornerRadius::same(4), C_LIVE);
        painter.text(tag.center(), Align2::CENTER_CENTER, "LIVE", FontId::proportional(11.0), Color32::WHITE);
        let name = if m.id == me { format!("{} (your preview)", m.name()) } else { m.name().to_string() };
        let galley = painter.layout_no_wrap(name, emoji::people(13.0), Color32::WHITE);
        let nr = Rect::from_min_size(tag.right_top() + vec2(6.0, 0.0), galley.size() + vec2(12.0, 6.0));
        painter.rect_filled(nr, CornerRadius::same(4), Color32::from_black_alpha(160));
        painter.galley(nr.min + vec2(6.0, 3.0), galley, Color32::WHITE);
        let pointed = watching && ui.rect_contains_pointer(rect);
        if !stats.is_empty() {
            // Above the buttons while they show.
            let y = if pointed { -72.0 } else { -34.0 };
            watch::caption(ui, rect.left_bottom() + vec2(10.0, y), &stats);
        }
        if pointed {
            let mut extra = Vec::new();
            if m.id != me {
                extra.push(("✖", "Stop watching", Press::Stop));
                extra.push(("Pop out", "Watch in a window of its own", Press::PopOut));
            }
            let several = self.client.as_ref().is_some_and(|c| c.shared.lock().unwrap().members.values().filter(|m| m.stream.is_some()).count() > 1);
            if several {
                extra.push(if focused { ("All streams", "Show all streams", Press::All) } else { ("Bigger", "Make this one big", Press::Focus) });
            }
            let b = watch::Buttons {
                zoomed: zoom.is_in(),
                sharpen: self.settings.stream_sharpen,
                smooth: self.settings.stream_smooth,
                full: self.theater,
                volume: (m.id != me && info.audio).then(|| *self.settings.stream_volumes.get(&Self::member_key(m)).unwrap_or(&1.0)),
                extra: &extra,
            };
            match watch::buttons(ui, rect, &b) {
                Some(Press::Zoom) => {
                    if let Some(size) = size {
                        zoom.toggle(rect, size, rect.center());
                    }
                }
                Some(p) => actions.push((m.id, p)),
                None => {}
            }
        }
        if watching {
            self.zooms.insert(m.id, zoom);
        }
    }
}

/// Something in a message that can be joined.
enum Code {
    Server(Box<crate::mesh::Invite>),
    Friend(String),
}

fn channel_row(ui: &mut Ui, icon: &str, name: &str, selected: bool, unread: u32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let fill = if selected { c_hover() } else if resp.hovered() { c_card() } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let color = if selected || unread > 0 { c_text() } else { c_muted() };
    ui.painter().text(rect.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, icon, FontId::proportional(15.0), c_muted());
    ui.painter().text(rect.left_center() + vec2(30.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(14.5), color);
    if unread > 0 {
        let c = rect.right_center() - vec2(16.0, 0.0);
        ui.painter().circle_filled(c, 9.0, C_LIVE);
        ui.painter().text(c, Align2::CENTER_CENTER, unread.min(99).to_string(), FontId::proportional(10.5), Color32::WHITE);
    }
    resp
}

/// A stream's own entry under its owner: a screen icon, "<name>'s screen" and LIVE.
fn stream_row(ui: &mut Ui, name: &str, mine: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), c_card());
    }
    let p = ui.painter();
    p.text(rect.left_center() + vec2(34.0, 0.0), Align2::LEFT_CENTER, "🖥", FontId::proportional(14.0), c_text());
    let label = if mine { "Your screen".to_string() } else { format!("{name}'s screen") };
    let g = p.layout_no_wrap(label, emoji::people(13.0), c_text());
    let x = rect.left() + 56.0;
    let w = g.size().x;
    p.galley(egui::pos2(x, rect.center().y - g.size().y / 2.0), g, c_text());
    let tag = Rect::from_min_size(egui::pos2(x + w + 6.0, rect.center().y - 8.0), vec2(32.0, 16.0));
    p.rect_filled(tag, CornerRadius::same(4), C_LIVE);
    p.text(tag.center(), Align2::CENTER_CENTER, "LIVE", FontId::proportional(9.5), Color32::WHITE);
    resp.on_hover_text(if mine { "You're sharing your screen" } else { "Click to watch" })
}
