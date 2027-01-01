//! The setup page: walks a new person through the Hearth network (Tailscale built into Hearth).
//! Friends paste a server code; hosts sign in, add an invite key, and start a server.
//!
//! It opens by itself only when it's needed: nothing connected yet, no server saved that works
//! without the network, and never finished or skipped before. The same
//! guide is a card on the home screen, which folds and unfolds.

use super::*;
use crate::mesh::{self, MeshStatus};
use crate::server::ServerConfig;
use crate::settings::SavedServer;
use crate::tailnet::TailnetStatus;
use egui::{Align, Key, Layout, TextEdit};
use std::sync::atomic::Ordering;

const KEY_PAGE: &str = "https://login.tailscale.com/admin/settings/keys";
/// How long the window waits to learn whether setup is needed before showing the home screen.
const DECIDE_WITHIN: Duration = Duration::from_secs(12);
const PAGE_W: f32 = 900.0;

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Choose,
    Join,
    Host,
}

pub(super) struct Setup {
    step: Step,
    /// Opened by itself (first start), not from the home screen.
    first_time: bool,
    /// Inside the card on the home screen, not a page of its own.
    embedded: bool,
    key_input: String,
    /// "Do this later" was pressed on the invite key step.
    key_later: bool,
    /// The key being checked: None while waiting for Tailscale's answer.
    key_check: Option<Arc<std::sync::Mutex<Option<Result<String, String>>>>>,
    /// Why joining a friend's server didn't work.
    pub(super) join_error: Option<String>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Need {
    /// Not known yet.
    Wait,
    Yes,
    No,
}

/// Whether this computer still has to be set up.
fn need(mesh: Option<&MeshStatus>, app: Option<&TailnetStatus>, saved: &[SavedServer]) -> Need {
    let elsewhere = |s: &&SavedServer| {
        let a = s.addr.trim();
        !a.starts_with("127.") && !a.starts_with("localhost") && !a.starts_with("[::1]")
    };
    // Someone who already uses a home-network or internet server doesn't need the network.
    if saved.iter().filter(elsewhere).any(|s| !mesh::needs_network(&s.addr)) {
        return Need::No;
    }
    if app.is_some_and(|t| t.connected()) {
        return Need::No;
    }
    let Some(m) = mesh else { return Need::Wait };
    match m.state.as_str() {
        _ if !m.running => {}
        "NeedsLogin" => {}
        // Just started: it doesn't know yet whether it's signed in.
        "" | "NoState" => return Need::Wait,
        // Running, or signed in and on its way there.
        _ => return Need::No,
    }
    if app.is_none() {
        Need::Wait
    } else {
        Need::Yes
    }
}

impl HearthApp {
    pub(super) fn open_setup(&mut self, first_time: bool) {
        self.setup_undecided = false;
        self.new_setup(first_time, false);
    }

    fn new_setup(&mut self, first_time: bool, embedded: bool) {
        self.setup = Some(Setup {
            step: Step::Choose,
            first_time,
            embedded,
            // Test hook: a key already typed, for checking this step in pictures.
            key_input: self.screenshot.as_ref().and_then(|_| std::env::var("HEARTH_TEST_KEY").ok()).unwrap_or_default(),
            key_later: false,
            key_check: None,
            join_error: None,
        });
        self.mesh_checked = None;
    }

    /// Leave the setup page and don't open it by itself again.
    pub(super) fn close_setup(&mut self) {
        if self.setup.take().is_some_and(|s| s.embedded) && self.settings.guide_open {
            self.settings.guide_open = false;
            self.settings.save();
        }
        self.setup_undecided = false;
        if !self.settings.setup_done {
            self.settings.setup_done = true;
            self.settings.save();
        }
    }

    /// Decide, once per start, whether the setup page should open by itself.
    pub(super) fn setup_upkeep(&mut self, ctx: &egui::Context) {
        if !self.setup_undecided {
            return;
        }
        let need = {
            let (m, t) = (self.mesh.lock().unwrap(), self.tailnet.lock().unwrap());
            need(m.as_ref(), t.as_ref(), &self.settings.saved)
        };
        match need {
            Need::No => self.close_setup(),
            Need::Yes => self.open_setup(true),
            Need::Wait if self.started.elapsed() > DECIDE_WITHIN => self.setup_undecided = false,
            Need::Wait => ctx.request_repaint_after(Duration::from_millis(200)),
        }
    }

    /// The setup page is open and takes the whole window.
    pub(super) fn setup_is_page(&self) -> bool {
        self.setup.as_ref().is_some_and(|s| !s.embedded)
    }

    /// The setup guide on the home screen: a big card that unfolds in place.
    pub(super) fn guide_card(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        let open = self.settings.guide_open;
        if open && self.setup.is_none() {
            self.new_setup(false, true);
        }
        let stroke = if !open && theme().edge > 0.0 { edge() } else { Stroke::new(1.5, if open { c_accent() } else { c_input() }) };
        let mut toggle = false;
        card_frame().stroke(stroke).inner_margin(Margin::same(24)).show(ui, |ui| {
            ui.set_width(w - 51.0);
            let (head, resp) = ui.allocate_exact_size(vec2(w - 51.0, 54.0), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Setup guide"));
            let hot = resp.hovered() || resp.has_focus();
            let p = ui.painter();
            p.text(egui::pos2(head.left() + 26.0, head.center().y), Align2::CENTER_CENTER, "📖", FontId::proportional(32.0), c_accent());
            p.text(egui::pos2(head.left() + 62.0, head.top() + 1.0), Align2::LEFT_TOP, "Setup guide", FontId::proportional(26.0), if hot { c_accent() } else { c_text() });
            p.text(
                egui::pos2(head.left() + 62.0, head.bottom() - 1.0),
                Align2::LEFT_BOTTOM,
                "Join a friend's server or host your own, step by step",
                FontId::proportional(15.0),
                c_muted(),
            );
            let label = if open { "Hide  ⏶" } else { "Show  ⏷" };
            p.text(head.right_center() - vec2(6.0, 0.0), Align2::RIGHT_CENTER, label, FontId::proportional(16.0), if hot { c_accent() } else { c_muted() });
            toggle = resp.clicked();
            if open {
                ui.add_space(18.0);
                self.setup_steps(ui, ctx);
            }
        });
        if toggle {
            self.settings.guide_open = !open;
            self.settings.save();
            if open {
                // Folding it away also stops a sign-in that's waiting; it starts over next time.
                mesh::cancel_sign_in();
                self.setup = None;
            }
        }
    }

    /// The step the guide is on.
    fn setup_steps(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let Some(step) = self.setup.as_ref().map(|s| s.step) else { return };
        // Bigger writing than elsewhere, and roomier buttons.
        for (style, size) in [(egui::TextStyle::Body, 16.5), (egui::TextStyle::Button, 16.5)] {
            ui.style_mut().text_styles.insert(style, FontId::proportional(size));
        }
        ui.spacing_mut().button_padding = vec2(14.0, 7.0);
        ui.spacing_mut().item_spacing.y = 7.0;
        match step {
            Step::Choose => self.setup_choose(ui, ctx),
            Step::Join => self.setup_join(ui, ctx),
            Step::Host => self.setup_host(ui, ctx),
        }
    }

    /// Shown for the moment it takes to find out whether setup is needed.
    pub(super) fn setup_waiting(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.38);
            logo(ui, 64.0);
            ui.add_space(10.0);
            ui.spinner();
        });
    }

    pub(super) fn setup_page(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let w = (ui.available_width() - 32.0).min(PAGE_W);
            let pad = ((ui.available_width() - w) / 2.0).max(0.0);
            ui.add_space(28.0);
            ui.horizontal_top(|ui| {
                ui.add_space(pad);
                ui.allocate_ui_with_layout(vec2(w, 10.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(w);
                    if self.offline() {
                        self.setup_offline(ui, &ctx);
                        ui.add_space(14.0);
                    }
                    self.setup_steps(ui, &ctx);
                });
            });
            ui.add_space(28.0);
        });
    }

    fn setup_offline(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        note_frame(c_warn_bg()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                warning_sign(ui, 22.0);
                ui.label("You're offline. Setup needs the internet, so connect first.");
                if ui.button("Check again").clicked() {
                    self.check_online(ctx);
                }
            });
        });
    }

    fn setup_go(&mut self, step: Step) {
        if let Some(s) = &mut self.setup {
            s.step = step;
            s.join_error = None;
        }
        *self.mesh_msg.lock().unwrap() = None;
    }

    /// Title with a way back above it. Going back also stops a sign-in that's waiting.
    fn setup_header(&mut self, ui: &mut Ui, title: &str, text: &str) {
        if ui.link("‹ Back").clicked() {
            mesh::cancel_sign_in();
            self.setup_go(Step::Choose);
        }
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(if self.setup.as_ref().is_some_and(|s| s.embedded) { 24.0 } else { 34.0 }).strong());
        ui.label(RichText::new(text).size(16.5).color(c_muted()));
        ui.add_space(14.0);
    }

    // ------------------------------------------------------------ 1: what do you want to do?

    fn setup_choose(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let first = self.setup.as_ref().is_some_and(|s| s.first_time);
        let embedded = self.setup.as_ref().is_some_and(|s| s.embedded);
        let what = "Friends connect over a private, encrypted network called Tailscale. It's built into Hearth, so there's no other app to install and nothing to change on your router.";
        if embedded {
            ui.label(RichText::new(what).color(c_muted()));
            ui.add_space(12.0);
        } else {
            ui.vertical_centered(|ui| {
                logo(ui, 88.0);
                ui.add_space(10.0);
                ui.label(RichText::new(if first { "Welcome to Hearth" } else { "Setup guide" }).size(40.0).strong());
                ui.label(RichText::new(what).size(17.0).color(c_muted()));
            });
            ui.add_space(26.0);
        }
        let join = choice(ui, "🔗", "Join a friend's server", "Paste the code they sent you. No account needed.");
        ui.add_space(8.0);
        let host = choice(ui, "🖥", "Host a server for friends", "Runs on this computer. Sign in once with a free Tailscale account, then send friends a code.");
        if join.clicked() {
            self.setup_go(Step::Join);
        }
        if host.clicked() {
            self.setup_go(Step::Host);
        }
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            if !embedded && ui.link(if first { "Skip for now" } else { "Back to Hearth" }).clicked() {
                self.close_setup();
            }
            if first {
                ui.label(RichText::new("It stays on the home screen as \"Setup guide\".").size(14.0).color(c_muted()));
            }
            ui.add_space(6.0);
            if ui
                .link(RichText::new("I already use the Tailscale app").size(14.0).color(c_muted()))
                .on_hover_text("Use the Tailscale app installed on this computer instead of the one built into Hearth")
                .clicked()
            {
                self.close_setup();
                self.show_network = true;
                self.search_servers(ctx);
                self.run_diagnosis(ctx, true);
            }
        });
    }

    // ------------------------------------------------------------ 2a: joining a friend

    fn setup_join(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.setup_header(
            ui,
            "Join a friend's server",
            "Ask your friend for a server code. In their Hearth, they press 🔗 Invite on their server and send you the code.",
        );
        let busy = self.mesh_busy.load(Ordering::Relaxed);
        let offline = self.offline();
        card_frame().fill(c_side()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Server code").strong());
            let r = ui.add_enabled(
                !busy,
                TextEdit::multiline(&mut self.join_code).hint_text("Paste it here. It starts with hearth1:").desired_rows(3).desired_width(f32::INFINITY),
            );
            if r.changed() {
                if let Some(s) = &mut self.setup {
                    s.join_error = None;
                }
            }
            let code = self.join_code.trim().to_string();
            let invite = mesh::decode_invite(&code);
            match &invite {
                Some(i) => {
                    ui.label(RichText::new(format!("✔ Code for \"{}\"", i.n)).color(c_green()));
                    if i.k.is_none() {
                        ui.label(
                            RichText::new("This code has no join key, so it only works if this computer is already on your friend's network. If joining fails, ask them to finish step 2 of their setup and send a new code.")
                                .size(14.5)
                                .color(c_accent()),
                        );
                    }
                }
                None if !code.is_empty() => {
                    ui.label(RichText::new("✖ That isn't a complete Hearth server code. Copy the whole code your friend sent.").color(C_LIVE));
                }
                None => {}
            }
            ui.add_space(8.0);
            let ready = invite.is_some() && !busy && !offline;
            if ui.horizontal(|ui| ui.add_enabled(ready, accent_button("Join").min_size(vec2(170.0, 44.0)))).inner.clicked() {
                if let (Some(inv), Some(s)) = (invite, &mut self.setup) {
                    s.join_error = None;
                    self.accept_invite(ctx, inv);
                }
            }
            self.setup_progress(ui);
            if let Some(e) = self.setup.as_ref().and_then(|s| s.join_error.clone()) {
                ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
                if ui.button("Find out why").clicked() {
                    self.check_joining(ctx, &code);
                }
            }
        });
        ui.add_space(10.0);
        ui.label(
            RichText::new("The first time, Hearth downloads its network part (about 30 MB) if this computer doesn't have Tailscale yet.").size(14.5).color(c_muted()),
        );
    }

    // ------------------------------------------------------------ 2b: hosting for friends

    fn setup_host(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        self.setup_header(ui, "Host a server for friends", "Three steps, and you only do them once.");
        let st = self.mesh.lock().unwrap().clone().unwrap_or_default();
        let signed_in = st.connected();
        let has_key = self.settings.tailnet_api_token.trim().starts_with("tskey-");
        let later = self.setup.as_ref().is_some_and(|s| s.key_later);
        let current = if !signed_in {
            1
        } else if !has_key && !later {
            2
        } else {
            3
        };
        step_card(ui, 1, "Sign in to Tailscale", current == 1, signed_in, |ui| {
            if signed_in {
                let who = st.network.as_ref().map(|n| format!("Signed in · network of {n}")).unwrap_or_else(|| "Signed in".into());
                ui.label(RichText::new(who).size(15.0).color(c_muted()));
            } else {
                self.setup_sign_in(ui, ctx);
            }
        });
        ui.add_space(10.0);
        step_card(ui, 2, "Let friends in with just a code", current == 2, has_key, |ui| {
            if current == 2 {
                self.setup_key(ui, ctx);
            } else if has_key {
                ui.label(RichText::new("Invite key saved on this computer").size(15.0).color(c_muted()));
            } else if later {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Skipped: codes only work for people already on your network.").size(15.0).color(c_accent()));
                    if ui.link("Do it now").clicked() {
                        if let Some(s) = &mut self.setup {
                            s.key_later = false;
                        }
                    }
                });
            } else {
                ui.label(RichText::new("So friends don't need an account").size(15.0).color(c_muted()));
            }
        });
        ui.add_space(10.0);
        step_card(ui, 3, "Start your server and invite someone", current == 3, false, |ui| {
            if current == 3 {
                self.setup_start(ui, ctx);
            } else {
                ui.label(RichText::new("Hearth makes a code to send them").size(15.0).color(c_muted()));
            }
        });
    }

    fn setup_sign_in(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let busy = self.mesh_busy.load(Ordering::Relaxed);
        let url = self.mesh_progress.lock().unwrap().as_deref().and_then(mesh::first_url);
        if let Some(url) = url {
            ui.label(RichText::new("A sign-in page opened in your browser").strong());
            ui.label("Sign in there with an account you already have, such as Google, Microsoft, GitHub or Apple, then press Connect if it asks. This page moves on by itself.");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button("Open the page again").clicked() {
                    mesh::open_in_browser(&url);
                }
                if ui.button("Copy link").clicked() {
                    ctx.copy_text(url.clone());
                    self.toast("Sign-in link copied");
                }
                if ui.link("Cancel").clicked() {
                    mesh::cancel_sign_in();
                }
            });
            return;
        }
        ui.label("Tailscale is free for personal use, and its account is what makes the network yours. Signing up and signing in are the same button.");
        ui.add_space(4.0);
        if ui.add_enabled(!busy && !self.offline(), accent_button("Sign in with your browser").min_size(vec2(0.0, 42.0))).clicked() {
            self.mesh_turn_on(ctx, true);
        }
        self.setup_progress(ui);
        let msg = self.mesh_msg.lock().unwrap().clone();
        if let Some(Err(e)) = msg {
            let color = if e == mesh::SIGN_IN_CANCELLED { c_muted() } else { C_LIVE };
            ui.label(RichText::new(e).color(color));
        }
    }

    fn setup_key(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        // A finished check: keep the key if it's good.
        let check = self.setup.as_ref().and_then(|s| s.key_check.clone());
        let waiting = check.as_ref().is_some_and(|c| c.lock().unwrap().is_none());
        let result = check.and_then(|c| c.lock().unwrap().clone());
        if let Some(Ok(m)) = &result {
            if let Some(s) = &mut self.setup {
                self.settings.tailnet_api_token = std::mem::take(&mut s.key_input).trim().to_string();
                s.key_check = None;
            }
            self.settings.save();
            self.toast(m.clone());
            return;
        }
        ui.label("Hearth needs a key from Tailscale so it can add your friends' computers to your network. Then they don't need an account.");
        ui.add_space(4.0);
        for (n, t) in [
            "Open Tailscale's key page and sign in with the same account.",
            "Press \"Generate access token\", give it any name, and create it.",
            "Copy the key (it starts with tskey-) and paste it here.",
        ]
        .iter()
        .enumerate()
        {
            ui.label(format!("{}.  {t}", n + 1));
        }
        ui.add_space(4.0);
        if ui.button("Open the key page").clicked() {
            mesh::open_in_browser(KEY_PAGE);
        }
        let Some(s) = &mut self.setup else { return };
        let mut go = false;
        ui.horizontal(|ui| {
            let r = ui.add_enabled(!waiting, TextEdit::singleline(&mut s.key_input).password(true).hint_text("tskey-…").desired_width(420.0));
            if r.changed() {
                s.key_check = None;
            }
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            go |= ui.add_enabled(!waiting && !s.key_input.trim().is_empty(), accent_button("Save key")).clicked();
            if waiting {
                ui.spinner();
            }
        });
        if go && !waiting && !s.key_input.trim().is_empty() {
            let cell = Arc::new(std::sync::Mutex::new(None));
            s.key_check = Some(cell.clone());
            let (key, ctx) = (s.key_input.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = mesh::check_key(&key);
                *cell.lock().unwrap() = Some(r);
                ctx.request_repaint();
            });
        }
        if let Some(Err(e)) = &result {
            ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
        }
        ui.label(
            RichText::new("The key can manage your Tailscale network, so don't share it. It's kept only on this computer. Tailscale keys stop working after 90 days at most; make a new one when invites stop working.")
                .size(14.0)
                .color(c_muted()),
        );
        if ui.link("Do this later").clicked() {
            s.key_later = true;
        }
    }

    fn setup_start(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let server = self.settings.hosted.first().cloned();
        let name = server.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| ServerConfig::default().name);
        let running = self.host_status.first().is_some_and(|s| s.is_some());
        ui.label(if running {
            format!("\"{name}\" is running. Make a code and send it to your first friend.")
        } else {
            format!("\"{name}\" will run on this computer and keep going after you close the window. You can rename it later in its settings.")
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add(accent_button(if running { "🔗 Invite a friend" } else { "Start it and invite a friend" }).min_size(vec2(0.0, 42.0))).clicked() {
                let cfg = server.unwrap_or_else(|| {
                    let c = ServerConfig { data_dir: hosting::new_server_dir(), ..Default::default() };
                    self.settings.hosted.push(c.clone());
                    self.settings.save();
                    c
                });
                match hosting::start(&cfg) {
                    Ok(()) => {
                        self.host_error = None;
                        self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
                        self.close_setup();
                        self.open_invite(ctx, 0);
                    }
                    Err(e) => self.host_error = Some(e),
                }
            }
            if ui.link("Finish without inviting").clicked() {
                self.close_setup();
            }
        });
        if let Some(e) = &self.host_error {
            ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
        }
    }

    /// What the network is doing right now (downloading, starting, joining).
    fn setup_progress(&self, ui: &mut Ui) {
        let p = self.mesh_progress.lock().unwrap().clone();
        if let Some(p) = p {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(p).color(c_accent()));
            });
        }
    }
}

fn note_frame(fill: Color32) -> Frame {
    Frame::new().fill(fill).corner_radius(corner(10)).inner_margin(Margin::same(12))
}

/// A big button with a picture, a title and a line of explanation.
fn choice(ui: &mut Ui, icon: &str, title: &str, text: &str) -> egui::Response {
    let w = ui.available_width();
    let body = ui.painter().layout(text.to_string(), FontId::proportional(16.5), c_muted(), w - 150.0);
    let h = (body.size().y + 80.0).max(108.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let active = resp.hovered() || resp.has_focus();
    let p = ui.painter();
    p.rect(
        rect,
        corner(12),
        if active { c_hover() } else { c_side() },
        Stroke::new(1.5, if active { c_accent() } else { c_input() }),
        egui::StrokeKind::Inside,
    );
    p.text(rect.left_center() + vec2(52.0, 0.0), Align2::CENTER_CENTER, icon, FontId::proportional(38.0), c_accent());
    let top = rect.center().y - (body.size().y + 34.0) / 2.0;
    p.text(egui::pos2(rect.left() + 102.0, top), Align2::LEFT_TOP, title, FontId::proportional(23.0), c_text());
    p.galley(egui::pos2(rect.left() + 102.0, top + 34.0), body, c_muted());
    p.text(rect.right_center() - vec2(28.0, 0.0), Align2::CENTER_CENTER, "›", FontId::proportional(34.0), c_muted());
    resp
}

/// One numbered step: bright while it's the one to do, ticked once done.
fn step_card(ui: &mut Ui, n: u32, title: &str, current: bool, done: bool, body: impl FnOnce(&mut Ui)) {
    let stroke = if current { Stroke::new(1.5, c_accent()) } else { Stroke::new(1.5, c_card()) };
    card_frame().stroke(stroke).fill(c_side()).inner_margin(Margin::same(20)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
            let fill = if done { C_GO } else if current { c_accent() } else { c_input() };
            ui.painter().circle_filled(r.center(), 21.0, fill);
            let mark = if done { "✔".to_string() } else { n.to_string() };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, mark, FontId::proportional(20.0), Color32::WHITE);
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.add_space(7.0);
                ui.label(RichText::new(title).size(21.0).strong().color(if current || done { c_text() } else { c_muted() }));
                body(ui);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh(state: &str) -> MeshStatus {
        MeshStatus { installed: true, running: !state.is_empty(), state: state.into(), ip: (state == "Running").then(|| "100.64.0.5".into()), ..Default::default() }
    }

    fn saved(addr: &str) -> Vec<SavedServer> {
        vec![SavedServer { label: "x".into(), addr: addr.into(), password: String::new(), icon: None }]
    }

    #[test]
    fn setup_opens_only_when_needed() {
        let no_app = TailnetStatus::default();
        // Fresh computer, or the network never signed in.
        assert_eq!(need(Some(&mesh("")), Some(&no_app), &[]), Need::Yes);
        assert_eq!(need(Some(&mesh("NeedsLogin")), Some(&no_app), &[]), Need::Yes);
        // Already on the network, or still connecting to it.
        for s in ["Running", "Starting", "Stopped"] {
            assert_eq!(need(Some(&mesh(s)), Some(&no_app), &[]), Need::No, "{s}");
        }
        // Not known yet.
        assert_eq!(need(None, Some(&no_app), &[]), Need::Wait);
        assert_eq!(need(Some(&mesh("NoState")), Some(&no_app), &[]), Need::Wait);
        assert_eq!(need(Some(&mesh("NeedsLogin")), None, &[]), Need::Wait);
    }

    #[test]
    fn saved_servers_count_only_if_they_work_without_the_network() {
        let (m, a) = (mesh("NeedsLogin"), TailnetStatus::default());
        assert_eq!(need(Some(&m), Some(&a), &saved("192.168.1.20:7777")), Need::No);
        assert_eq!(need(Some(&m), Some(&a), &saved("example.org:7777")), Need::No);
        assert_eq!(need(Some(&m), Some(&a), &saved("127.0.0.1:7777")), Need::Yes);
        assert_eq!(need(Some(&m), Some(&a), &saved("100.64.0.9:7777")), Need::Yes);
    }
}
