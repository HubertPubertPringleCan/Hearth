//! Windows: share your screen, user settings (profile, account, audio tests, notifications,
//! streaming), server settings, a member's card with volume controls, and the picture viewer.

use super::*;
use crate::audio::TestKind;
use crate::client::FileState;
use crate::media::{FRAME_RATES, PRESETS, RESOLUTIONS};
use egui::{Key, Rect, TextEdit};

fn level_meter(ui: &mut Ui, db: f32, gate: Option<f32>) {
    let frac = ((db + 80.0) / 70.0).clamp(0.0, 1.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    ui.painter().rect_filled(r, corner(5), c_input());
    let on = gate.map_or(true, |g| db >= g);
    let fill = Rect::from_min_size(r.min, vec2(r.width() * frac, r.height()));
    ui.painter().rect_filled(fill, corner(5), if on { c_green() } else { c_muted() });
    if let Some(g) = gate {
        let gx = r.left() + r.width() * ((g + 80.0) / 70.0).clamp(0.0, 1.0);
        ui.painter().line_segment([egui::pos2(gx, r.top() - 2.0), egui::pos2(gx, r.bottom() + 2.0)], Stroke::new(2.0, c_accent()));
    }
}

impl HearthApp {
    pub(super) fn golive_window(&mut self, ctx: &egui::Context) {
        if !self.show_golive {
            return;
        }
        let mut open = true;
        let live = self.share.as_ref().map_or(false, |s| s.phase() == SharePhase::Live);
        let caps = media::capabilities();
        egui::Window::new(if live { "Stream quality" } else { "Share your screen" })
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                section_label(ui, "QUICK PICKS");
                ui.horizontal_wrapped(|ui| {
                    for (name, p) in PRESETS.iter() {
                        let q = p.clone_quality();
                        let selected = self.draft.height == q.height && self.draft.fps == q.fps && self.draft.kbps == q.kbps;
                        let label = format!("{name}\n{} · {} fps", if q.height == 0 { "full".to_string() } else { format!("{}p", q.height) }, q.fps);
                        if ui.add(egui::Button::new(RichText::new(label).size(12.5)).selected(selected).min_size(vec2(82.0, 40.0))).clicked() {
                            let enc = self.draft.encoder.clone();
                            self.draft = q;
                            self.draft.encoder = enc;
                        }
                    }
                });
                ui.add_space(8.0);
                section_label(ui, "RESOLUTION");
                ui.horizontal_wrapped(|ui| {
                    for (h, label) in RESOLUTIONS {
                        ui.selectable_value(&mut self.draft.height, h, label);
                    }
                });
                section_label(ui, "FRAME RATE");
                ui.horizontal(|ui| {
                    for f in FRAME_RATES {
                        ui.selectable_value(&mut self.draft.fps, f, format!("{f} fps"));
                    }
                });
                section_label(ui, "BITRATE (PICTURE QUALITY)");
                ui.spacing_mut().slider_width = 320.0;
                ui.add(egui::Slider::new(&mut self.draft.kbps, media::BITRATE_MIN..=media::BITRATE_MAX).step_by(500.0).suffix(" kbps").logarithmic(true));
                ui.label(
                    RichText::new(format!(
                        "Each viewer receives about {:.1} Mbps. Higher looks sharper in fast motion; lower is easier on slow connections.",
                        self.draft.kbps as f32 / 1000.0
                    ))
                    .size(11.5)
                    .color(c_muted()),
                );
                section_label(ui, "ENCODER");
                match &caps {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Checking this computer's video hardware…");
                        });
                    }
                    Some(c) if !c.gstreamer => {
                        ui.label(RichText::new("GStreamer isn't installed, so screen sharing can't start.").color(c_live()));
                    }
                    Some(c) => {
                        let auto_label = c.encoders.first().map(|e| format!("Automatic ({})", e.label())).unwrap_or("Automatic".into());
                        egui::ComboBox::from_id_salt("enc")
                            .width(420.0)
                            .selected_text(match media::EncoderKind::from_id(&self.draft.encoder) {
                                Some(k) if c.encoders.contains(&k) => k.label().to_string(),
                                _ => auto_label.clone(),
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.draft.encoder, "auto".to_string(), auto_label);
                                for e in &c.encoders {
                                    ui.selectable_value(&mut self.draft.encoder, e.id().to_string(), e.label());
                                }
                            });
                        if c.encoders.is_empty() {
                            ui.label(RichText::new("No working video encoder was found.").color(c_live()));
                        }
                    }
                }
                ui.add_space(4.0);
                let mut changed = ui.checkbox(&mut self.settings.share_sound, "Share my computer's sound too").changed();
                changed |= ui
                    .checkbox(&mut self.settings.remember_screen, "Remember which screen I pick (the picker won't appear next time)")
                    .changed();
                changed |= ui.checkbox(&mut self.settings.show_preview, "Show me a preview of my stream (uses a little more power)").changed();
                if changed {
                    if !self.settings.remember_screen {
                        self.settings.restore_token = None;
                    }
                    self.settings.save();
                }
                ui.add_space(8.0);
                if let Some(share) = &self.share {
                    let st = share.status.lock().unwrap().clone();
                    if let Some(info) = &st.info {
                        ui.label(
                            RichText::new(format!(
                                "Live now: {}×{} from a {}×{} screen · {} · sending {:.1} Mbps{}{}",
                                info.width,
                                info.height,
                                st.source.0,
                                st.source.1,
                                info.encoder,
                                st.kbps_out / 1000.0,
                                if info.audio { " · with sound" } else { "" },
                                if st.web_pictures { " · pictures for web viewers" } else { "" }
                            ))
                            .size(12.0)
                            .color(c_green()),
                        );
                        // Where the pictures go: screen -> encoder -> connection.
                        ui.label(
                            RichText::new(format!(
                                "Pictures per second: your screen gives {:.0} (asked for up to {}) · sent {:.0} · {} left out for a slow connection",
                                st.fps_captured, info.fps, st.fps_sent, st.skipped
                            ))
                            .size(12.0),
                        );
                        if st.skipped > 0 && st.fps_sent + 2.0 < st.fps_captured {
                            ui.label(
                                RichText::new("The connection can't carry this much: lower the bitrate (or the resolution) so every picture gets through.")
                                    .size(11.5)
                                    .color(c_accent()),
                            );
                        } else if st.fps_captured + 5.0 < info.fps as f32 {
                            ui.label(
                                RichText::new(
                                    "Your screen gives fewer pictures than asked. That's normal when little moves (screens only send a new picture when something changes), \
                                     and the most you can get is your monitor's refresh rate. With lots of motion and still low, the desktop's screen capture is the limit.",
                                )
                                .size(11.5)
                                .color(c_muted()),
                            );
                        }
                    }
                    if st.reused_screen {
                        ui.label(RichText::new("Sharing the screen you picked last time (remembered).").size(11.5).color(c_muted()));
                    }
                    if let Some(n) = &st.note {
                        ui.label(RichText::new(n).size(11.5).color(c_muted()));
                    }
                }
                ui.horizontal(|ui| {
                    if live {
                        if ui.add(accent_button("Apply changes").min_size(vec2(140.0, 32.0))).clicked() {
                            if let Some(s) = &self.share {
                                s.apply(self.draft.clone());
                            }
                            self.settings.quality = self.draft.clone();
                            self.settings.save();
                            self.show_golive = false;
                        }
                        if ui.add(colored_button("Stop sharing", c_live()).min_size(vec2(120.0, 32.0))).clicked() {
                            if let Some(s) = self.share.take() {
                                s.stop();
                            }
                            self.show_golive = false;
                        }
                    } else {
                        let ready = caps.as_ref().map_or(false, |c| c.gstreamer && !c.encoders.is_empty());
                        let can = ready && self.share.is_none() && self.my_call.is_some();
                        if ui.add_enabled(can, accent_button("Go Live").min_size(vec2(140.0, 34.0))).clicked() {
                            self.start_share(ctx);
                            self.show_golive = false;
                        }
                        let remembered = self.settings.remember_screen && self.settings.restore_token.is_some();
                        let note = if self.my_call.is_none() {
                            "Join a voice channel first, then share your screen."
                        } else if caps.is_none() {
                            "Getting ready…"
                        } else if remembered {
                            "Shares the screen you picked last time, without asking."
                        } else {
                            "Your desktop will ask which screen or window to share."
                        };
                        ui.label(RichText::new(note).size(11.5).color(c_muted()));
                        if remembered
                            && ui
                                .add_enabled(can, egui::Button::new("Go Live on a different screen…"))
                                .on_hover_text("Forget the remembered screen and open the picker now")
                                .clicked()
                        {
                            self.settings.restore_token = None;
                            self.settings.save();
                            crate::settings::log_line("screen share: remembered screen forgotten; showing the picker");
                            self.start_share(ctx);
                            self.show_golive = false;
                        }
                    }
                });
            });
        if !open {
            self.show_golive = false;
        }
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            if self.audio_test.is_some() {
                self.audio_test = None;
            }
            return;
        }
        let mut open = true;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(572.0);
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(130.0);
                        for (tab, label) in [
                            (SettingsTab::Account, "🔑 Account"),
                            (SettingsTab::Appearance, "🎨 Appearance"),
                            (SettingsTab::Audio, "🎤 Voice & audio"),
                            (SettingsTab::Soundboard, "🎵 Soundboard"),
                            (SettingsTab::Notifications, "🔔 Notifications"),
                            (SettingsTab::Streaming, "🖥 Streaming"),
                            (SettingsTab::Game, "🎮 Game mode"),
                            (SettingsTab::Updates, "⬆ Updates"),
                        ] {
                            if ui.add_sized([130.0, 28.0], egui::Button::new(label).selected(self.settings_tab == tab)).clicked() {
                                self.settings_tab = tab;
                            }
                        }
                        if ui.add_sized([130.0, 28.0], egui::Button::new("📷 Camera…")).on_hover_text("Try your camera, backgrounds and effects. Nobody sees it.").clicked() {
                            self.cam.window = true;
                            self.show_settings = false;
                        }
                        ui.add_space(12.0);
                        ui.label(RichText::new(format!("Hearth {}", env!("CARGO_PKG_VERSION"))).size(11.0).color(c_muted()));
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(412.0);
                        ui.set_min_height(380.0);
                        let tallest = (ctx.content_rect().height() - 90.0).clamp(200.0, 720.0);
                        egui::ScrollArea::vertical().id_salt(("settings", self.settings_tab as u8)).max_height(tallest).min_scrolled_height(tallest).show(ui, |ui| {
                            ui.set_width(400.0);
                            match self.settings_tab {
                                SettingsTab::Appearance => self.tab_appearance(ui),
                                SettingsTab::Account => self.tab_account(ui),
                                SettingsTab::Audio => self.tab_audio(ui, ctx),
                                SettingsTab::Soundboard => self.tab_soundboard(ui, ctx),
                                SettingsTab::Notifications => self.tab_notifications(ui),
                                SettingsTab::Streaming => self.tab_streaming(ui),
                                SettingsTab::Game => self.tab_game(ui),
                                SettingsTab::Updates => self.tab_updates(ui, ctx),
                            }
                        });
                    });
                });
            });
        if !open {
            self.show_settings = false;
            self.audio_test = None;
        }
    }

    fn tab_appearance(&mut self, ui: &mut Ui) {
        section_label(ui, "YOUR PROFILE");
        ui.horizontal(|ui| {
            let p = self.settings.profile.clone();
            self.avatar(ui, &p, 40.0, 0.0);
            ui.label(super::emoji::person_text(&p.name, 15.0).strong());
            if ui.button("Edit profile page…").clicked() {
                self.open_profile();
            }
        });
        ui.add_space(12.0);
        section_label(ui, "APP LOOK");
        self.skin_cards(ui);
        ui.add_space(12.0);
        section_label(ui, "WHAT OTHERS CHOSE");
        let mut changed = ui.checkbox(&mut self.settings.show_themes, "Show servers and conversations in their own look").changed();
        changed |= ui.checkbox(&mut self.settings.show_effects, "Moving backgrounds and effects").changed();
        ui.label(RichText::new("Effects rest while you're in another window. Turning them off saves a little power.").size(11.5).color(c_muted()));
        ui.add_space(12.0);
        section_label(ui, "SERVERS");
        if ui.checkbox(&mut self.settings.stay_connected, "Stay connected to all my servers").changed() {
            changed = true;
            if !self.settings.stay_connected {
                self.parked.retain(|_, a| a.keep_without_staying());
            }
        }
        ui.label(RichText::new("Going from one to another takes no time, and you hear about new messages on all of them.").size(11.5).color(c_muted()));
        if changed {
            self.settings.save();
        }
    }

    /// Change to another account, and start again with its things.
    fn change_account(&mut self, ctx: egui::Context, account: String) {
        if account == self.settings.account {
            self.toast("That's the number you're using.");
            return;
        }
        self.settings.switch_account(account);
        let me = std::env::var_os("APPIMAGE").map(PathBuf::from).map_or_else(std::env::current_exe, Ok);
        match me {
            Ok(p) => self.restart_into_update(&ctx, &p),
            Err(_) => self.toast("Account changed. Quit Hearth and open it again."),
        }
    }

    fn tab_account(&mut self, ui: &mut Ui) {
        section_label(ui, "ACCOUNT NUMBER");
        ui.label(
            RichText::new("This number says who you are: no email, no password. Use it on your phone or other computers to be the same person everywhere.")
                .size(12.0)
                .color(c_muted()),
        );
        ui.label(
            RichText::new(
                "On a server with a guest list, the number alone doesn't get you in: each new device also needs a device code. Make one on a device \
                 that's already in (open the server, press Devices, or Guests if you manage it), or ask the host for one.",
            )
            .size(12.0)
            .color(c_muted()),
        );
        let shown = if self.show_account {
            format_account_number(&self.settings.account)
        } else {
            format!("•••• •••• •••• {}", &self.settings.account[self.settings.account.len().saturating_sub(4)..])
        };
        Frame::new().fill(c_main()).corner_radius(corner(8)).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(shown).monospace().size(20.0));
        });
        ui.horizontal(|ui| {
            if ui.button(if self.show_account { "Hide" } else { "Show" }).clicked() {
                self.show_account = !self.show_account;
            }
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(self.settings.account.clone());
                self.toast("Account number copied. Keep it private.");
            }
        });
        ui.add_space(6.0);
        ui.label("Use a different account number");
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut self.account_input).hint_text("1234 5678 9012 3456").desired_width(240.0));
            let digits = clean_account_number(&self.account_input);
            if ui.add_enabled(digits.len() >= 8, egui::Button::new("Use it")).clicked() {
                self.account_input.clear();
                self.change_account(ui.ctx().clone(), digits);
            }
        });
        if ui.button("Create a new account number").clicked() {
            self.change_account(ui.ctx().clone(), new_account_number());
        }
        for old in self.settings.past_accounts.clone().iter().rev() {
            let end: String = old.chars().skip(old.chars().count().saturating_sub(4)).collect();
            if ui.button(format!("Back to the account ending in {end}")).clicked() {
                self.change_account(ui.ctx().clone(), old.clone());
            }
        }
        ui.label(
            RichText::new(
                "Your soundboard, emojis, private chats, profile and settings are kept on this computer with your account number; no server has any part in it. \
                 Another number has its own, and changing back brings these back. Hearth starts again when you change it, which ends a call.",
            )
            .size(11.5)
            .color(c_muted()),
        );
        ui.add_space(10.0);
        section_label(ui, "THIS DEVICE");
        ui.horizontal(|ui| {
            ui.label("Device name");
            if ui.add(TextEdit::singleline(&mut self.settings.device).char_limit(40).desired_width(220.0)).changed() {
                self.settings.save();
            }
        });
        ui.label(RichText::new("Shown to others next to your name, so they can tell your phone from your computer.").size(11.5).color(c_muted()));
    }

    fn tab_audio(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        section_label(ui, "MICROPHONE");
        let engine_level = self.call_client().as_ref().and_then(|c| {
            c.audio.lock().unwrap().as_ref().filter(|a| a.has_mic).map(|a| (a.level_db(), a.error.lock().unwrap().clone()))
        });
        ui.horizontal(|ui| {
            ui.label("Sensitivity");
            ui.spacing_mut().slider_width = 220.0;
            if ui.add(egui::Slider::new(&mut self.settings.gate_db, -80.0..=-10.0).suffix(" dB")).changed() {
                self.settings.save();
            }
        });
        let testing_mic = self.audio_test.as_ref().map_or(false, |t| t.kind == TestKind::Microphone);
        let level = if testing_mic { self.audio_test.as_ref().map(|t| t.level_db()) } else { engine_level.as_ref().map(|l| l.0) };
        match level {
            Some(db) => level_meter(ui, db, Some(self.settings.gate_db)),
            None => level_meter(ui, -100.0, Some(self.settings.gate_db)),
        }
        ui.label(RichText::new("Sound past the coloured line is sent; quieter sound (background noise) isn't.").size(11.5).color(c_muted()));
        if let Some((_, Some(e))) = &engine_level {
            ui.label(RichText::new(e).color(c_live()));
        }
        ui.horizontal(|ui| {
            let label = if testing_mic { "⏹ Stop test" } else { "🎤 Test microphone" };
            if ui.add(egui::Button::new(label).selected(testing_mic)).on_hover_text("Hear yourself through your speakers or headphones").clicked() {
                if testing_mic {
                    self.audio_test = None;
                } else {
                    *self.test_noise.lock().unwrap() = self.settings.noise;
                    match AudioTest::microphone(self.test_noise.clone(), ctx.clone()) {
                        Ok(t) => {
                            self.audio_test = Some(t);
                            self.audio_test_error = None;
                        }
                        Err(e) => self.audio_test_error = Some(e),
                    }
                }
            }
            if testing_mic {
                ui.label(RichText::new("Speak: you should hear yourself. Use headphones to avoid echo.").size(11.5).color(c_muted()));
            }
        });
        ui.add_space(10.0);
        section_label(ui, "NOISE SUPPRESSION");
        let mut n = self.settings.noise;
        ui.checkbox(&mut n.on, "Take out noise (fans, keyboard, traffic)");
        ui.add_enabled_ui(n.on, |ui| {
            ui.spacing_mut().slider_width = 190.0;
            egui::Grid::new("noise").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
                ui.label("How much");
                let mut p = n.amount * 100.0;
                if ui.add(egui::Slider::new(&mut p, 0.0..=100.0).fixed_decimals(0).suffix(" %")).changed() {
                    n.amount = p / 100.0;
                }
                ui.end_row();
                ui.label("Only send speech");
                let mut p = n.voice * 100.0;
                let show = |v: f64, _| if v < 0.5 { "Off".to_string() } else { format!("{v:.0} % sure") };
                if ui.add(egui::Slider::new(&mut p, 0.0..=95.0).custom_formatter(show)).changed() {
                    n.voice = p / 100.0;
                }
                ui.end_row();
            });
        });
        ui.label(
            RichText::new(
                "At 100 % only your voice is left; turn it down if you sound thin, or for singing and instruments. \"Only send speech\" also cuts sounds \
                 between your words: higher is stricter, and can swallow the start of a quiet word. Press Test microphone and move the sliders to hear it.",
            )
            .size(11.5)
            .color(c_muted()),
        );
        if n != self.settings.noise {
            self.settings.noise = n;
            *self.test_noise.lock().unwrap() = n;
            self.unsaved = Some(Instant::now());
        }
        ui.add_space(10.0);
        section_label(ui, "SPEAKERS / HEADPHONES");
        ui.horizontal(|ui| {
            ui.label("Output volume");
            let mut pct = self.settings.out_volume * 100.0;
            ui.spacing_mut().slider_width = 200.0;
            if ui.add(egui::Slider::new(&mut pct, 0.0..=200.0).suffix(" %")).changed() {
                self.settings.out_volume = pct / 100.0;
                self.settings.save();
            }
        });
        ui.horizontal(|ui| {
            let playing = self.audio_test.as_ref().map_or(false, |t| t.kind == TestKind::Speakers);
            if ui.add_enabled(!playing, egui::Button::new("🔊 Play test sound")).clicked() {
                match AudioTest::speakers(self.settings.out_volume) {
                    Ok(t) => {
                        self.audio_test = Some(t);
                        self.audio_test_error = None;
                    }
                    Err(e) => self.audio_test_error = Some(e),
                }
            }
            if playing {
                ui.label(RichText::new("You should hear three rising notes.").size(11.5).color(c_muted()));
            }
        });
        if let Some(e) = &self.audio_test_error {
            ui.label(RichText::new(e).color(c_live()));
        }
        if media::sound_needs_host() {
            ui.label(
                RichText::new("Sound goes through your system directly, because this app's sandbox can't reach the sound system.")
                    .size(11.0)
                    .color(c_muted()),
            );
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(if crate::opus::available() {
                "Voice is compressed with Opus (about 64 kbps per speaker). Change someone's volume by clicking their picture."
            } else {
                "Opus isn't installed: voice is sent uncompressed (fine on a home network)."
            })
            .size(11.5)
            .color(c_muted()),
        );
        self.cue_table(ui, ctx);
    }

    fn tab_notifications(&mut self, ui: &mut Ui) {
        section_label(ui, "TELL ME ABOUT");
        let name = self.settings.profile.name.clone();
        let mut changed = false;
        changed |= ui.radio_value(&mut self.settings.notify, NotifyMode::All, "Every new message").changed();
        changed |= ui.radio_value(&mut self.settings.notify, NotifyMode::Mentions, format!("Only when someone writes @{name}")).changed();
        changed |= ui.radio_value(&mut self.settings.notify, NotifyMode::Off, "Nothing").changed();
        ui.add_space(6.0);
        changed |= ui.checkbox(&mut self.settings.notify_sound, "Play a sound for messages in chats you don't have open").changed();
        if changed {
            self.settings.save();
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Desktop notifications appear when Hearth isn't the window you're using. Messages in the channel you're looking at don't notify.")
                .size(11.5)
                .color(c_muted()),
        );
        if ui.button("Try it").clicked() {
            self.play_cue(Cue::Message);
            desktop_notify("Hearth".into(), "This is what a new message looks like.".into());
        }
        ui.add_space(12.0);
        section_label(ui, "SOUNDS");
        self.cue_master(ui);
        if ui.button("Change each sound…").clicked() {
            self.settings_tab = SettingsTab::Audio;
            self.cues_open = true;
        }
        ui.add_space(12.0);
        section_label(ui, "WINDOW");
        let tray = crate::tray::available();
        if ui
            .add_enabled(tray, egui::Checkbox::new(&mut self.settings.close_to_tray, "Closing the window keeps Hearth running in the system tray"))
            .changed()
        {
            self.settings.save();
        }
        ui.label(
            RichText::new(if tray {
                "Calls, streams and file transfers carry on while hidden. Click the flame in the tray to bring Hearth back, or choose Quit Hearth there."
            } else {
                "This desktop has no system tray, so closing the window quits Hearth."
            })
            .size(11.5)
            .color(c_muted()),
        );
    }

    fn tab_streaming(&mut self, ui: &mut Ui) {
        section_label(ui, "SCREEN SHARING");
        let mut changed = ui.checkbox(&mut self.settings.share_sound, "Share my computer's sound with my screen").changed();
        changed |= ui.checkbox(&mut self.settings.remember_screen, "Remember which screen I pick").changed();
        changed |= ui.checkbox(&mut self.settings.show_preview, "Preview my own stream while live").changed();
        if changed {
            if !self.settings.remember_screen {
                self.settings.restore_token = None;
            }
            self.settings.save();
        }
        ui.add_space(8.0);
        match media::capabilities() {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking this computer's video hardware…");
                });
            }
            Some(c) => {
                if !c.gstreamer {
                    ui.label(RichText::new("GStreamer isn't installed: screen sharing and voice need it.").color(c_live()));
                }
                ui.label(format!(
                    "Encoders: {}",
                    if c.encoders.is_empty() { "none found".to_string() } else { c.encoders.iter().map(|e| e.label()).collect::<Vec<_>>().join("; ") }
                ));
                ui.label(format!("Decoders: {}", if c.decoders.is_empty() { "none found".to_string() } else { c.decoders.join(", ") }));
            }
        }
        ui.add_space(8.0);
        section_label(ui, "CHECK SCREEN SHARING");
        let running = self.screen_test.as_ref().map_or(false, |t| t.lock().unwrap().is_none());
        ui.horizontal(|ui| {
            if ui.add_enabled(!running, egui::Button::new("🖥 Test screen sharing")).clicked() {
                let cell = Arc::new(std::sync::Mutex::new(None));
                let (c2, ctx2, parent) = (cell.clone(), ui.ctx().clone(), self.parent_window());
                std::thread::spawn(move || {
                    *c2.lock().unwrap() = Some(media::test_screen_capture(parent));
                    ctx2.request_repaint();
                });
                self.screen_test = Some(cell);
            }
            if running {
                ui.spinner();
                ui.label(RichText::new("Pick a screen in the window your desktop opened (it may be behind this one).").size(11.5).color(c_accent()));
            }
        });
        if let Some(t) = &self.screen_test {
            match t.lock().unwrap().as_ref() {
                Some(Ok(m)) => {
                    ui.label(RichText::new(format!("✔ {m}")).color(c_green()));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("✖ {e}")).color(c_live()));
                }
                None => {}
            }
        }
        ui.label(
            RichText::new("Problems are also written to hearth_launcher.log in your settings folder.")
                .size(11.5)
                .color(c_muted()),
        );
    }

    /// Server settings for admins: name, file size, password and channels.
    pub(super) fn server_settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.server_draft.take() else { return };
        let Some(client) = self.client.clone() else { return };
        let (settings, channels, is_admin) = {
            let s = client.shared.lock().unwrap();
            (s.settings.clone(), s.channels.clone(), s.is_admin)
        };
        if !is_admin {
            return;
        }
        if draft.name.is_empty() && draft.max_upload_mb == 0 {
            draft.name = settings.name.clone();
            draft.max_upload_mb = settings.max_upload_mb;
        }
        let (mut open, mut customize) = (true, false);
        egui::Window::new("Server settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                if ui.add(accent_button("Customize look…").min_size(vec2(150.0, 32.0))).on_hover_text("Background, effects, colours and picture").clicked() {
                    customize = true;
                }
                ui.add_space(8.0);
                section_label(ui, "GENERAL");
                egui::Grid::new("srvset").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    ui.label("Server name");
                    ui.add(TextEdit::singleline(&mut draft.name).desired_width(f32::INFINITY));
                    ui.end_row();
                    ui.label("Largest file");
                    ui.add(egui::DragValue::new(&mut draft.max_upload_mb).range(1..=100_000).suffix(" MB"));
                    ui.end_row();
                    ui.label("Password");
                    ui.vertical(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut draft.password)
                                .password(true)
                                .hint_text(if settings.has_password { "set — type to change" } else { "none — type to set one" })
                                .desired_width(f32::INFINITY),
                        );
                        if settings.has_password {
                            ui.checkbox(&mut draft.clear_password, "Remove the password");
                        }
                    });
                    ui.end_row();
                    ui.label("Port");
                    ui.label(RichText::new(format!("{} — change it on the host computer's Home page", settings.port)).color(c_muted()));
                    ui.end_row();
                });
                if ui.add(accent_button("Save")).clicked() {
                    let password = if draft.clear_password {
                        Some(String::new())
                    } else if draft.password.is_empty() {
                        None
                    } else {
                        Some(draft.password.clone())
                    };
                    client.send(&C2S::UpdateServer { name: draft.name.clone(), max_upload_mb: draft.max_upload_mb, password });
                    draft.password.clear();
                    draft.clear_password = false;
                    self.toasts.push(Toast { text: "Server settings saved".into(), at: Instant::now() });
                }
                ui.add_space(12.0);
                for kind in [ChannelKind::Text, ChannelKind::Voice] {
                    section_label(ui, if kind == ChannelKind::Text { "TEXT CHANNELS" } else { "VOICE CHANNELS" });
                    for ch in channels.iter().filter(|c| c.kind == kind) {
                        ui.horizontal(|ui| {
                            ui.label(if kind == ChannelKind::Text { "#" } else { "🔊" });
                            let name = draft.renames.entry(ch.id).or_insert_with(|| ch.name.clone());
                            ui.add(TextEdit::singleline(name).desired_width(240.0));
                            if *name != ch.name && ui.small_button("Rename").clicked() {
                                client.send(&C2S::RenameChannel { id: ch.id, name: name.clone() });
                            }
                            if ui.small_button("🗑").on_hover_text("Delete channel").clicked() {
                                client.send(&C2S::DeleteChannel { id: ch.id });
                                draft.renames.remove(&ch.id);
                            }
                        });
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut draft.new_channel).hint_text("new channel name").desired_width(200.0));
                    ui.selectable_value(&mut draft.new_voice, false, "# Text");
                    ui.selectable_value(&mut draft.new_voice, true, "🔊 Voice");
                    if ui.add_enabled(!draft.new_channel.trim().is_empty(), egui::Button::new("Add")).clicked() {
                        let kind = if draft.new_voice { ChannelKind::Voice } else { ChannelKind::Text };
                        client.send(&C2S::CreateChannel { name: draft.new_channel.trim().to_string(), kind });
                        draft.new_channel.clear();
                    }
                });
            });
        if customize {
            self.open_customize();
        } else if open {
            self.server_draft = Some(draft);
        }
    }

    pub(super) fn image_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.image_viewer else { return };
        let Some(client) = &self.client else { return };
        let full = match client.shared.lock().unwrap().files.get(&id) {
            Some(FileState::Image { full, .. }) => Some(full.clone()),
            _ => None,
        };
        let Some(full) = full else {
            self.image_viewer = None;
            return;
        };
        let tex = self.fulls.entry(id).or_insert_with(|| ctx.load_texture(format!("full{id}"), full, TextureOptions::LINEAR)).clone();
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        egui::Area::new(egui::Id::unique("viewer")).order(egui::Order::Foreground).fixed_pos(egui::pos2(0.0, 0.0)).show(ctx, |ui| {
            let screen = ctx.content_rect();
            let resp = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(220));
            let ts = tex.resolution_vec2();
            let scale = ((screen.width() - 80.0) / ts.x).min((screen.height() - 80.0) / ts.y).min(1.0);
            let r = Rect::from_center_size(screen.center(), ts * scale);
            ui.painter().image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            ui.painter().text(screen.center_bottom() - vec2(0.0, 20.0), Align2::CENTER_CENTER, "Click anywhere or press Esc to close", FontId::proportional(12.0), c_muted());
            if resp.clicked() {
                close = true;
            }
        });
        if close {
            self.image_viewer = None;
        }
    }
}
