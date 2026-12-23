//! The private network window: sign in with Tailscale (or your own Headscale), see your
//! devices and your friends', find Hearth servers on them, and invite each other.

use super::*;
use egui::{Align, Layout, TextEdit};

impl HearthApp {
    /// A short panel for the Home page; the full window opens from it.
    pub(super) fn private_network_card(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        let st = self.tailnet.lock().unwrap().clone();
        let busy = self.net_busy.load(std::sync::atomic::Ordering::Relaxed);
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔒  Private network").size(20.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, color) = network_badge(&st);
                    ui.label(RichText::new(text).color(color).strong());
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, color);
                });
            });
            ui.label(
                RichText::new(
                    "Friends reach your servers through an encrypted private network (Tailscale, WireGuard underneath) instead of an \
                     open port on the internet. Sign in, add each other, and Hearth finds everyone's servers.",
                )
                .color(c_muted()),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                match &st {
                    Some(s) if s.connected() => {
                        ui.label(RichText::new(s.dns_name.clone().unwrap_or_default()).monospace());
                        let n = self.found_servers.lock().unwrap().as_ref().map_or(0, |v| v.iter().filter(|f| !f.mine).count());
                        ui.label(
                            RichText::new(format!("· {} of {} devices online · {} friend servers found", s.devices_online, s.devices, n))
                                .size(12.0)
                                .color(c_muted()),
                        );
                    }
                    Some(s) if s.installed && s.service_running && !busy => {
                        if ui.add(accent_button("Sign in with Tailscale")).clicked() {
                            self.start_sign_in(ctx, false);
                            self.show_network = true;
                        }
                    }
                    _ => {}
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new("Open private network…")).clicked() {
                        self.show_network = true;
                        self.search_servers(ctx);
                        self.run_diagnosis(ctx, true);
                    }
                });
            });
            self.doctor_box(ui, ctx, true);
        });
    }

    /// Problems that make connections time out (a VPN in the way, mostly), with a fix.
    fn doctor_box(&mut self, ui: &mut Ui, ctx: &egui::Context, compact: bool) {
        let d = self.diagnosis.lock().unwrap().clone();
        let running = self.diagnosing.load(std::sync::atomic::Ordering::Relaxed);
        let busy = self.net_busy.load(std::sync::atomic::Ordering::Relaxed);
        let Some(d) = d else {
            if !compact && running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Checking the connection…").color(c_muted()));
                });
            }
            return;
        };
        if !d.has_problem() {
            if !compact {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("✔ Connection check: nothing is blocking the private network.").color(C_GREEN).size(12.5));
                    if running {
                        ui.spinner();
                    } else if ui.small_button("Check again").clicked() {
                        self.run_diagnosis(ctx, true);
                    }
                });
            }
            return;
        }
        Frame::new()
            .fill(Color32::from_rgb(0x3a, 0x22, 0x22))
            .stroke(Stroke::new(1.0, C_LIVE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("⚠ Connections to other computers will time out").strong().color(C_LIVE));
                for p in d.problems() {
                    ui.label(RichText::new(format!("• {p}")).size(12.5));
                }
                if d.mullvad_on {
                    ui.label(
                        RichText::new(
                            "\"Fix it\" keeps Mullvad on for everything else, but lets Tailscale and your home network through. \
                             Your computer asks for your password once.",
                        )
                        .size(11.5)
                        .color(c_muted()),
                    );
                }
                ui.horizontal(|ui| {
                    if d.mullvad_on && ui.add_enabled(!busy, accent_button("Fix it")).clicked() {
                        let cell = self.diagnosis.clone();
                        self.tailnet_action(ctx, move || {
                            let r = crate::tailnet::fix_vpn_conflict();
                            *cell.lock().unwrap() = Some(crate::tailnet::diagnose(true));
                            r
                        });
                        self.show_network = true;
                    }
                    if running {
                        ui.spinner();
                    } else if ui.button("Check again").clicked() {
                        self.run_diagnosis(ctx, true);
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                if !d.mullvad_on && d.other_vpn.is_some() {
                    ui.label(
                        RichText::new("Turn that VPN off for a moment, or allow Tailscale in its settings (often called split tunneling or local network access).")
                            .size(11.5)
                            .color(c_muted()),
                    );
                }
            });
    }

    pub(super) fn network_window(&mut self, ctx: &egui::Context) {
        if !self.show_network {
            return;
        }
        let st = self.tailnet.lock().unwrap().clone();
        let msg = self.tailnet_msg.lock().unwrap().clone();
        let progress = self.net_progress.lock().unwrap().clone();
        let busy = self.net_busy.load(std::sync::atomic::Ordering::Relaxed);
        let mut open = true;
        egui::Window::new("Private network")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(600.0);
                egui::ScrollArea::vertical().max_height(ctx.content_rect().height() - 140.0).show(ui, |ui| {
                    ui.set_width(590.0);
                    self.network_account(ui, ctx, &st, busy);
                    ui.add_space(4.0);
                    self.doctor_box(ui, ctx, false);
                    if let Some(p) = &progress {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(p).color(c_accent()));
                        });
                    }
                    match &msg {
                        Some(Err(e)) if e == "PERMISSION" => {
                            Frame::new().fill(c_main()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
                                ui.label(RichText::new("Hearth needs permission to control Tailscale (asked once).").strong());
                                ui.label(
                                    RichText::new("Your computer will ask for your password. After that, signing in and other changes work from here.")
                                        .size(12.0)
                                        .color(c_muted()),
                                );
                                if ui.add(accent_button("Allow")).clicked() {
                                    self.tailnet_action(ctx, crate::tailnet::grant_permission);
                                }
                            });
                        }
                        Some(Ok(t)) => {
                            ui.label(RichText::new(format!("✔ {t}")).color(C_GREEN));
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
                        }
                        None => {}
                    }
                    if st.as_ref().map_or(false, |s| s.connected()) {
                        ui.separator();
                        self.network_servers(ui, ctx);
                        ui.separator();
                        self.network_invites(ui, ctx, st.as_ref().unwrap());
                        ui.separator();
                        self.network_devices(ui, st.as_ref().unwrap());
                    }
                });
            });
        if !open {
            self.show_network = false;
        }
    }

    fn network_account(&mut self, ui: &mut Ui, ctx: &egui::Context, st: &Option<crate::tailnet::TailnetStatus>, busy: bool) {
        section_label(ui, "YOUR ACCOUNT");
        match st {
            None => {
                ui.spinner();
            }
            Some(s) if !s.installed => {
                ui.label("Tailscale isn't installed on this computer. It's free and takes a minute:");
                ui.label(
                    RichText::new("Linux: run the install command from the download page (or install \"tailscale\" from your software store). Windows and Mac: run the installer. Then come back and press Check again.")
                        .size(12.0)
                        .color(c_muted()),
                );
                ui.horizontal(|ui| {
                    if ui.add(accent_button("Download Tailscale")).clicked() {
                        crate::tailnet::open_in_browser("https://tailscale.com/download");
                    }
                    if ui.button("Check again").clicked() {
                        self.tailnet_checked = None;
                    }
                });
            }
            Some(s) if !s.service_running => {
                ui.label("Tailscale is installed, but its background service isn't running.");
                if ui.add_enabled(!busy, accent_button("Start Tailscale")).clicked() {
                    self.tailnet_action(ctx, crate::tailnet::start_service);
                }
            }
            Some(s) if !s.connected() => {
                if s.signed_out() {
                    ui.label("This computer isn't signed in yet. Sign in with any Google, Microsoft, GitHub or Apple account (or an email address); you'll do the same on your other devices.");
                } else {
                    ui.label(format!("The private network is paused on this computer ({}).", if s.state.is_empty() { "off" } else { s.state.as_str() }));
                }
                ui.horizontal(|ui| {
                    if s.signed_out() || s.auth_url.is_some() {
                        if ui.add_enabled(!busy, accent_button("Sign in with Tailscale")).clicked() {
                            self.start_sign_in(ctx, false);
                        }
                    } else if ui.add_enabled(!busy, accent_button("Turn on")).clicked() {
                        self.tailnet_action(ctx, crate::tailnet::turn_on);
                    }
                    if let Some(url) = &s.auth_url {
                        if ui.button("Open the sign-in page again").clicked() {
                            crate::tailnet::open_in_browser(url);
                        }
                    }
                });
                self.headscale_box(ui, ctx, busy);
            }
            Some(s) => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Signed in to").color(c_muted()));
                    ui.label(RichText::new(s.account.clone().unwrap_or_else(|| "your private network".into())).strong());
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("This computer:").color(c_muted()));
                    ui.label(RichText::new(s.dns_name.clone().unwrap_or_default()).monospace());
                    ui.label(RichText::new(format!("({})", s.ipv4.clone().unwrap_or_default())).monospace().color(c_muted()));
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Pause on this computer")).clicked() {
                        self.tailnet_action(ctx, crate::tailnet::turn_off);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Add another account")).clicked() {
                        self.start_sign_in(ctx, true);
                    }
                    let accounts = self.net_accounts.lock().unwrap().clone();
                    if accounts.len() > 1 {
                        egui::ComboBox::from_id_salt("tsacc").selected_text("Switch account").show_ui(ui, |ui| {
                            for (id, label, current) in &accounts {
                                if ui.selectable_label(*current, label).clicked() && !current {
                                    let id = id.clone();
                                    self.tailnet_action(ctx, move || crate::tailnet::switch_account(&id));
                                }
                            }
                        });
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Sign out")).clicked() {
                        self.tailnet_action(ctx, crate::tailnet::sign_out);
                    }
                });
            }
        }
    }

    fn headscale_box(&mut self, ui: &mut Ui, ctx: &egui::Context, busy: bool) {
        egui::CollapsingHeader::new(RichText::new("Fully open-source option: your own sign-in server (Headscale)").size(12.5))
            .id_salt("headscale")
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "Headscale is an open-source replacement for Tailscale's sign-in service that you or a friend run. Enter its address and sign in: \
                         your network then doesn't depend on Tailscale's company at all.",
                    )
                    .size(11.5)
                    .color(c_muted()),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add(TextEdit::singleline(&mut self.settings.tailnet_login_server).hint_text("https://headscale.example.com").desired_width(300.0))
                        .changed()
                    {
                        self.settings.save();
                    }
                    if ui.add_enabled(!busy && !self.settings.tailnet_login_server.trim().is_empty(), egui::Button::new("Sign in there")).clicked() {
                        self.start_sign_in(ctx, false);
                    }
                });
            });
    }

    fn network_servers(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let searching = self.searching.load(std::sync::atomic::Ordering::Relaxed);
        let found = self.found_servers.lock().unwrap().clone();
        ui.horizontal(|ui| {
            section_label(ui, "HEARTH SERVERS ON YOUR NETWORK");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if searching {
                    ui.spinner();
                } else if ui.small_button("Look again").clicked() {
                    self.tailnet_checked = None;
                    self.search_servers(ctx);
                }
            });
        });
        match found {
            None => {
                ui.label(RichText::new("Looking…").color(c_muted()));
            }
            Some(list) if list.is_empty() => {
                ui.label(
                    RichText::new("No servers found on the other devices yet. Once a friend shares their computer with you (or you add each other below), their running servers show up here.")
                        .size(12.0)
                        .color(c_muted()),
                );
            }
            Some(list) => {
                let mut join = None;
                for f in &list {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
                        ui.painter().rect_filled(rect, CornerRadius::same(8), c_input());
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, initials(&f.name), FontId::proportional(12.0), c_text());
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&f.name).strong());
                            let who = if f.mine { "your device".to_string() } else if f.owner.is_empty() { "a friend".into() } else { f.owner.clone() };
                            ui.label(
                                RichText::new(format!("on {} ({}) · {} online{}", f.device, who, f.members, if f.password { " · password" } else { "" }))
                                    .size(11.5)
                                    .color(c_muted()),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(accent_button("Join")).clicked() {
                                join = Some(f.clone());
                            }
                        });
                    });
                }
                if let Some(f) = join {
                    self.settings.remember_server(&f.name, &f.addr, "");
                    self.show_network = false;
                    self.connect(ctx, f.addr.clone(), String::new());
                }
            }
        }
    }

    fn network_invites(&mut self, ui: &mut Ui, ctx: &egui::Context, st: &crate::tailnet::TailnetStatus) {
        section_label(ui, "ADD EACH OTHER");
        ui.label(
            RichText::new(
                "Each of you keeps your own Tailscale account. You send a friend an invite link that shares this computer with them; \
                 they open it, accept, and your servers appear in their Hearth. They can do the same for you.",
            )
            .size(12.0)
            .color(c_muted()),
        );
        ui.add_space(4.0);
        ui.label(RichText::new("Invite a friend to this computer").strong());
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tailscale access token").size(12.0));
            if ui
                .add(TextEdit::singleline(&mut self.settings.tailnet_api_token).password(true).hint_text("tskey-api-…").desired_width(230.0))
                .changed()
            {
                self.settings.save();
            }
            if ui.small_button("Get a token").on_hover_text("Opens Tailscale's key page: Generate access token, then paste it here").clicked() {
                crate::tailnet::open_in_browser("https://login.tailscale.com/admin/settings/keys");
            }
        });
        ui.label(
            RichText::new("Made once on Tailscale's key page (\"Generate access token\"). Hearth only uses it to make invite links, and keeps it on this computer.")
                .size(11.0)
                .color(c_muted()),
        );
        let link = self.invite_link.lock().unwrap().clone();
        let busy = self.net_busy.load(std::sync::atomic::Ordering::Relaxed);
        ui.horizontal(|ui| {
            let can = !busy && self.settings.tailnet_api_token.trim().starts_with("tskey-") && st.device_id.is_some();
            if ui.add_enabled(can, accent_button("Create invite link")).clicked() {
                let (token, id, cell) = (self.settings.tailnet_api_token.clone(), st.device_id.clone().unwrap_or_default(), self.invite_link.clone());
                self.tailnet_action(ctx, move || {
                    let url = crate::tailnet::create_share_link(&token, &id)?;
                    *cell.lock().unwrap() = Some(url);
                    Ok("Invite link ready: send it to your friend.".into())
                });
            }
            if ui.button("Share from Tailscale's website instead").clicked() {
                crate::tailnet::open_in_browser("https://login.tailscale.com/admin/machines");
            }
        });
        if let Some(l) = &link {
            Frame::new().fill(c_main()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    qr_code(ui, l, 120.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(l).monospace().size(12.0));
                        if ui.button("Copy link").clicked() {
                            ui.ctx().copy_text(l.clone());
                            self.toasts.push(Toast { text: "Invite link copied".into(), at: Instant::now() });
                        }
                        ui.label(
                            RichText::new("Each link works once. Your friend opens it, signs in to Tailscale, and accepts. Then they press \"Look again\" in their Hearth.")
                                .size(11.5)
                                .color(c_muted()),
                        );
                    });
                });
            });
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Got an invite from a friend?").strong());
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut self.friend_link).hint_text("paste their invite link").desired_width(360.0));
            let ok = self.friend_link.trim().starts_with("https://");
            if ui.add_enabled(ok, accent_button("Accept")).clicked() {
                crate::tailnet::open_in_browser(self.friend_link.trim());
                self.toasts.push(Toast {
                    text: "Accept the invite in your browser, then press \"Look again\" to find their servers.".into(),
                    at: Instant::now(),
                });
            }
        });
    }

    fn network_devices(&mut self, ui: &mut Ui, st: &crate::tailnet::TailnetStatus) {
        section_label(ui, "DEVICES");
        let mine: Vec<_> = st.peers.iter().filter(|p| p.mine).collect();
        let others: Vec<_> = st.peers.iter().filter(|p| !p.mine).collect();
        for (title, list) in [("Yours", mine), ("Friends' (shared with you)", others)] {
            if list.is_empty() {
                continue;
            }
            ui.label(RichText::new(title).size(12.5).strong());
            for p in list {
                ui.horizontal(|ui| {
                    let color = if p.online { C_GREEN } else { c_muted() };
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, color);
                    ui.label(RichText::new(&p.name).strong());
                    ui.label(RichText::new(&p.os).size(11.5).color(c_muted()));
                    if !p.mine && !p.owner.is_empty() {
                        ui.label(RichText::new(format!("· {}", p.owner)).size(11.5).color(c_muted()));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(if p.online { "online" } else { "offline" }).size(11.5).color(color));
                    });
                });
            }
        }
        if st.peers.is_empty() {
            ui.label(RichText::new("No other devices yet. Install Tailscale on your phone or another computer and sign in with the same account.").size(12.0).color(c_muted()));
        }
    }
}

fn network_badge(st: &Option<crate::tailnet::TailnetStatus>) -> (&'static str, Color32) {
    match st {
        None => ("Checking…", c_muted()),
        Some(s) if s.connected() => ("Connected", C_GREEN),
        Some(s) if !s.installed => ("Not installed", C_LIVE),
        Some(s) if s.signed_out() => ("Signed out", c_accent()),
        Some(_) => ("Not connected", c_accent()),
    }
}
