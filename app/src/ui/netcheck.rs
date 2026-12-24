//! The "Connection check" window: can I join that server, and could friends reach one here?
//! The checks themselves are in `crate::netcheck`.

use super::*;
use crate::netcheck::{self, From, Level, Outside, Step};
use crate::server::ServerConfig;
use egui::{Key, TextEdit};
use std::sync::atomic::{AtomicBool, Ordering};

/// A check that's running or done.
#[derive(Default)]
struct Findings {
    steps: std::sync::Mutex<Vec<Step>>,
    done: AtomicBool,
}

impl Findings {
    /// Run a check in the background. One that was replaced meanwhile goes unseen.
    fn run(ctx: &egui::Context, check: impl FnOnce(&(dyn Fn(Step) + Sync)) + Send + 'static) -> Arc<Findings> {
        let (f, ctx) = (Arc::new(Findings::default()), ctx.clone());
        let f2 = f.clone();
        std::thread::spawn(move || {
            check(&|s| {
                f2.steps.lock().unwrap().push(s);
                ctx.request_repaint();
            });
            f2.done.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        });
        f
    }
}

pub(super) struct CheckWin {
    host: bool,
    text: String,
    /// What a click on "Check" couldn't use.
    text_error: bool,
    joined: Option<Arc<Findings>>,
    hosted: Option<Arc<Findings>>,
    /// One of this computer's servers, by its folder. None: one that's still to be made.
    server: Option<PathBuf>,
    port: u16,
    outside: Option<Outside>,
    address: String,
}

fn small(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(12.0).color(c_muted()));
}

fn look_of(l: Level) -> (&'static str, Color32) {
    match l {
        Level::Good => ("✔", C_GREEN),
        Level::Note => ("•", c_muted()),
        Level::Warn => ("⚠", c_accent()),
        Level::Bad => ("✖", C_LIVE),
    }
}

/// Text beside a sign, wrapped under itself.
fn beside(ui: &mut Ui, sign: &str, color: Color32, size: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.add_sized(vec2(20.0, size + 4.0), egui::Label::new(RichText::new(sign).size(size).color(color)));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            add(ui);
        });
    });
}

fn show_step(ui: &mut Ui, s: &Step, copied: &mut bool) {
    let (sign, color) = look_of(s.level);
    let size = if s.last { 15.5 } else { 13.5 };
    let mut body = |ui: &mut Ui| {
        beside(ui, sign, color, size, |ui| {
            ui.label(RichText::new(&s.title).size(size).strong());
            if !s.detail.is_empty() {
                small(ui, s.detail.clone());
            }
            if let Some(fix) = &s.fix {
                ui.add_space(2.0);
                Frame::new().fill(c_input()).corner_radius(CornerRadius::same(6)).inner_margin(Margin::same(8)).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(fix).monospace().size(11.5)).wrap());
                    if ui.small_button("Copy command").clicked() {
                        ui.ctx().copy_text(fix.clone());
                        *copied = true;
                    }
                });
            }
        });
    };
    if s.last {
        ui.add_space(4.0);
        Frame::new().fill(c_main()).stroke(Stroke::new(1.5, color)).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
    } else {
        body(ui);
    }
    ui.add_space(4.0);
}

/// Everything found so far. True when something was copied.
fn show_findings(ui: &mut Ui, f: &Findings) -> bool {
    let steps = f.steps.lock().unwrap().clone();
    let done = f.done.load(Ordering::Relaxed);
    let mut copied = false;
    ui.add_space(8.0);
    for s in &steps {
        show_step(ui, s, &mut copied);
    }
    if !done {
        ui.horizontal(|ui| {
            ui.spinner();
            small(ui, "Checking…");
        });
    } else if ui.button("Copy the results").on_hover_text("To send to whoever helps you. Internet addresses are left out.").clicked() {
        ui.ctx().copy_text(netcheck::as_text(&steps));
        copied = true;
    }
    copied
}

impl HearthApp {
    /// Open the connection check for joining, right away with this code or address if there's one.
    pub(super) fn check_joining(&mut self, ctx: &egui::Context, text: &str) {
        let w = self.open_check(false);
        w.text = text.trim().to_string();
        if !text.trim().is_empty() {
            self.start_join_check(ctx);
        }
    }

    /// Open it for hosting: for the server with this folder, or one that's still to be made.
    pub(super) fn check_hosting(&mut self, server: Option<PathBuf>, port: Option<u16>) {
        let port = port.or_else(|| server.is_none().then(|| self.next_port()));
        let w = self.open_check(true);
        if w.server != server || port.is_some_and(|p| p != w.port) {
            (w.hosted, w.outside) = (None, None);
        }
        w.server = server;
        w.port = port.unwrap_or(w.port);
    }

    /// The first port from the usual one on that nothing uses.
    fn next_port(&self) -> u16 {
        (DEFAULT_PORT..DEFAULT_PORT + 50).find(|p| !self.settings.hosted.iter().any(|h| h.port == *p) && netcheck::free_port(*p)).unwrap_or(DEFAULT_PORT)
    }

    fn open_check(&mut self, host: bool) -> &mut CheckWin {
        let w = self.check.get_or_insert_with(|| CheckWin {
            host,
            text: String::new(),
            text_error: false,
            joined: None,
            hosted: None,
            server: None,
            port: DEFAULT_PORT,
            outside: None,
            address: String::new(),
        });
        w.host = host;
        w
    }

    /// Before Hearth quits: close a port that a test opened.
    pub(super) fn end_check(&mut self) {
        if let Some(o) = self.check.take().and_then(|w| w.outside) {
            o.finish();
        }
    }

    fn start_join_check(&mut self, ctx: &egui::Context) {
        let Some(w) = &mut self.check else { return };
        let doors = &self.settings.doors;
        let target = netcheck::target(&w.text, |a| doors.get(a).cloned());
        w.text_error = target.is_none();
        w.joined = target.map(|(addr, door)| Findings::run(ctx, move |say| netcheck::check_join(&addr, door.as_ref(), say)));
    }

    pub(super) fn check_window(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.check.take() else { return };
        let mut open = true;
        let (mut check_join, mut copied) = (false, false);
        let room = ctx.content_rect();
        egui::Window::new("Connection check")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .default_height(room.height() - 60.0)
            .show(ctx, |ui| {
                let width = (room.width() - 60.0).min(620.0);
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut w.host, false, RichText::new("Join a server").size(15.0));
                    ui.selectable_value(&mut w.host, true, RichText::new("Host a server").size(15.0));
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt(("check", w.host)).max_height(room.height() - 150.0).show(ui, |ui| {
                    ui.set_width(width - 10.0);
                    Frame::new().inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                        if w.host {
                            copied |= self.check_host_tab(ui, ctx, &mut w);
                        } else {
                            copied |= self.check_join_tab(ui, &mut w, &mut check_join);
                        }
                    });
                });
            });
        if copied {
            self.toast("Copied");
        }
        if open {
            self.check = Some(w);
            if check_join {
                self.start_join_check(ctx);
            }
        }
    }

    fn check_join_tab(&self, ui: &mut Ui, w: &mut CheckWin, go: &mut bool) -> bool {
        ui.label("Finds out whether you can reach a server from the network you're on, and what's in the way if not.");
        small(ui, "It doesn't join, and a code stays unused.");
        ui.add_space(6.0);
        let running = w.joined.as_ref().is_some_and(|f| !f.done.load(Ordering::Relaxed));
        ui.horizontal(|ui| {
            let r = ui.add(TextEdit::singleline(&mut w.text).hint_text("server code or address").desired_width(ui.available_width() - 190.0));
            if r.changed() {
                w.text_error = false;
            }
            *go |= !running && r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            *go |= ui.add_enabled(!running && !w.text.trim().is_empty(), accent_button("Check")).clicked();
            if !self.settings.saved.is_empty() {
                ui.menu_button("My servers", |ui| {
                    for s in &self.settings.saved {
                        if ui.button(&s.label).on_hover_text(&s.addr).clicked() {
                            w.text = s.addr.clone();
                            *go = true;
                            ui.close();
                        }
                    }
                });
            }
        });
        if w.text_error {
            ui.label(RichText::new("✖ That isn't a whole server code or an address. Copy all of what your friend sent.").color(C_LIVE).size(12.5));
        }
        match &w.joined {
            Some(f) => show_findings(ui, f),
            None => {
                ui.add_space(6.0);
                small(ui, "No code yet? Ask the host for one. Going out to a server works from almost every home; it's mostly school, work and hotel networks that block it.");
                false
            }
        }
    }

    fn check_host_tab(&mut self, ui: &mut Ui, ctx: &egui::Context, w: &mut CheckWin) -> bool {
        ui.label("Finds out whether friends could reach a server on this computer without Tailscale.");
        small(ui, "Only this computer and your router are asked. If your router can open ports by itself, one is opened for a moment, with nothing behind it.");
        ui.add_space(6.0);
        let running = w.hosted.as_ref().is_some_and(|f| !f.done.load(Ordering::Relaxed));
        let testing = w.outside.as_ref().is_some_and(|o| o.view.lock().unwrap().over.is_none());
        let mine = w.server.as_ref().and_then(|d| self.settings.hosted.iter().find(|h| h.data_dir == *d)).cloned();
        if let Some(h) = &mine {
            w.port = h.port;
        }
        let mut go = false;
        ui.add_enabled_ui(!testing && !running, |ui| {
            ui.horizontal(|ui| {
                let was = (w.server.clone(), w.port);
                egui::ComboBox::from_id_salt("check-server").width(220.0).selected_text(mine.as_ref().map_or("A new server", |h| h.name.as_str())).show_ui(ui, |ui| {
                    for h in &self.settings.hosted {
                        ui.selectable_value(&mut w.server, Some(h.data_dir.clone()), format!("{} (port {})", h.name, h.port));
                    }
                    ui.selectable_value(&mut w.server, None, "A new server");
                });
                ui.label("Port");
                ui.add_enabled(mine.is_none(), egui::DragValue::new(&mut w.port).range(1024..=65535));
                if was != (w.server.clone(), w.port) {
                    if w.server.is_none() && was.0.is_some() {
                        w.port = self.next_port();
                    }
                    (w.hosted, w.outside) = (None, None);
                }
                go = ui.add(accent_button("Check")).clicked();
            });
        });
        let port = w.port;
        if go {
            let mine = mine.clone();
            w.hosted = Some(Findings::run(ctx, move |say| {
                let status = mine.and_then(|h| crate::hosting::status(&h));
                netcheck::check_host(port, status.as_ref(), say);
            }));
        }
        let mut copied = false;
        if let Some(f) = w.hosted.clone() {
            copied |= show_findings(ui, &f);
        }
        ui.add_space(10.0);
        ui.separator();
        copied | self.outside_part(ui, ctx, w, mine, running)
    }

    /// The test with a phone on mobile data.
    fn outside_part(&mut self, ui: &mut Ui, ctx: &egui::Context, w: &mut CheckWin, mine: Option<ServerConfig>, checking: bool) -> bool {
        ui.label(RichText::new("Test it from outside").size(16.0).strong());
        let view = w.outside.as_ref().map(|o| o.view.lock().unwrap().clone());
        let running = view.as_ref().is_some_and(|v| v.over.is_none());
        let mut copied = false;
        if !running {
            small(
                ui,
                "The only sure way to know. Hearth opens the port for up to 5 minutes and shows a link for your phone (on mobile data) or a friend. Only that link gets an answer. Afterwards the port is closed again.",
            );
        }
        if let Some(v) = &view {
            ui.add_space(6.0);
            let line = |ui: &mut Ui, level: Level, title: &str, detail: &str, last: bool| {
                let s = Step { level, title: title.into(), detail: detail.into(), fix: None, last };
                show_step(ui, &s, &mut false);
            };
            for n in &v.notes {
                line(ui, Level::Warn, n, "", false);
            }
            match (&v.over, v.seen) {
                (_, Some(From::Outside)) => line(ui, Level::Good, "It works", "Someone outside your home got through to this computer. Friends can reach a server here without Tailscale.", true),
                (Some(Err(e)), _) => line(ui, Level::Bad, "The test couldn't start", e, true),
                (Some(Ok(())), Some(From::Router)) => {
                    line(ui, Level::Good, "Someone got through your router", "It hides where they came from. If Wi-Fi was off on the phone, it works.", true)
                }
                (Some(Ok(())), _) => line(
                    ui,
                    Level::Warn,
                    "Nobody got through from outside",
                    "If the page stayed empty on a phone with Wi-Fi and VPN off, the port is closed somewhere on the way: at your router, or at your provider. Your provider can tell you whether it allows incoming connections.",
                    true,
                ),
                (None, seen) => {
                    match &v.link {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                small(ui, "Opening the way…");
                            });
                        }
                        Some(link) => {
                            ui.horizontal_top(|ui| {
                                qr_code(ui, link, 170.0);
                                ui.add_space(10.0);
                                ui.vertical(|ui| {
                                    ui.label("1. On your phone, turn Wi-Fi off, and any VPN or Tailscale.");
                                    ui.label("2. Scan this with the camera, or type the link:");
                                    ui.add(egui::Label::new(RichText::new(link).monospace().size(12.0)).wrap());
                                    if ui.small_button("Copy link").on_hover_text("It has your home's internet address in it: only send it to someone you trust").clicked() {
                                        ctx.copy_text(link.clone());
                                        copied = true;
                                    }
                                    ui.add_space(6.0);
                                    let left = v.ends.map_or(0, |e| e.saturating_duration_since(Instant::now()).as_secs());
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        small(ui, format!("Waiting for your phone… {}:{:02}", left / 60, left % 60));
                                    });
                                    match seen {
                                        Some(From::Home) => {
                                            ui.label(RichText::new("⚠ Someone opened it from your home network. Turn Wi-Fi off on the phone, then load the page again.").color(c_accent()).size(12.5));
                                        }
                                        Some(From::Router) => {
                                            ui.label(RichText::new("⚠ Someone got through, but your router hides from where. If Wi-Fi was off on the phone, it works.").color(c_accent()).size(12.5));
                                        }
                                        _ => {}
                                    }
                                });
                            });
                            ctx.request_repaint_after(Duration::from_millis(500));
                        }
                    }
                }
            }
        }
        ui.add_space(6.0);
        if running {
            if ui.button("Stop the test").clicked() {
                if let Some(o) = &w.outside {
                    o.stop();
                }
            }
            return copied;
        }
        if view.as_ref().is_some_and(|v| v.needs_address) {
            ui.horizontal(|ui| {
                ui.label("Your home's internet address");
                ui.add(TextEdit::singleline(&mut w.address).hint_text("e.g. 203.0.113.7").desired_width(200.0));
            });
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            let again = if view.is_some() { "Test again" } else { "Start the test" };
            if ui.add_enabled(!checking, accent_button(again)).clicked() {
                let server = mine.and_then(|h| Some((crate::hosting::status(&h)?, h.data_dir)));
                let ctx = ctx.clone();
                w.outside = Some(Outside::start(w.port, server, Some(w.address.clone()), move || ctx.request_repaint()));
            }
        });
        copied
    }
}
