//! Finding, downloading and starting new versions: a bar across the top of the window when one
//! is ready, and Settings → Updates.

use super::*;
use crate::update::{self, UpdateInfo};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// First look this long after start, then this often.
const FIRST_CHECK: Duration = Duration::from_secs(15);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone)]
pub(super) enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    /// Newer version out; `installable`: Hearth can put it in place itself.
    Available { info: UpdateInfo, installable: bool },
    Downloading { info: UpdateInfo, got: Arc<AtomicU64> },
    /// Downloaded and in place: restarting starts it.
    Ready { info: UpdateInfo, path: PathBuf },
    Failed(String),
}

impl HearthApp {
    /// Look for a newer version in the background; with `install`, also download it.
    pub(super) fn check_for_update(&mut self, ctx: &egui::Context, install: bool) {
        let st = self.update.clone();
        if matches!(*st.lock().unwrap(), UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready { .. }) {
            return;
        }
        *st.lock().unwrap() = UpdateState::Checking;
        self.update_checked = Some(Instant::now());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let next = match update::check() {
                Ok(None) => UpdateState::UpToDate,
                Ok(Some(info)) => match update::replaceable_appimage() {
                    Some(path) if install => {
                        *st.lock().unwrap() = UpdateState::Downloading { info: info.clone(), got: Arc::new(AtomicU64::new(0)) };
                        ctx.request_repaint();
                        download(&st, &ctx, info, path);
                        return;
                    }
                    p => UpdateState::Available { info, installable: p.is_some() },
                },
                Err(e) => UpdateState::Failed(e),
            };
            *st.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    fn start_download(&mut self, ctx: &egui::Context, info: UpdateInfo) {
        let Some(path) = update::replaceable_appimage() else { return };
        let st = self.update.clone();
        *st.lock().unwrap() = UpdateState::Downloading { info: info.clone(), got: Arc::new(AtomicU64::new(0)) };
        let ctx = ctx.clone();
        std::thread::spawn(move || download(&st, &ctx, info, path));
    }

    /// Quit and start the new version.
    pub(super) fn restart_into_update(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        crate::settings::log_line(&format!("restarting into {}", path.display()));
        match update::relaunch(path) {
            Ok(()) => {
                self.settings.save();
                crate::tray::quit();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.toast(e),
        }
    }

    /// Automatic checks (on by default).
    pub(super) fn update_upkeep(&mut self, ctx: &egui::Context) {
        // Tests point HEARTH_UPDATE_URL at a local copy and check at once.
        let test = std::env::var_os("HEARTH_UPDATE_URL").is_some();
        if (self.screenshot.is_some() && !test) || !self.settings.auto_update {
            return;
        }
        let due = match self.update_checked {
            None => self.started.elapsed() >= if test { Duration::from_secs(1) } else { FIRST_CHECK },
            Some(t) => t.elapsed() >= CHECK_EVERY,
        };
        if due {
            self.check_for_update(ctx, true);
        }
        ctx.request_repaint_after(Duration::from_secs(30));
    }

    /// The bar across the top of the window when a new version is ready (or out).
    pub(super) fn update_bar(&mut self, ui: &mut Ui) {
        if self.update_dismissed {
            return;
        }
        let state = self.update.lock().unwrap().clone();
        let (text, action) = match &state {
            UpdateState::Ready { info, path } => (format!("Hearth {} is ready.", info.version), Some((true, path.clone()))),
            UpdateState::Available { info, installable: false } => (format!("Hearth {} is out.", info.version), None),
            _ => return,
        };
        let ctx = ui.ctx().clone();
        egui::Panel::top("update-bar")
            .exact_size(40.0)
            .frame(Frame::new().fill(C_ACCENT_DARK).inner_margin(Margin::symmetric(14, 6)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new("⬆").size(16.0).color(Color32::WHITE));
                    ui.label(RichText::new(&text).strong().color(Color32::WHITE));
                    match &action {
                        Some((_, path)) => {
                            let busy = self.my_call.is_some() || self.share.is_some();
                            ui.label(
                                RichText::new(if busy { "Restarting leaves the call." } else { "It starts the next time Hearth opens, or now:" })
                                    .color(Color32::from_white_alpha(200))
                                    .size(12.5),
                            );
                            if ui.add(egui::Button::new(RichText::new("Restart now").strong()).fill(C_ACCENT)).clicked() {
                                let p = path.clone();
                                self.restart_into_update(&ctx, &p);
                            }
                        }
                        None => {
                            ui.label(RichText::new("This copy can't update itself (its folder can't be written).").color(Color32::from_white_alpha(200)).size(12.5));
                            if ui.add(egui::Button::new("Download page").fill(C_ACCENT)).clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab(update::releases_page()));
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("Later").color(Color32::WHITE)).frame(false)).clicked() {
                            self.update_dismissed = true;
                        }
                    });
                });
            });
    }

    /// Settings → Updates.
    pub(super) fn tab_updates(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        section_label(ui, "VERSION");
        ui.label(RichText::new(format!("Hearth {}", update::current())).size(18.0).strong());
        let installable = update::replaceable_appimage().is_some();
        if !installable {
            ui.label(
                RichText::new("This copy isn't an AppImage Hearth can replace, so new versions are only announced.")
                    .color(C_MUTED)
                    .size(12.0),
            );
        }
        ui.add_space(10.0);
        section_label(ui, "UPDATES");
        if ui.checkbox(&mut self.settings.auto_update, "Check for updates and download them automatically").changed() {
            self.settings.save();
        }
        ui.add_space(8.0);
        let state = self.update.lock().unwrap().clone();
        match &state {
            UpdateState::Idle => {}
            UpdateState::Checking => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking…");
                });
            }
            UpdateState::UpToDate => {
                ui.label(RichText::new("✔ You have the newest version.").color(C_GREEN));
            }
            UpdateState::Failed(e) => {
                ui.label(RichText::new(format!("✖ {e}")).color(C_LIVE));
            }
            UpdateState::Available { info, installable } => {
                ui.label(RichText::new(format!("Hearth {} is out.", info.version)).color(C_ACCENT).strong());
                if *installable {
                    if ui.add(accent_button(format!("⬇ Download and install ({})", crate::client::human_size(info.size)))).clicked() {
                        self.start_download(ctx, info.clone());
                    }
                } else if ui.button("Open the download page").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab(update::releases_page()));
                }
            }
            UpdateState::Downloading { info, got } => {
                let done = got.load(Ordering::Relaxed);
                let frac = if info.size > 0 { done as f32 / info.size as f32 } else { 0.0 };
                ui.add(
                    egui::ProgressBar::new(frac.min(1.0))
                        .desired_width(380.0)
                        .text(format!("Downloading Hearth {} · {} of {}", info.version, crate::client::human_size(done), crate::client::human_size(info.size))),
                );
                ctx.request_repaint_after(Duration::from_millis(150));
            }
            UpdateState::Ready { info, path } => {
                ui.label(RichText::new(format!("✔ Hearth {} is downloaded and ready.", info.version)).color(C_GREEN).strong());
                if ui.add(accent_button("Restart now")).clicked() {
                    let p = path.clone();
                    self.restart_into_update(ctx, &p);
                }
            }
        }
        ui.add_space(8.0);
        let busy = matches!(state, UpdateState::Checking | UpdateState::Downloading { .. });
        if !matches!(state, UpdateState::Ready { .. }) && ui.add_enabled(!busy, egui::Button::new("Check now")).clicked() {
            self.check_for_update(ctx, false);
        }
    }
}

fn download(st: &Arc<Mutex<UpdateState>>, ctx: &egui::Context, info: UpdateInfo, path: PathBuf) {
    let got = match &*st.lock().unwrap() {
        UpdateState::Downloading { got, .. } => got.clone(),
        _ => Arc::new(AtomicU64::new(0)),
    };
    // Repaint while it downloads, for the progress bar.
    let (c2, done) = (ctx.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let d2 = done.clone();
    std::thread::spawn(move || {
        while !d2.load(Ordering::Relaxed) {
            c2.request_repaint();
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    let next = match update::install(&info, &path, got) {
        Ok(()) => UpdateState::Ready { info, path },
        Err(e) => UpdateState::Failed(e),
    };
    done.store(true, Ordering::Relaxed);
    *st.lock().unwrap() = next;
    ctx.request_repaint();
}
