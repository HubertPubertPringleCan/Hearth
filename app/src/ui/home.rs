//! Home: the server rail, hosting (several servers per computer) and joining.

use super::*;
use crate::server::ServerConfig;
use egui::{Align, Key, Layout, Rect, TextEdit};

impl HearthApp {
    pub(super) fn rail(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            if logo(ui, 48.0).on_hover_text("Home: host or join a server").clicked() {
                self.page = None;
                self.go_elsewhere();
            }
            ui.add_space(6.0);
            let on = matches!(self.page, Some(profile::Page::Messages)) || (self.page.is_none() && self.open_dm().is_some());
            let (rect, resp) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
            let fill = if on { c_accent() } else if resp.hovered() { c_hover() } else { c_card() };
            ui.painter().rect_filled(rect, corner(if on || resp.hovered() { 14 } else { 24 }), fill);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "💬", FontId::proportional(20.0), if on { c_on_accent() } else { c_text() });
            let unread = self.dm_unread();
            if unread > 0 {
                messages::badge(ui, rect.right_top() + vec2(-6.0, 8.0), unread);
            }
            if resp.on_hover_text("Private messages").clicked() {
                self.open_messages();
            }
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(vec2(32.0, 2.0), Sense::hover());
            ui.painter().rect_filled(r, corner(1), c_input());
            ui.add_space(6.0);
            let current = self.client.as_ref().map(|c| c.addr.clone());
            let call_addr = self.call_addr();
            let saved = self.settings.saved.clone();
            for s in saved {
                let selected = self.page.is_none() && current.as_deref() == Some(s.addr.as_str());
                let (rect, resp) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
                let radius = if selected || resp.hovered() { 14 } else { 24 };
                let fill = if selected { c_accent() } else if resp.hovered() { c_hover() } else { c_card() };
                let icon = match self.look_draft.as_ref().filter(|d| d.addr == s.addr) {
                    Some(d) => d.icon.clone(),
                    None => s.icon.clone(),
                };
                self.server_icon(ui, rect, radius as f32 * theme().round, icon.as_deref(), &s.label, fill);
                let (unread, connected) = self.server_state(&s.addr);
                if !selected && unread > 0 {
                    messages::badge(ui, rect.right_top() + vec2(-6.0, 8.0), unread);
                }
                if selected {
                    let bar = Rect::from_min_size(rect.left_top() + vec2(-12.0, 8.0), vec2(4.0, 32.0));
                    ui.painter().rect_filled(bar, corner(2), c_text());
                }
                let in_call = call_addr.as_deref() == Some(s.addr.as_str());
                if in_call {
                    let c = rect.right_bottom() - vec2(7.0, 7.0);
                    ui.painter().circle_filled(c, 9.0, c_rail());
                    ui.painter().circle_filled(c, 7.5, c_go());
                    ui.painter().text(c, Align2::CENTER_CENTER, "✆", FontId::proportional(10.0), Color32::WHITE);
                }
                let state = if in_call { "\nYou're in a call here" } else if connected && !selected { "\nConnected" } else { "" };
                let resp = resp.on_hover_text(format!("{}\n{}{state}", s.label, s.addr));
                if resp.clicked() && !selected {
                    self.connect(&ctx, s.addr.clone(), s.password.clone());
                }
                resp.context_menu(|ui| {
                    if ui.button("Forget this server").clicked() {
                        self.forget_server(&s.addr);
                        ui.close();
                    }
                });
                ui.add_space(6.0);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
            let fill = if resp.hovered() { c_green() } else { c_card() };
            ui.painter().rect_filled(rect, corner(if resp.hovered() { 14 } else { 24 }), fill);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "+",
                FontId::proportional(24.0),
                if resp.hovered() { Color32::WHITE } else { c_green() },
            );
            if resp.on_hover_text("Host or join another server").clicked() {
                self.page = None;
                self.go_elsewhere();
            }
        });
        // You, at the very bottom, and how Hearth looks.
        if ui.available_height() > 60.0 {
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                let p = self.settings.profile.clone();
                let r = self.avatar(ui, &p, 42.0, 0.0);
                if matches!(self.page, Some(profile::Page::Me)) {
                    ui.painter().circle_stroke(r.rect.center(), 23.0, Stroke::new(2.0, c_accent()));
                }
                if r.on_hover_text(format!("{}\nYour profile", p.name)).clicked() {
                    self.open_profile();
                }
                if ui.available_height() > 44.0 {
                    self.skin_button(ui);
                    self.game_button(ui);
                }
            });
        }
    }

    fn forget_server(&mut self, addr: &str) {
        self.settings.saved.retain(|x| x.addr != addr);
        self.settings.doors.remove(addr);
        self.settings.save();
        if let Some(c) = self.parked.remove(addr).and_then(|a| a.into_client()) {
            c.disconnect();
        }
    }

    pub(super) fn home(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let title = |s: &mut Self, ui: &mut Ui| {
                    ui.label(RichText::new("Hearth").size(40.0).strong().color(c_text()));
                    s.version_row(ui);
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Your own place to talk, share files and stream your screen, hosted right on this computer.")
                            .size(15.0)
                            .color(c_muted()),
                    );
                };
                if theme().styled {
                    // Something to read it on, in front of all that goes on behind.
                    let w = ui.available_width().min(700.0);
                    ui.allocate_ui_with_layout(vec2(w, 10.0), Layout::top_down(Align::Center), |ui| {
                        card_frame().inner_margin(Margin::symmetric(20, 14)).show(ui, |ui| {
                            ui.set_width(w - 40.0);
                            title(self, ui);
                        });
                    });
                } else {
                    title(self, ui);
                }
            });
            ui.add_space(20.0);
            let width = ui.available_width().min(1000.0);
            let two_columns = width > 780.0;
            let card_w = if two_columns { (width - 24.0) / 2.0 } else { width };
            let left_pad = ((ui.available_width() - width) / 2.0).max(0.0);
            let offline = self.offline();
            if offline {
                ui.horizontal_top(|ui| {
                    ui.add_space(left_pad);
                    ui.allocate_ui_with_layout(vec2(width, 10.0), Layout::top_down(Align::Min), |ui| self.offline_banner(ui, &ctx, width));
                });
                ui.add_space(20.0);
            }
            // Offline, everything below is greyed out (it can't work) until the internet is back
            // or "Use Hearth offline anyway" is pressed.
            let usable = !offline || self.offline_dismissed;
            ui.horizontal_top(|ui| {
                ui.add_space(left_pad);
                ui.add_enabled_ui(usable, |ui| {
                    if !usable {
                        ui.multiply_opacity(0.45);
                    }
                    ui.allocate_ui_with_layout(vec2(width, 10.0), Layout::top_down(Align::Min), |ui| {
                        self.guide_card(ui, &ctx, width);
                        ui.add_space(20.0);
                        self.hearth_network_card(ui, &ctx, width);
                    });
                });
            });
            ui.add_space(20.0);
            ui.horizontal_top(|ui| {
                ui.add_space(left_pad);
                if !usable {
                    ui.disable();
                    ui.multiply_opacity(0.45);
                }
                if two_columns {
                    ui.allocate_ui_with_layout(vec2(card_w, 10.0), Layout::top_down(Align::Min), |ui| self.host_card(ui, &ctx, card_w));
                    // (The usual space between things comes on top.)
                    ui.add_space(24.0 - ui.spacing().item_spacing.x);
                    ui.allocate_ui_with_layout(vec2(card_w, 10.0), Layout::top_down(Align::Min), |ui| self.join_card(ui, &ctx, card_w));
                } else {
                    ui.vertical(|ui| {
                        self.host_card(ui, &ctx, card_w);
                        ui.add_space(16.0);
                        self.join_card(ui, &ctx, card_w);
                    });
                }
            });
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.set_max_width(width);
                let note = |ui: &mut Ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Anyone with Hearth can host their own servers or join someone else's. Hosts keep running after you close \
                                 this window. With the private network, nothing on your computer is open to the internet.",
                            )
                            .size(12.5)
                            .color(c_muted()),
                        )
                        .wrap(),
                    );
                };
                if theme().styled {
                    card_frame().inner_margin(Margin::symmetric(20, 12)).show(ui, note);
                } else {
                    note(ui);
                }
            });
            ui.add_space(24.0);
        });
    }

    /// The loud "you're offline" panel: a red warning sign, what it means, and what to do.
    fn offline_banner(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        let red_text = readable(Color32::from_rgb(0xff, 0x9a, 0x9c), c_warn_bg(), 4.5);
        let tail_on = self.mesh.lock().unwrap().as_ref().map_or(false, |m| m.connected())
            || self.tailnet.lock().unwrap().as_ref().map_or(false, |t| t.connected());
        let checking = self.online_checking.load(std::sync::atomic::Ordering::Relaxed);
        Frame::new()
            .fill(c_warn_bg())
            .stroke(Stroke::new(1.5, c_live()))
            .corner_radius(corner(12))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(w - 36.0);
                ui.horizontal_top(|ui| {
                    warning_sign(ui, 44.0);
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("You're offline").size(21.0).strong().color(red_text));
                        ui.add_space(2.0);
                        ui.label(RichText::new(if tail_on {
                            "This computer can't reach the internet, so the Hearth network (Tailscale) can't carry anything either, even though it still says it's on."
                        } else {
                            "This computer can't reach the internet, and the Hearth network (Tailscale) isn't connected."
                        }));
                        ui.label(
                            RichText::new("Friends can't reach your servers and you can't join theirs until you're back online. Hearth checks again every few seconds.")
                                .color(c_muted()),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!checking, colored_button(if checking { "Checking…" } else { "Check again" }, c_live())).clicked() {
                                self.check_online(ctx);
                                self.mesh_checked = None;
                                self.tailnet_checked = None;
                            }
                            if !self.offline_dismissed {
                                if ui
                                    .link("Use Hearth offline anyway")
                                    .on_hover_text("Servers on this computer, and on your home network, still work without the internet")
                                    .clicked()
                                {
                                    self.offline_dismissed = true;
                                }
                            } else {
                                ui.label(RichText::new("Using Hearth offline: only this computer and your home network will work.").size(12.0).color(c_muted()));
                            }
                        });
                    });
                });
            });
    }

    fn host_card(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("🖥  Your servers").size(20.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Can I host?").on_hover_text("Find out whether friends could reach this computer without Tailscale").clicked() {
                        self.check_hosting(None, None);
                    }
                    if ui.button("+ Host another").on_hover_text("Run another server on this computer").clicked() {
                        let port = self.settings.hosted.iter().map(|h| h.port).max().unwrap_or(DEFAULT_PORT - 1) + 1;
                        let cfg = ServerConfig {
                            name: format!("Server {}", self.settings.hosted.len() + 1),
                            port,
                            data_dir: hosting::new_server_dir(),
                            ..Default::default()
                        };
                        self.host_edit = Some((usize::MAX, cfg, true));
                    }
                });
            });
            ui.label(RichText::new("Each one runs quietly in the background and keeps going after you close this window.").color(c_muted()));
            ui.add_space(8.0);
            let hosted = self.settings.hosted.clone();
            for (i, cfg) in hosted.iter().enumerate() {
                let status = self.host_status.get(i).cloned().flatten();
                self.host_row(ui, ctx, i, cfg, status);
                ui.add_space(8.0);
            }
            if self.settings.hosted.is_empty() {
                ui.label(RichText::new("No servers yet. Press \"+ Host another\" to make one.").color(c_muted()));
            }
            self.leftover_hosts(ui);
            if let Some(e) = &self.host_error {
                ui.label(RichText::new(e).color(c_live()));
            }
        });
    }

    /// Hearth servers still running on this computer that aren't in the list (left over from
    /// a removed server or another copy of the app): stop them to free their ports.
    fn leftover_hosts(&mut self, ui: &mut Ui) {
        let running = self.running_hosts.lock().unwrap().clone();
        let leftovers: Vec<_> = running
            .into_iter()
            .filter(|h| {
                !self.settings.hosted.iter().any(|c| {
                    h.data_dir.as_ref().map_or(false, |d| d == &c.data_dir)
                        || (h.port == Some(c.port) && self.host_status.iter().flatten().any(|s| s.port == c.port && s.pid as i32 == h.pid))
                })
            })
            .collect();
        if leftovers.is_empty() {
            return;
        }
        ui.add_space(6.0);
        Frame::new().fill(c_note_bg()).corner_radius(corner(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Still running, but not in your list").strong().color(c_accent()));
            ui.label(RichText::new("These keep their port busy. Stop them to free the port, or add them back.").size(11.5).color(c_muted()));
            for h in leftovers {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&h.name).strong());
                    ui.label(RichText::new(h.port.map(|p| format!("port {p}")).unwrap_or_else(|| "port unknown".into())).size(12.0).color(c_muted()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Stop and free the port").color(c_live()))).clicked() {
                            let ok = match h.port {
                                Some(p) => hosting::stop_port(p, Some(h.pid)),
                                None => false,
                            };
                            self.toast(if ok {
                                format!("Stopped \"{}\". Port {} is free.", h.name, h.port.unwrap_or(0))
                            } else {
                                format!("\"{}\" didn't stop.", h.name)
                            });
                            self.running_checked = None;
                        }
                        if let Some(dir) = &h.data_dir {
                            let cfg: Option<ServerConfig> = std::fs::read_to_string(dir.join("server.json"))
                                .ok()
                                .and_then(|t| serde_json::from_str(&t).ok());
                            if let Some(mut cfg) = cfg {
                                if ui.button("Add back").clicked() {
                                    cfg.data_dir = dir.clone();
                                    if let Some(p) = h.port {
                                        cfg.port = p;
                                    }
                                    self.settings.hosted.push(cfg);
                                    self.settings.save();
                                    self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
                                }
                            }
                        }
                    });
                });
            }
        });
    }

    /// "Remove this server?" with the choice to keep or delete its messages and files.
    pub(super) fn host_remove_window(&mut self, ctx: &egui::Context) {
        let Some((idx, mut delete_data)) = self.host_remove else { return };
        let Some(cfg) = self.settings.hosted.get(idx).cloned() else {
            self.host_remove = None;
            return;
        };
        let mut open = true;
        let mut confirm = false;
        egui::Window::new("Remove server")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(format!("Remove \"{}\"?", cfg.name)).strong().size(16.0));
                ui.label(format!(
                    "The server stops, port {} is freed, and it won't start at log-in any more. People connected to it are disconnected.",
                    cfg.port
                ));
                ui.checkbox(&mut delete_data, "Also delete its messages, pictures and files");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(colored_button("Remove", c_live())).clicked() {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() {
                        self.host_remove = None;
                    }
                });
            });
        if !open {
            self.host_remove = None;
            return;
        }
        if self.host_remove.is_some() {
            self.host_remove = Some((idx, delete_data));
        }
        if confirm {
            self.host_remove = None;
            // Also drop its secure web address, if it had one.
            if let Some(https) = crate::tailnet::serve_port(idx) {
                if self.serve_urls.lock().unwrap().remove(&cfg.port).is_some() {
                    std::thread::spawn(move || crate::tailnet::serve_off(https));
                }
            }
            // Leave the server first if this window is connected to it.
            if self.client.as_ref().map_or(false, |c| c.addr.ends_with(&format!(":{}", cfg.port))) {
                self.disconnect();
            }
            {
                let port = cfg.port;
                std::thread::spawn(move || crate::mesh::unexpose(port));
            }
            match hosting::remove(&cfg, delete_data) {
                Ok(msg) => {
                    self.settings.hosted.remove(idx);
                    let addr = format!("127.0.0.1:{}", cfg.port);
                    self.settings.saved.retain(|s| s.addr != addr);
                    self.settings.save();
                    self.host_error = None;
                    self.toast(msg);
                }
                Err(e) => self.host_error = Some(e),
            }
            self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
            self.running_checked = None;
        }
    }

    fn host_row(&mut self, ui: &mut Ui, ctx: &egui::Context, i: usize, cfg: &ServerConfig, status: Option<ServerStatus>) {
        let tail = self.tailnet.lock().unwrap().clone().filter(|t| t.connected());
        let secure_url = self.serve_urls.lock().unwrap().get(&cfg.port).cloned();
        Frame::new().fill(c_main()).corner_radius(corner(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&cfg.name).strong().size(16.0));
                ui.label(RichText::new(format!("port {}", cfg.port)).color(c_muted()).size(12.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, color) = if status.is_some() { ("Running", c_green()) } else { ("Stopped", c_muted()) };
                    ui.label(RichText::new(text).color(color).strong());
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, color);
                });
            });
            let (lock, lock_color) = match cfg.access {
                crate::server::Access::PrivateNetwork => ("🔒", c_green()),
                crate::server::Access::HomeNetwork => ("🏠", c_accent()),
                crate::server::Access::Internet => ("🌐", c_accent()),
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(lock).color(lock_color));
                ui.label(RichText::new(format!("Who can join: {}", cfg.access.label())).size(12.5).color(lock_color));
            });
            let mesh_on = self.mesh.lock().unwrap().as_ref().is_some_and(|m| m.connected());
            if cfg.access == crate::server::Access::PrivateNetwork && tail.is_none() && !mesh_on {
                ui.label(
                    RichText::new("Connect the private network above so others can reach this server; until then only this computer can.")
                        .size(11.5)
                        .color(c_accent()),
                );
            }
            if let Some(st) = &status {
                let mut copied = Vec::new();
                let copy_row = |ui: &mut Ui, label: &str, value: String, copied: &mut Vec<String>| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).color(c_muted()).size(12.5));
                        ui.label(RichText::new(&value).monospace().size(12.5));
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(value.clone());
                            copied.push("Copied".into());
                        }
                    });
                };
                if let Some(ip) = self.mesh.lock().unwrap().as_ref().filter(|m| m.connected()).and_then(|m| m.ip.clone()) {
                    copy_row(ui, "Hearth network:", format!("{ip}:{}", st.port), &mut copied);
                }
                if let Some(t) = &tail {
                    let host = t.dns_name.clone().or(t.ipv4.clone()).unwrap_or_default();
                    copy_row(ui, "Private address:", format!("{host}:{}", st.port), &mut copied);
                    if let Some(u) = &secure_url {
                        copy_row(ui, "Phones (secure):", u.clone(), &mut copied);
                    }
                }
                if cfg.access == crate::server::Access::HomeNetwork {
                    let lan = format!("{}:{}", st.lan_ip, st.port);
                    copy_row(ui, "Home network:", lan.clone(), &mut copied);
                    copy_row(ui, "Phones at home:", format!("http://{lan}/"), &mut copied);
                }
                if cfg.access == crate::server::Access::Internet {
                    let note = match st.upnp.as_str() {
                        "off" => format!("For the internet: open port {} on your router (forward it to this computer), or turn on the automatic way in Settings.", st.port),
                        "forwarded" => format!("Your router opened port {}.", st.port),
                        "trying" => "Asking your router to open the port…".into(),
                        other => format!(
                            "Your router didn't open the port ({}). Open port {} by hand.",
                            other.trim_start_matches("failed: "),
                            st.port
                        ),
                    };
                    ui.label(RichText::new(note).color(c_muted()).size(11.5));
                    ui.label(
                        RichText::new("From the internet, only people you give a code can come in, and it's encrypted. Browsers can't join that way.")
                            .size(11.5)
                            .color(c_muted()),
                    );
                }
                for c in copied {
                    self.toast(c);
                }
            }
            if let (Some(st), true) = (&status, self.show_qr == Some(i)) {
                Frame::new().fill(c_card()).corner_radius(corner(8)).inner_margin(Margin::same(10)).show(ui, |ui| {
                    ui.label(RichText::new("Check that other people can reach this server").strong());
                    ui.horizontal_top(|ui| {
                        if let Some(t) = &tail {
                            let url = secure_url
                                .clone()
                                .unwrap_or_else(|| format!("http://{}:{}/", t.dns_name.clone().or(t.ipv4.clone()).unwrap_or_default(), st.port));
                            ui.vertical(|ui| {
                                // Two side by side must fit in the card.
                                ui.set_max_width(170.0);
                                qr_code(ui, &url, 130.0);
                                ui.label(RichText::new("Private network").strong().size(12.0));
                                ui.label(
                                    RichText::new("On a phone with the Tailscale app signed in to your network (or shared with), scan this. Works from anywhere, even on mobile data.")
                                        .size(11.0)
                                        .color(c_muted()),
                                );
                            });
                            ui.add_space(10.0);
                        }
                        if cfg.access == crate::server::Access::HomeNetwork {
                            let lan = format!("http://{}:{}/", st.lan_ip, st.port);
                            ui.vertical(|ui| {
                                // Two side by side must fit in the card.
                                ui.set_max_width(170.0);
                                qr_code(ui, &lan, 130.0);
                                ui.label(RichText::new("Same Wi-Fi").strong().size(12.0));
                                ui.label(RichText::new("Scan with your phone's camera. If Hearth opens, people at home can join.").size(11.0).color(c_muted()));
                            });
                        }
                    });
                    ui.label(
                        RichText::new("Friends can also use \"Test connection\" on their Join card with your address before joining.")
                            .size(11.0)
                            .color(c_muted()),
                    );
                });
            }
            ui.horizontal_wrapped(|ui| {
                if status.is_some() {
                    if ui.add(accent_button("Open")).clicked() {
                        let addr = format!("127.0.0.1:{}", cfg.port);
                        self.settings.remember_server(&cfg.name, &addr, "");
                        self.connect(ctx, addr, String::new());
                    }
                    if ui.button("Stop").clicked() {
                        hosting::stop(cfg);
                        if let Some(s) = self.host_status.get_mut(i) {
                            *s = None;
                        }
                    }
                } else if ui.add(accent_button("Start hosting")).clicked() {
                    self.settings.save();
                    match hosting::start(cfg) {
                        Ok(()) => {
                            self.host_error = None;
                            if let Some(s) = self.host_status.get_mut(i) {
                                *s = hosting::status(cfg);
                            }
                            let addr = format!("127.0.0.1:{}", cfg.port);
                            self.settings.remember_server(&cfg.name, &addr, "");
                            self.connect(ctx, addr, String::new());
                        }
                        Err(e) => self.host_error = Some(e),
                    }
                }
                // Where people can come in from anywhere, the code below is the usual way to invite.
                let internet = cfg.access == crate::server::Access::Internet;
                let invite = if internet { egui::Button::new("🔗 Tailscale invite") } else { accent_button("🔗 Invite") };
                let tip = if internet { "Invite over the Hearth network (Tailscale)" } else { "Make a server code a friend pastes into Join a server" };
                if status.is_some() && ui.add(invite).on_hover_text(tip).clicked() {
                    self.open_invite(ctx, i);
                }
                // Codes of the server's own guest list (no Tailscale needed).
                if status.is_some() {
                    let b = if internet { accent_button("🎟 Invite") } else { egui::Button::new("🎟 Make a code") };
                    if ui.add(b).on_hover_text("Invite someone, and see who can get in").clicked() {
                        let addr = format!("127.0.0.1:{}", cfg.port);
                        self.settings.remember_server(&cfg.name, &addr, "");
                        self.connect(ctx, addr, String::new());
                        self.open_guests(true);
                    }
                }
                if ui.button("⚙ Settings").clicked() {
                    self.host_edit = Some((i, cfg.clone(), hosting::autostart_enabled(cfg)));
                }
                if status.is_some() {
                    let open = self.show_qr == Some(i);
                    if internet {
                        if ui.button("🔍 Check the connection").on_hover_text("Find out whether friends can reach it from the internet, and test it with your phone").clicked() {
                            self.check_hosting(Some(cfg.data_dir.clone()), None);
                        }
                    } else if ui.add(egui::Button::new("📱 Test from your phone").selected(open)).clicked() {
                        self.show_qr = if open { None } else { Some(i) };
                    }
                    if tail.is_some() {
                        if let Some(https) = crate::tailnet::serve_port(i) {
                            let port = cfg.port;
                            if secure_url.is_none() {
                                if ui
                                    .button("🔒 Secure web address")
                                    .on_hover_text("An https address on your private network, so phones can install Hearth as an app and use the microphone")
                                    .clicked()
                                {
                                    let urls = self.serve_urls.clone();
                                    self.tailnet_action(ctx, move || {
                                        let u = crate::tailnet::serve_on(https, port)?;
                                        urls.lock().unwrap().insert(port, u.clone());
                                        Ok(format!("Secure address ready: {u}"))
                                    });
                                }
                            } else if ui.button("Remove secure address").clicked() {
                                let urls = self.serve_urls.clone();
                                self.tailnet_action(ctx, move || {
                                    crate::tailnet::serve_off(https);
                                    urls.lock().unwrap().remove(&port);
                                    Ok("Secure address removed".into())
                                });
                            }
                        }
                    }
                }
                if ui
                    .add(egui::Button::new(RichText::new("🗑 Remove").color(c_live())))
                    .on_hover_text("Stop this server for good and free its port")
                    .clicked()
                {
                    self.host_remove = Some((i, false));
                }
            });
        });
    }

    /// Settings of a server hosted on this computer, including its port and who may join.
    pub(super) fn host_edit_window(&mut self, ctx: &egui::Context) {
        let Some((idx, mut cfg, mut autostart)) = self.host_edit.take() else { return };
        let mut open = true;
        let (mut save, mut check) = (false, false);
        let new = idx == usize::MAX;
        egui::Window::new(if new { "Host another server" } else { "Server settings" })
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                egui::Grid::new("hostedit").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    ui.label("Server name");
                    ui.add(TextEdit::singleline(&mut cfg.name).desired_width(f32::INFINITY));
                    ui.end_row();
                    ui.label("Port");
                    ui.add(egui::DragValue::new(&mut cfg.port).range(1024..=65535));
                    ui.end_row();
                    ui.label("Password");
                    let hint = if cfg.access == crate::server::Access::Internet { "not needed: codes do this" } else { "optional" };
                    ui.add(TextEdit::singleline(&mut cfg.password).password(true).hint_text(hint).desired_width(f32::INFINITY));
                    ui.end_row();
                    ui.label("Largest file");
                    ui.add(egui::DragValue::new(&mut cfg.max_upload_mb).range(1..=100_000).suffix(" MB"));
                    ui.end_row();
                });
                ui.add_space(6.0);
                section_label(ui, "WHO CAN JOIN");
                use crate::server::Access;
                ui.radio_value(&mut cfg.access, Access::PrivateNetwork, "🔒 Private network only (recommended)");
                ui.label(RichText::new("    Only devices on your Tailscale network, or people you share this computer with. Nothing is open to the internet.").size(11.0).color(c_muted()));
                ui.radio_value(&mut cfg.access, Access::HomeNetwork, "🏠 Private network + home Wi-Fi");
                ui.label(RichText::new("    Also devices connected to your home network.").size(11.0).color(c_muted()));
                ui.radio_value(&mut cfg.access, Access::Internet, "🌐 From anywhere, with a code");
                ui.label(RichText::new("    No Tailscale needed: each friend gets a code from you, and it's encrypted. Needs an open port on your router.").size(11.0).color(c_muted()));
                if cfg.access == Access::Internet {
                    ui.checkbox(&mut cfg.upnp, "Open the port on my router automatically");
                    if !cfg.upnp {
                        ui.label(
                            RichText::new(format!(
                                "Open port {} on your router yourself (forward it to this computer), then type your home's internet address under Guests in the server.",
                                cfg.port
                            ))
                            .size(11.0)
                            .color(c_muted()),
                        );
                    }
                    check = ui.button("Check whether that works here").clicked();
                } else {
                    cfg.upnp = false;
                }
                ui.checkbox(&mut autostart, "Start this server when the computer starts")
                    .on_hover_text("It keeps running after you close Hearth or log out, and starts again by itself if it ever stops unexpectedly.");
                ui.add_enabled_ui(autostart, |ui| {
                    ui.checkbox(&mut cfg.auto_update, "Keep this server up to date by itself")
                        .on_hover_text("Only installs versions signed by Hearth's maker. If the server doesn't start with a new one, the old one is put back.")
                        .on_disabled_hover_text("Only for servers that start with the computer");
                });
                if let Some(s) = self.host_status.get(idx).and_then(|s| s.as_ref()).filter(|s| !s.version.is_empty()) {
                    let locked = if s.locked { "Locked in: it can't see this computer's other files." } else { "Not locked in: it could see your other files." };
                    ui.label(RichText::new(format!("    It runs Hearth {}. New versions go in when nobody is in a call.\n    {locked}", s.version)).size(11.0).color(c_muted()));
                }
                ui.label(RichText::new(format!("Messages and files are kept in {}", cfg.data_dir.display())).size(11.0).color(c_muted()));
                let clash = self.settings.hosted.iter().enumerate().any(|(i, h)| i != idx && h.port == cfg.port);
                if clash {
                    ui.label(RichText::new("Another of your servers already uses this port.").color(c_live()));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let label = if new { "Add server" } else { "Save" };
                    if ui.add_enabled(!clash, accent_button(label)).clicked() {
                        save = true;
                    }
                    if !new {
                        ui.label(RichText::new("A running server restarts to use the new settings.").size(11.5).color(c_muted()));
                    }
                });
            });
        if check {
            // A server that keeps its port is checked as it runs; otherwise just the port.
            let same = self.settings.hosted.get(idx).filter(|h| h.port == cfg.port).map(|h| h.data_dir.clone());
            self.check_hosting(same, Some(cfg.port));
        }
        if save {
            if new {
                self.settings.hosted.push(cfg.clone());
            } else if let Some(old) = self.settings.hosted.get(idx).cloned() {
                self.settings.hosted[idx] = cfg.clone();
                if hosting::status(&old).is_some() {
                    if let Err(e) = hosting::restart(&old, &cfg) {
                        self.host_error = Some(e);
                    }
                } else {
                    let _ = hosting::write_config(&cfg);
                }
            }
            if let Err(e) = hosting::set_autostart(autostart, &cfg) {
                self.host_error = Some(e);
            }
            self.settings.save();
            self.host_status = self.settings.hosted.iter().map(hosting::status).collect();
        } else if open {
            self.host_edit = Some((idx, cfg, autostart));
        }
    }

    fn join_card(&mut self, ui: &mut Ui, ctx: &egui::Context, w: f32) {
        card_frame().show(ui, |ui| {
            ui.set_width(w - 40.0);
            ui.label(RichText::new("🔗  Join a server").size(20.0).strong());
            ui.label(RichText::new("Paste the server code your friend sent, or type their server's address.").color(c_muted()));
            ui.add_space(10.0);
            let mut go = false;
            egui::Grid::new("joinform").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                ui.label("You");
                ui.horizontal(|ui| {
                    let p = self.settings.profile.clone();
                    self.avatar(ui, &p, 26.0, 0.0);
                    ui.label(emoji::person_text(&p.name, 14.0).strong());
                    if ui.small_button("Edit profile").clicked() {
                        self.open_profile();
                    }
                });
                ui.end_row();
                ui.label("Server Code\n(optional)");
                let r = ui.add(TextEdit::singleline(&mut self.join_code).hint_text("the code your friend sent").desired_width(f32::INFINITY));
                go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.end_row();
                let code = self.join_code.trim().to_string();
                let invite = (!code.is_empty()).then(|| crate::mesh::decode_invite(&code)).flatten();
                ui.label("Address");
                // A server code carries the address, so the address box isn't needed with one.
                let hint = if invite.is_some() { "not needed: the code has it" } else { "e.g. 100.101.102.103:7777" };
                let r = ui.add_enabled(invite.is_none(), TextEdit::singleline(&mut self.join_addr).hint_text(hint).desired_width(f32::INFINITY));
                go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.end_row();
                ui.label("Password");
                let r = ui.add(
                    TextEdit::singleline(&mut self.join_password)
                        .password(true)
                        .hint_text("if the host set one")
                        .desired_width(f32::INFINITY),
                );
                go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.end_row();
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(accent_button("Join").min_size(vec2(110.0, 34.0))).clicked() {
                    go = true;
                }
                let busy = self.probe.as_ref().map_or(false, |p| p.lock().unwrap().is_none());
                if ui
                    .add_enabled(!busy && !(self.join_addr.trim().is_empty() && self.join_code.trim().is_empty()), egui::Button::new("Test connection").min_size(vec2(0.0, 34.0)))
                    .on_hover_text("Check that a Hearth server answers at this address, without joining")
                    .clicked()
                {
                    let cell = Arc::new(std::sync::Mutex::new(None));
                    // With a server code, test the address inside it.
                    let inv = crate::mesh::decode_invite(self.join_code.trim());
                    let door = inv.clone().and_then(|i| Some(crate::settings::Door { key: i.s?, pass: i.t, addrs: i.o }));
                    let addr = inv.map(|i| i.a).unwrap_or_else(|| self.join_addr.trim().to_string());
                    let door = door.or_else(|| self.settings.doors.get(&addr).cloned());
                    let (c2, ctx2) = (cell.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        *c2.lock().unwrap() = Some(match &door {
                            Some(d) => crate::client::probe_door(&addr, d),
                            None => crate::client::probe(&addr),
                        });
                        ctx2.request_repaint();
                    });
                    self.probe = Some(cell);
                }
                if busy {
                    ui.spinner();
                }
            });
            let failed = self.probe.as_ref().is_some_and(|p| matches!(&*p.lock().unwrap(), Some(Err(_))));
            if let Some(p) = &self.probe {
                match p.lock().unwrap().as_ref() {
                    Some(Ok(m)) => {
                        ui.label(RichText::new(format!("✔ {m}")).color(c_green()).size(12.5));
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(format!("✖ {e}")).color(c_live()).size(12.5));
                    }
                    None => {}
                }
            }
            if failed && ui.button("Find out why").clicked() {
                let text = if self.join_code.trim().is_empty() { self.join_addr.clone() } else { self.join_code.clone() };
                self.check_joining(ctx, &text);
            }
            let code = self.join_code.trim();
            if let Some(inv) = crate::mesh::decode_invite(if code.is_empty() { &self.join_addr } else { code }) {
                ui.label(RichText::new(format!("🔗 Server code for \"{}\": Join sets everything up, no sign-in needed.", inv.n)).color(c_green()).size(12.5));
            } else if !code.is_empty() {
                ui.label(RichText::new("✖ That isn't a Hearth server code. Copy the whole code your friend sent.").color(c_live()).size(12.5));
            }
            if let Some(p) = self.mesh_progress.lock().unwrap().clone() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(p).color(c_accent()).size(12.5));
                });
            }
            if go {
                self.settings.save();
                let code = self.join_code.trim().to_string();
                if let Some(inv) = (!code.is_empty()).then(|| crate::mesh::decode_invite(&code)).flatten() {
                    self.accept_invite(ctx, inv);
                } else if !code.is_empty() {
                    self.toast("That server code isn't complete. Copy the whole code your friend sent.");
                } else if let Some(inv) = crate::mesh::decode_invite(&self.join_addr) {
                    self.accept_invite(ctx, inv);
                } else {
                    let (a, p) = (self.join_addr.clone(), self.join_password.clone());
                    self.connect(ctx, a, p);
                }
            }
            if !self.settings.saved.is_empty() {
                ui.add_space(14.0);
                section_label(ui, "SAVED SERVERS");
                let saved = self.settings.saved.clone();
                for s in saved.iter().rev().take(6) {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                        self.server_icon(ui, rect, 8.0, s.icon.as_deref(), &s.label, c_input());
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&s.label).strong());
                            ui.label(RichText::new(&s.addr).size(11.5).color(c_muted()));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("✖").on_hover_text("Forget").clicked() {
                                self.forget_server(&s.addr);
                            }
                            if ui.button("Join").clicked() {
                                self.connect(ctx, s.addr.clone(), s.password.clone());
                            }
                        });
                    });
                }
            }
        });
    }

    pub(super) fn connection_screen(&mut self, ui: &mut Ui, status: ConnStatus) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().frame(Frame::new().fill(c_main_bg()).inner_margin(Margin::same(8))).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.3);
                match status {
                    ConnStatus::Connecting => {
                        ui.spinner();
                        let waiting = self.client.as_ref().is_some_and(|c| c.shared.lock().unwrap().waiting);
                        ui.label(RichText::new(if waiting { "Waiting for the host" } else { "Connecting…" }).size(18.0));
                        if let Some(c) = &self.client {
                            ui.label(RichText::new(&c.addr).color(c_muted()));
                        }
                        if waiting {
                            ui.label("The host was asked to let you in. This goes on by itself once they say yes.");
                            ui.add_space(12.0);
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(120.0, 32.0))).clicked() {
                                if let Some(c) = &self.client {
                                    self.left.insert(c.addr.clone());
                                }
                                self.rejoin = None;
                                self.disconnect();
                            }
                        }
                    }
                    ConnStatus::Failed(e) => {
                        // Laid out like the original's paused screen (0x282772).
                        let addr = self.client.as_ref().map(|c| c.addr.clone()).unwrap_or_default();
                        ui.label(RichText::new("Connection paused").size(22.0).strong());
                        ui.label(RichText::new(format!(
                            "We couldn't stay connected to {addr}. Check your connection and that the host is running, then try again."
                        )));
                        if !e.starts_with(crate::client::REJECTED) {
                            ui.label(RichText::new("Hearth keeps trying by itself.").color(c_muted()));
                        }
                        ui.label(RichText::new(e).size(12.0).color(c_muted()));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let w = 388.0;
                            ui.add_space((ui.available_width() - w) / 2.0);
                            if ui.add(accent_button("Retry").min_size(vec2(120.0, 32.0))).clicked() {
                                if let Some(c) = &self.client {
                                    let (a, p) = (c.addr.clone(), self.join_password.clone());
                                    self.connect(&ctx, a, p);
                                }
                            }
                            if ui.add(egui::Button::new("Find out why").min_size(vec2(120.0, 32.0))).clicked() {
                                self.check_joining(&ctx, &addr);
                            }
                            if ui.add(egui::Button::new("Cancel").min_size(vec2(120.0, 32.0))).clicked() {
                                if let Some(c) = &self.client {
                                    self.left.insert(c.addr.clone());
                                }
                                self.rejoin = None;
                                self.disconnect();
                            }
                        });
                    }
                    ConnStatus::Connected => {}
                }
            });
        });
    }
}
