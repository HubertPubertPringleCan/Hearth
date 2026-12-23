//! The Hearth network (Tailscale built into Hearth): the Home panel, inviting friends to a
//! server, and accepting an invite.

use super::*;
use egui::{Align, Layout, TextEdit};

impl HearthApp {
    /// Run a Hearth network action in the background, showing progress and the result.
    fn mesh_action(&mut self, ctx: &egui::Context, f: impl FnOnce(Arc<std::sync::Mutex<Option<String>>>) -> Result<String, String> + Send + 'static) {
        if self.mesh_busy.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let (busy, msg, progress, cell, ctx2) =
            (self.mesh_busy.clone(), self.mesh_msg.clone(), self.mesh_progress.clone(), self.mesh.clone(), ctx.clone());
        *msg.lock().unwrap() = None;
        std::thread::spawn(move || {
            let r = f(progress.clone());
            *progress.lock().unwrap() = None;
            *msg.lock().unwrap() = Some(r);
            *cell.lock().unwrap() = Some(crate::mesh::status());
            busy.store(false, std::sync::atomic::Ordering::Relaxed);
            ctx2.request_repaint();
        });
    }

    pub(super) fn mesh_turn_on(&mut self, ctx: &egui::Context, sign_in: bool) {
        let device = self.settings.device.clone();
        let ports: Vec<u16> = self
            .settings
            .hosted
            .iter()
            .zip(self.host_status.iter())
            .filter(|(_, s)| s.is_some())
            .map(|(c, _)| c.port)
            .collect();
        self.mesh_action(ctx, move |p| {
            let r = crate::mesh::turn_on(&device, sign_in, p)?;
            if crate::mesh::status().connected() {
                for port in ports {
                    let _ = crate::mesh::expose(port);
                }
            }
            Ok(r)
        });
    }

    /// Use a friend's invite code: set up the network part, join, then open the server.
    pub(super) fn accept_invite(&mut self, ctx: &egui::Context, inv: crate::mesh::Invite) {
        if let Some(key) = inv.s.clone() {
            self.accept_door_code(ctx, inv, key);
            return;
        }
        let (device, cell, ctx2, progress, busy) =
            (self.settings.device.clone(), self.pending_join.clone(), ctx.clone(), self.mesh_progress.clone(), self.mesh_busy.clone());
        if busy.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let typed_pw = self.join_password.clone();
        std::thread::spawn(move || {
            let r = crate::mesh::accept_invite(&inv, &device, progress.clone());
            *progress.lock().unwrap() = None;
            let pw = inv.p.clone().unwrap_or(typed_pw);
            *cell.lock().unwrap() = Some(r.map(|addr| (addr, inv.n.clone(), pw)));
            busy.store(false, std::sync::atomic::Ordering::Relaxed);
            ctx2.request_repaint();
        });
    }

    /// Join a server by its key (see `door`): no private network needed. A code from a server
    /// that's known already only updates where it is.
    fn accept_door_code(&mut self, ctx: &egui::Context, inv: crate::mesh::Invite, key: String) {
        let good = |a: &String| crate::guests::clean_address(a).is_some_and(|a| !a.is_empty());
        if crate::door::unhex::<32>(&key).is_none() || !good(&inv.a) {
            self.toast("That server code isn't complete. Copy the whole code your friend sent.");
            return;
        }
        let known = self.settings.doors.iter().find(|(a, d)| d.key == key && self.settings.saved.iter().any(|s| s.addr == **a)).map(|(a, _)| a.clone());
        let addr = known.unwrap_or_else(|| inv.a.clone());
        let mut addrs = vec![inv.a];
        addrs.extend(inv.o.into_iter().filter(good).take(12));
        // Connected the old way until now, or to the server's old address: begin anew.
        if let Some(c) = self.parked.remove(&addr).and_then(|a| a.into_client()) {
            c.disconnect();
        }
        if self.client.as_ref().is_some_and(|c| c.addr == addr) {
            self.disconnect();
        }
        self.settings.doors.insert(addr.clone(), crate::settings::Door { key, pass: inv.t, addrs });
        self.settings.remember_server(&inv.n, &addr, "");
        self.join_addr = addr.clone();
        self.join_code.clear();
        self.close_setup();
        self.connect(ctx, addr, String::new());
    }

    pub(super) fn open_invite(&mut self, ctx: &egui::Context, idx: usize) {
        self.invite = Some((idx, Arc::new(std::sync::Mutex::new(None))));
        if self.mesh.lock().unwrap().as_ref().map_or(false, |m| m.connected()) {
            self.make_invite(ctx);
        }
    }

    fn make_invite(&mut self, ctx: &egui::Context) {
        let Some((idx, cell)) = self.invite.clone() else { return };
        let Some(cfg) = self.settings.hosted.get(idx).cloned() else { return };
        *cell.lock().unwrap() = None;
        let secret = self.settings.tailnet_api_token.clone();
        let pw = (self.invite_include_password && !cfg.password.is_empty()).then(|| cfg.password.clone());
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            *cell.lock().unwrap() = Some(crate::mesh::make_invite(&cfg.name, cfg.port, &secret, pw));
            ctx2.request_repaint();
        });
    }

    /// The Home panel for the Hearth network.
    pub(super) fn hearth_network_card(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        let st = self.mesh.lock().unwrap().clone();
        let busy = self.mesh_busy.load(std::sync::atomic::Ordering::Relaxed);
        let progress = self.mesh_progress.lock().unwrap().clone();
        let msg = self.mesh_msg.lock().unwrap().clone();
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔒  Hearth network").size(20.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, color) = match &st {
                        None => ("Checking…", c_muted()),
                        Some(s) if s.connected() => ("On", C_GREEN),
                        Some(s) if s.running && s.state == "NeedsLogin" => ("Ready to join invites", c_accent()),
                        Some(_) => ("Off", c_muted()),
                    };
                    ui.label(RichText::new(text).color(color).strong());
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, color);
                });
            });
            ui.label(
                RichText::new(
                    "Tailscale's encrypted private network, built into Hearth: no extra app, no router setup, nothing open to the internet, \
                     and VPNs like Mullvad don't get in the way. Hosts sign in once; friends just paste a server code.",
                )
                .color(c_muted()),
            );
            ui.add_space(6.0);
            match &st {
                Some(s) if s.connected() => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("This computer:").color(c_muted()));
                        ui.label(RichText::new(s.ip.clone().unwrap_or_default()).monospace());
                        if let Some(n) = &s.network {
                            ui.label(RichText::new(format!("· network of {n}")).size(12.0).color(c_muted()));
                        }
                        let online = s.peers.iter().filter(|p| p.online).count();
                        ui.label(RichText::new(format!("· {online} other computers online")).size(12.0).color(c_muted()));
                    });
                    ui.label(RichText::new("Press 🔗 Invite on one of your servers below and send the code to a friend.").size(12.5));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Sign out")).clicked() {
                            self.mesh_action(ctx, |_| crate::mesh::sign_out());
                        }
                    });
                }
                Some(s) if s.running && s.state == "NeedsLogin" => {
                    ui.label("Joining a friend's server: paste their server code into Join a server (Server Code box). To host for friends, sign in once:");
                    if ui.add_enabled(!busy, accent_button("Sign in to host")).clicked() {
                        self.mesh_turn_on(ctx, true);
                    }
                }
                _ => {
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy && st.is_some(), accent_button("Turn on and sign in")).on_hover_text("For hosting servers for friends").clicked() {
                            self.mesh_turn_on(ctx, true);
                        }
                        ui.label(RichText::new("Only joining? Just paste a server code into Join a server: Hearth sets this up by itself.").size(12.0).color(c_muted()));
                    });
                }
            }
            let joined: Vec<_> = self.nets.lock().unwrap().iter().filter(|n| n.0 != crate::mesh::OWN && n.1.state != "NeedsLogin").cloned().collect();
            if !joined.is_empty() {
                ui.add_space(8.0);
                section_label(ui, "FRIENDS' NETWORKS (ALL ON AT THE SAME TIME)");
                for (net, s) in joined {
                    ui.horizontal(|ui| {
                        let on = s.connected();
                        dot_label(ui, RichText::new(s.network.clone().unwrap_or_else(|| "A friend's network".into())), if on { C_GREEN } else { c_muted() });
                        let n = s.peers.iter().filter(|p| p.online).count();
                        ui.label(RichText::new(if on { format!("{} · {n} online", s.ip.clone().unwrap_or_default()) } else { "Not connected".into() }).size(12.0).color(c_muted()));
                        if ui.add_enabled(!busy, egui::Button::new("Leave").small()).on_hover_text("You'd need a new code to come back").clicked() {
                            self.mesh_action(ctx, move |_| crate::mesh::leave(net));
                        }
                    });
                }
            }
            if let Some(p) = &progress {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(p).color(c_accent()));
                });
            }
            match &msg {
                Some(Ok(t)) => {
                    ui.label(RichText::new(format!("✔ {t}")).color(C_GREEN).size(12.5));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE).size(12.5));
                }
                None => {}
            }
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button("Tailscale app on this computer (advanced)…")
                        .on_hover_text("Use the Tailscale app installed on this computer instead")
                        .clicked()
                    {
                        self.show_network = true;
                        self.search_servers(ctx);
                        self.run_diagnosis(ctx, true);
                    }
                });
            });
        });
    }

    /// Invite a friend to a server: the code to send, and the host's one-time setup.
    pub(super) fn invite_window(&mut self, ctx: &egui::Context) {
        let Some((idx, cell)) = self.invite.clone() else { return };
        let Some(cfg) = self.settings.hosted.get(idx).cloned() else {
            self.invite = None;
            return;
        };
        let st = self.mesh.lock().unwrap().clone();
        let connected = st.as_ref().map_or(false, |m| m.connected());
        let result = cell.lock().unwrap().clone();
        let busy = self.mesh_busy.load(std::sync::atomic::Ordering::Relaxed);
        let progress = self.mesh_progress.lock().unwrap().clone();
        let mut open = true;
        let mut remake = false;
        egui::Window::new(format!("Invite friends to {}", cfg.name))
            .id(egui::Id::unique("invite-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                if !connected {
                    ui.label("Invites travel over the Hearth network, which isn't on yet. Turn it on and sign in once (any Google, Microsoft, GitHub or Apple account):");
                    if ui.add_enabled(!busy, accent_button("Turn on and sign in")).clicked() {
                        self.mesh_turn_on(ctx, true);
                    }
                    if let Some(p) = &progress {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(p).color(c_accent()));
                        });
                    }
                    if let Some(Err(e)) = self.mesh_msg.lock().unwrap().clone() {
                        ui.label(RichText::new(e).color(C_LIVE));
                    }
                    return;
                }
                let has_secret = self.settings.tailnet_api_token.trim().starts_with("tskey-");
                match &result {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Making an invite…");
                        });
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
                    }
                    Some(Ok(code)) => {
                        ui.label(RichText::new("Send this server code to your friend. They paste it into Server Code under Join a server in Hearth and press Join.").strong());
                        Frame::new().fill(c_main()).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                qr_code(ui, code, 120.0);
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(code).monospace().size(11.0)).wrap());
                                    if ui.add(accent_button("Copy code")).clicked() {
                                        ui.ctx().copy_text(code.clone());
                                        self.toasts.push(Toast { text: "Server code copied".into(), at: Instant::now() });
                                    }
                                });
                            });
                        });
                        if has_secret {
                            let single = self.settings.tailnet_api_token.trim().starts_with("tskey-api-");
                            ui.label(
                                RichText::new(if single {
                                    "Works once and for 7 days: make one per friend. They don't need a Tailscale account or app."
                                } else {
                                    "Contains your reusable join key: anyone with this code can join your network. They don't need a Tailscale account or app."
                                })
                                .size(11.5)
                                .color(c_muted()),
                            );
                        } else {
                            ui.label(
                                RichText::new("This code has no join key yet, so it only works for friends already on your network. Do the one-time setup below to let anyone join with just the code.")
                                    .size(11.5)
                                    .color(c_accent()),
                            );
                        }
                    }
                }
                if !cfg.password.is_empty() && ui.checkbox(&mut self.invite_include_password, "Include the server's password in the code").changed() {
                    remake = true;
                }
                ui.add_space(8.0);
                egui::CollapsingHeader::new(RichText::new(if has_secret { "Invite setup (done)" } else { "One-time setup: let friends join with just the code" }).strong())
                    .id_salt("invite-setup")
                    .default_open(!has_secret)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "Hearth needs permission to add your friends' computers to your network. On the page that opens, press \"Generate access token\" \
                                 (Hearth then makes a single-use key per invite) or \"Generate auth key\" with Reusable on, then paste it here. Kept only on this computer.",
                            )
                            .size(11.5)
                            .color(c_muted()),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Open the key page").clicked() {
                                crate::mesh::open_in_browser("https://login.tailscale.com/admin/settings/keys");
                            }
                            let r = ui.add(
                                TextEdit::singleline(&mut self.settings.tailnet_api_token).password(true).hint_text("tskey-…").desired_width(240.0),
                            );
                            if r.changed() {
                                self.settings.save();
                            }
                            if r.lost_focus() && self.settings.tailnet_api_token.trim().starts_with("tskey-") {
                                remake = true;
                            }
                        });
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Make a new code").clicked() {
                        remake = true;
                    }
                });
            });
        if !open {
            self.invite = None;
            return;
        }
        if remake || (connected && result.is_none() && !self.invite_started(&cell)) {
            self.make_invite(ctx);
        }
    }

    /// Whether an invite is already being made (so it isn't started twice).
    fn invite_started(&self, cell: &Arc<std::sync::Mutex<Option<Result<String, String>>>>) -> bool {
        // An invite is made right away when the window opens on a connected network; when the
        // network was off, make one as soon as it comes on.
        Arc::strong_count(cell) > 2
    }
}
