//! The music window: summon the music player into your call, line up songs, and pause, skip or
//! turn them down. Also when Hearth's own little sounds play (which ones: see cueset.rs).

use super::*;
use crate::cues::Cue;
use crate::music::{self, Order, State, Track};
use egui::{Align, Layout, TextEdit};

/// What the music window remembers.
#[derive(Default)]
pub(super) struct MusicWin {
    pub(super) open: bool,
    text: String,
    error: Option<String>,
    /// The volume being dragged, and when it was last touched: what the player says comes later.
    volume: Option<(f32, Instant)>,
    sent: Option<Instant>,
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl HearthApp {
    // ------------------------------------------------------------ Hearth's own sounds

    pub(super) fn toggle_mute(&mut self, client: &Client) {
        self.muted = !self.muted;
        self.cue(if self.muted { Cue::Mute } else { Cue::Unmute });
        client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
    }

    pub(super) fn toggle_deafen(&mut self, client: &Client) {
        self.deafened = !self.deafened;
        self.cue(if self.deafened { Cue::Deafen } else { Cue::Undeafen });
        client.send(&C2S::VoiceState { muted: self.muted, deafened: self.deafened });
    }

    /// Others coming to and leaving the call, and the streams you share or watch.
    pub(super) fn call_sounds(&mut self, client: &Client, me: u32, members: &std::collections::BTreeMap<u32, Member>) {
        let watched: Vec<bool> = {
            let mut s = client.shared.lock().unwrap();
            std::mem::take(&mut s.viewers).into_iter().filter(|(stream, _)| *stream == me || self.watching.contains(stream)).map(|v| v.1).collect()
        };
        for joined in [true, false] {
            if watched.contains(&joined) {
                self.cue(if joined { Cue::StreamJoin } else { Cue::StreamLeave });
            }
        }
        let Some(ch) = self.my_call else { return };
        let here: BTreeSet<u32> = members.values().filter(|m| m.call == Some(ch) && m.id != me).map(|m| m.id).collect();
        // Whoever was there when you came in makes no sound.
        let before = self.in_my_call.replace((client.addr.clone(), me, ch, here.clone()));
        if let Some((_, _, _, before)) = before.filter(|b| (&b.0, b.1, b.2) == (&client.addr, me, ch)) {
            if here.difference(&before).next().is_some() {
                self.cue(Cue::OtherJoin);
            }
            if before.difference(&here).next().is_some() {
                self.cue(Cue::OtherLeave);
            }
        }
    }

    // ------------------------------------------------------------ the music player

    /// The music player in reach: the one in this call, else any on this server.
    fn music_member(&self, client: &Client) -> Option<Member> {
        let s = client.shared.lock().unwrap();
        let mut all: Vec<&Member> = s.members.values().filter(|m| m.device == music::DEVICE).collect();
        all.sort_by_key(|m| m.call != self.my_call);
        all.first().map(|m| (*m).clone())
    }

    pub(super) fn music_button(&mut self, ui: &mut Ui, client: &Client, labelled: bool) {
        // Private calls are between two Hearths: there's no server a player could join.
        if client.is_dm() {
            return;
        }
        let b = if labelled { egui::Button::new("🎶 Music") } else { egui::Button::new(RichText::new("🎶").size(16.0)) };
        if ui.add(b.selected(self.music_win.open)).on_hover_text("Music: play songs from YouTube to everyone in the call").clicked() {
            self.music_win.open = !self.music_win.open;
        }
    }

    /// Whether the player you summoned is still there.
    pub(super) fn music_upkeep(&mut self) {
        let gone = self.music.as_ref().and_then(|p| p.gone.lock().unwrap().clone());
        if let Some(why) = gone {
            self.music = None;
            if !why.is_empty() {
                self.toast(why);
            }
        }
        // Automated checks: HEARTH_TEST_SONGS="FRAME:song|FRAME:!skip|…" summons a player and uses it.
        if self.screenshot.is_none() {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        for step in std::env::var("HEARTH_TEST_SONGS").unwrap_or_default().split('|') {
            let Some((f, what)) = step.split_once(':').and_then(|(f, w)| Some((f.parse::<u32>().ok()?, w))) else { continue };
            if self.frames != f {
                continue;
            }
            self.music_win.open = true;
            let bot = self.music_member(&client);
            let order = match (what, bot.is_some()) {
                (_, false) => {
                    self.summon(&client);
                    continue;
                }
                ("!skip", _) => Order::Skip,
                ("!pause", _) => Order::Pause { on: true },
                ("!resume", _) => Order::Pause { on: false },
                ("!leave", _) => Order::Leave,
                (w, _) if w.starts_with("!volume ") => Order::Volume { percent: w[8..].parse().unwrap_or(50) },
                (w, _) => Order::Add { what: w.into() },
            };
            client.send(&music::order(bot.map(|b| b.id).unwrap_or(0), order));
        }
    }

    fn summon(&mut self, client: &Client) {
        let Some(channel) = self.my_call else { return };
        let ctx = self.ctx.clone();
        self.music_win.error = None;
        self.music = Some(music::Player::start(
            music::Summon {
                addr: client.addr.clone(),
                door: self.settings.doors.get(&client.addr).cloned(),
                password: self.join_password.clone(),
                channel,
                volume: self.settings.music_volume,
            },
            move || ctx.request_repaint(),
        ));
    }

    pub(super) fn music_window(&mut self, ctx: &egui::Context) {
        let Some(client) = self.client.clone().filter(|c| !c.is_dm()) else { return };
        // Looking at another call: nothing there should touch yours.
        let elsewhere = !self.in_away && matches!(self.view, MainView::Call(c) if self.my_call != Some(c));
        if !self.music_win.open || self.my_call.is_none() || elsewhere {
            return;
        }
        let bot = self.music_member(&client);
        let (state, heard) = {
            let s = client.shared.lock().unwrap();
            match &s.music {
                Some((id, st, at)) if Some(*id) == bot.as_ref().map(|b| b.id) => (Some(st.clone()), at.elapsed()),
                _ => (None, Duration::ZERO),
            }
        };
        let mut orders = Vec::new();
        let mut open = true;
        egui::Window::new("Music")
            .open(&mut open)
            .collapsible(true)
            .resizable(false)
            .default_pos(ctx.content_rect().right_top() + vec2(-420.0, 245.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                match (&bot, &state) {
                    (None, _) => self.music_absent(ui, &client),
                    (Some(b), _) if b.call != self.my_call => {
                        ui.label("The music player is in another call.");
                        ui.add_space(4.0);
                        if ui.add(accent_button("Bring it here").min_size(vec2(130.0, 32.0))).clicked() {
                            orders.push(Order::Come);
                        }
                    }
                    (Some(_), None) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Getting ready…");
                        });
                    }
                    (Some(b), Some(s)) => self.music_deck(ui, b, s, heard, &mut orders),
                }
            });
        if !open {
            self.music_win.open = false;
        }
        if let Some(b) = bot {
            for o in orders {
                client.send(&music::order(b.id, o));
            }
        }
    }

    /// Nobody has summoned one yet.
    fn music_absent(&mut self, ui: &mut Ui, client: &Client) {
        ui.label("Summon a music player into this call. Everyone in it can add songs, skip and pause.");
        ui.add_space(6.0);
        // Coming in with your key needs a server that can tell the player from you.
        let old = self.settings.doors.contains_key(&client.addr) && client.shared.lock().unwrap().settings.features < 3;
        let coming = self.music.is_some();
        ui.horizontal(|ui| {
            if ui.add_enabled(!old && !coming, accent_button("🎵 Summon music player").min_size(vec2(190.0, 34.0))).clicked() {
                self.summon(client);
            }
            if coming {
                ui.spinner();
                ui.label("On its way…");
            }
        });
        ui.add_space(4.0);
        let note = if old {
            "This server runs an older Hearth. Its host has to update it first."
        } else {
            "It runs on this computer, so it leaves when you quit Hearth. Songs come from YouTube through yt-dlp, a free open-source program Hearth fetches the first time (about 40 MB)."
        };
        ui.add(egui::Label::new(RichText::new(note).size(11.5).color(if old { c_accent() } else { c_muted() })).wrap());
    }

    fn music_deck(&mut self, ui: &mut Ui, bot: &Member, s: &State, heard: Duration, orders: &mut Vec<Order>) {
        section_label(ui, "NOW PLAYING");
        match &s.now {
            Some(t) => {
                ui.add(egui::Label::new(emoji::person_text(&t.title, 15.0).strong()).truncate()).on_hover_text(&t.title);
                let at = s.at + if s.paused { 0.0 } else { heard.as_secs_f64() };
                let at = if t.seconds > 0.0 { at.min(t.seconds) } else { at };
                if t.seconds > 0.0 {
                    ui.add(egui::ProgressBar::new((at / t.seconds) as f32).desired_width(ui.available_width()).desired_height(6.0));
                }
                ui.horizontal(|ui| {
                    let long = if t.seconds > 0.0 { format!(" / {}", clock(t.seconds)) } else { String::new() };
                    ui.label(RichText::new(format!("{}{long}", clock(at))).size(12.0).color(c_muted()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(emoji::person_text(format!("added by {}", t.by), 12.0).color(c_muted())).truncate());
                    });
                });
                if !s.paused {
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                }
            }
            None => {
                let text = if s.queue.is_empty() { "Nothing yet. Add a song below." } else { "The next song is on its way." };
                ui.label(RichText::new(text).color(c_muted()));
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let some = s.now.is_some();
            let size = vec2(92.0, 32.0);
            if s.paused {
                if ui.add_enabled(some, accent_button("▶ Play").min_size(size)).clicked() {
                    orders.push(Order::Pause { on: false });
                }
            } else if ui.add_enabled(some, egui::Button::new("⏸ Pause").min_size(size)).clicked() {
                orders.push(Order::Pause { on: true });
            }
            if ui.add_enabled(some || !s.queue.is_empty(), egui::Button::new("⏭ Skip").min_size(size)).clicked() {
                orders.push(Order::Skip);
            }
        });
        ui.add_space(4.0);
        ui.spacing_mut().slider_width = 170.0;
        egui::Grid::new("music-volumes").num_columns(2).show(ui, |ui| {
            let w = &mut self.music_win;
            let mut v = w.volume.filter(|(_, t)| t.elapsed() < Duration::from_millis(700)).map_or(s.volume as f32, |(v, _)| v);
            ui.label("Volume for everyone");
            let r = ui.add(egui::Slider::new(&mut v, 0.0..=100.0).fixed_decimals(0).suffix(" %"));
            if r.changed() || r.dragged() {
                w.volume = Some((v, Instant::now()));
                if v.round() as u8 != s.volume && w.sent.is_none_or(|t| t.elapsed() > Duration::from_millis(80)) {
                    w.sent = Some(Instant::now());
                    orders.push(Order::Volume { percent: v.round() as u8 });
                }
                ui.ctx().request_repaint_after(Duration::from_millis(90));
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                orders.push(Order::Volume { percent: v.round() as u8 });
                self.settings.music_volume = v.round() as u8;
                self.settings.save();
            }
            ui.end_row();
            // The same as the volume on its card.
            let key = Self::member_key(bot);
            let mut mine = *self.settings.voice_volumes.get(&key).unwrap_or(&1.0) * 100.0;
            ui.label("Just for you");
            let r = ui.add(egui::Slider::new(&mut mine, 0.0..=200.0).fixed_decimals(0).suffix(" %"));
            if r.changed() {
                self.settings.voice_volumes.insert(key, mine / 100.0);
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                self.settings.save();
            }
            ui.end_row();
        });

        ui.add_space(8.0);
        section_label(ui, "ADD A SONG");
        ui.horizontal(|ui| {
            let edit = TextEdit::singleline(&mut self.music_win.text).hint_text("YouTube link, or the name of a song").char_limit(300).desired_width(ui.available_width() - 64.0);
            let r = ui.add(edit);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if r.changed() {
                self.music_win.error = None;
            }
            if ui.add(accent_button("Add")).clicked() || enter {
                match music::Query::parse(&self.music_win.text) {
                    Ok(_) => {
                        orders.push(Order::Add { what: std::mem::take(&mut self.music_win.text) });
                        self.music_win.error = None;
                    }
                    Err(e) => self.music_win.error = Some(e),
                }
                r.request_focus();
            }
        });
        if let Some(e) = self.music_win.error.clone().or((!s.error.is_empty()).then(|| s.error.clone())) {
            ui.add(egui::Label::new(emoji::person_text(e, 12.0).color(c_live())).wrap());
        }
        if !s.busy.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.add(egui::Label::new(RichText::new(&s.busy).size(12.0).color(c_muted())).truncate());
            });
        }

        ui.add_space(8.0);
        let long: f64 = s.queue.iter().map(|t| t.seconds).sum();
        section_label(ui, &if s.queue.is_empty() { "NEXT".to_string() } else { format!("NEXT ({}, {})", s.queue.len(), clock(long)) });
        if s.queue.is_empty() {
            ui.label(RichText::new("The queue is empty.").color(c_muted()));
        }
        egui::ScrollArea::vertical().id_salt("music-queue").max_height(220.0).show(ui, |ui| {
            for t in &s.queue {
                ui.push_id(t.id, |ui| Self::queue_row(ui, t, orders));
            }
        });
        ui.add_space(8.0);
        if ui.button("Send the player away").clicked() {
            orders.push(Order::Leave);
        }
    }

    fn queue_row(ui: &mut Ui, t: &Track, orders: &mut Vec<Order>) {
        ui.horizontal(|ui| {
            ui.set_width(ui.available_width());
            if ui.small_button("▶").on_hover_text("Play this one now").clicked() {
                orders.push(Order::Play { id: t.id });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                if ui.small_button("✖").on_hover_text("Take it off the queue").clicked() {
                    orders.push(Order::Remove { id: t.id });
                }
                let long = if t.seconds > 0.0 { clock(t.seconds) } else { "…".into() };
                ui.label(RichText::new(long).size(12.0).color(c_muted()));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(emoji::person_text(&t.title, 13.5).color(if t.ready { c_text() } else { c_muted() })).truncate())
                        .on_hover_text(format!("{}\nadded by {}", t.title, t.by));
                });
            });
        });
    }
}
