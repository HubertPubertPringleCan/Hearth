//! The soundboard: your own sounds (added in Settings → Soundboard), played into a call from the
//! 🎵 button next to mute. Sounds are copied into Hearth's settings folder, decoded once to the
//! call's format and mixed into what your microphone sends, so everyone in the call hears them.

use super::*;
use crate::settings::SoundClip;
use std::sync::Mutex;

/// Biggest sound file accepted.
const SOUND_MAX_BYTES: u64 = 20 * 1024 * 1024;

pub(super) enum SoundLoad {
    Loading,
    Ready(Arc<Vec<i16>>),
    Failed(String),
}

pub(super) fn sounds_dir() -> PathBuf {
    crate::settings::config_dir().join("sounds")
}

fn clip_path(c: &SoundClip) -> PathBuf {
    sounds_dir().join(&c.file)
}

impl HearthApp {
    /// The decoded sound, starting the decode in the background the first time.
    pub(super) fn sound(&mut self, ctx: &egui::Context, clip: &SoundClip) -> Arc<Mutex<SoundLoad>> {
        if let Some(s) = self.sounds.get(&clip.file) {
            return s.clone();
        }
        let cell = Arc::new(Mutex::new(SoundLoad::Loading));
        let (c2, path, ctx2) = (cell.clone(), clip_path(clip), ctx.clone());
        std::thread::spawn(move || {
            let r = media::decode_sound(&path);
            *c2.lock().unwrap() = match r {
                Ok(pcm) => SoundLoad::Ready(Arc::new(pcm)),
                Err(e) => SoundLoad::Failed(e),
            };
            ctx2.request_repaint();
        });
        self.sounds.insert(clip.file.clone(), cell.clone());
        cell
    }

    /// Decode every sound in the background (one at a time), so the first press plays at once.
    pub(super) fn preload_sounds(&mut self, ctx: &egui::Context) {
        let mut todo = Vec::new();
        for clip in &self.settings.sounds {
            if !self.sounds.contains_key(&clip.file) {
                let cell = Arc::new(Mutex::new(SoundLoad::Loading));
                self.sounds.insert(clip.file.clone(), cell.clone());
                todo.push((cell, clip_path(clip)));
            }
        }
        if todo.is_empty() {
            return;
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (cell, path) in todo {
                *cell.lock().unwrap() = match media::decode_sound(&path) {
                    Ok(pcm) => SoundLoad::Ready(Arc::new(pcm)),
                    Err(e) => SoundLoad::Failed(e),
                };
            }
            ctx.request_repaint();
        });
    }

    /// Copy picked sound files into Hearth's sounds folder and list them.
    pub(super) fn add_sounds(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let dir = sounds_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.toast(format!("Couldn't make the sounds folder: {e}"));
            return;
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        for (i, f) in files.into_iter().enumerate() {
            let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            let shown = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if size > SOUND_MAX_BYTES {
                self.toast(format!("\"{shown}\" is too big for the soundboard (up to 20 MB)."));
                continue;
            }
            // A plain file name: sound pipelines can't take spaces or quotes.
            let ext: String = f
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(5)
                .collect();
            let file = format!("sound-{stamp}-{i}.{}", if ext.is_empty() { "audio" } else { &ext });
            if let Err(e) = std::fs::copy(&f, dir.join(&file)) {
                self.toast(format!("Couldn't add \"{shown}\": {e}"));
                continue;
            }
            let name: String = f.file_stem().map(|s| s.to_string_lossy().replace(['_', '-'], " ")).unwrap_or_else(|| "Sound".into()).chars().take(32).collect();
            let clip = SoundClip { name: name.trim().to_string(), file };
            self.sound(ctx, &clip);
            self.new_sounds.push((clip.file.clone(), shown));
            self.settings.sounds.push(clip);
        }
        self.settings.save();
    }

    fn remove_sound(&mut self, index: usize) {
        if index < self.settings.sounds.len() {
            let c = self.settings.sounds.remove(index);
            let _ = std::fs::remove_file(clip_path(&c));
            self.sounds.remove(&c.file);
            self.settings.save();
        }
    }

    fn stop_preview(&mut self) {
        if let Some((mut c, _)) = self.sound_preview.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// Play a sound into the call you're in.
    pub(super) fn play_board_sound(&mut self, ctx: &egui::Context, clip: &SoundClip) {
        let Some(client) = self.client.clone() else { return };
        let cell = self.sound(ctx, clip);
        let state = cell.lock().unwrap();
        match &*state {
            SoundLoad::Ready(pcm) => {
                let played = client.audio.lock().unwrap().as_ref().map_or(false, |a| a.play_sound(pcm));
                if !played {
                    drop(state);
                    self.toast("The soundboard needs your microphone to be working in the call.");
                }
            }
            SoundLoad::Loading => {
                // Plays as soon as it's ready.
                drop(state);
                self.pending_sound = Some(clip.clone());
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            SoundLoad::Failed(e) => {
                let e = e.clone();
                drop(state);
                self.toast(format!("\"{}\" can't be played: {e}", clip.name));
            }
        }
    }

    /// Settings → Soundboard.
    pub(super) fn tab_soundboard(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        section_label(ui, "SOUNDBOARD");
        ui.label(
            RichText::new("Sounds you can play into a call with the 🎵 button next to mute. Everyone in the call hears them. MP3, WAV, OGG, Opus, FLAC and M4A work, up to 30 seconds each.")
                .color(C_MUTED)
                .size(12.5),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let busy = self.picking_sounds.is_some();
            if ui.add_enabled(!busy, accent_button("➕ Add sounds…")).clicked() {
                let (tx, rx) = std::sync::mpsc::channel();
                let (c2, parent) = (ctx.clone(), self.parent_window());
                std::thread::spawn(move || {
                    let _ = tx.send(crate::client::pick_files("Add sounds to the soundboard", parent, crate::client::Pick::Audio));
                    c2.request_repaint();
                });
                self.picking_sounds = Some(rx);
            }
            if busy {
                ui.spinner();
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Volume");
            let mut pct = self.settings.sound_volume * 100.0;
            if ui.add(egui::Slider::new(&mut pct, 0.0..=200.0).suffix(" %").max_decimals(0)).changed() {
                self.settings.sound_volume = pct / 100.0;
            }
            if ui.ctx().input(|i| i.pointer.any_released()) {
                self.settings.save();
            }
        });
        ui.add_space(8.0);
        if self.settings.sounds.is_empty() {
            ui.label(RichText::new("No sounds yet.").color(C_MUTED));
            return;
        }
        let preview_done = self.sound_preview.as_mut().map_or(false, |(c, _)| matches!(c.try_wait(), Ok(Some(_))));
        if preview_done {
            self.sound_preview = None;
        }
        let playing = self.sound_preview.as_ref().map(|(_, f)| f.clone());
        let mut remove = None;
        let mut preview = None;
        let mut renamed = false;
        let clips = self.settings.sounds.clone();
        egui::ScrollArea::vertical().max_height(250.0).auto_shrink([false, true]).show(ui, |ui| {
            for (i, clip) in clips.iter().enumerate() {
                let load = self.sound(ctx, clip);
                ui.horizontal(|ui| {
                    let is_playing = playing.as_deref() == Some(clip.file.as_str());
                    if ui.button(if is_playing { "⏹" } else { "▶" }).on_hover_text("Listen (only you hear it)").clicked() {
                        preview = Some((clip.file.clone(), is_playing));
                    }
                    let mut name = clip.name.clone();
                    if ui.add(egui::TextEdit::singleline(&mut name).desired_width(190.0).char_limit(32)).changed() {
                        self.settings.sounds[i].name = name;
                        renamed = true;
                    }
                    match &*load.lock().unwrap() {
                        SoundLoad::Loading => {
                            ui.spinner();
                        }
                        SoundLoad::Ready(pcm) => {
                            ui.label(RichText::new(format!("{:.1} s", pcm.len() as f32 / 48_000.0)).color(C_MUTED).size(12.0));
                        }
                        SoundLoad::Failed(e) => {
                            ui.label(RichText::new("✖ can't play").color(C_LIVE).size(12.0)).on_hover_text(e);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("🗑").on_hover_text("Remove this sound").clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
        });
        if renamed {
            self.settings.save();
        }
        if let Some((file, stop)) = preview {
            self.stop_preview();
            if !stop {
                match media::preview_sound(&sounds_dir().join(&file), self.settings.sound_volume) {
                    Ok(c) => self.sound_preview = Some((c, file)),
                    Err(e) => self.toast(format!("Couldn't play it: {e}")),
                }
            }
        }
        if let Some(i) = remove {
            self.stop_preview();
            self.remove_sound(i);
        }
    }

    /// The 🎵 button in a call and its small menu of sounds (`labelled`: with the word too).
    pub(super) fn soundboard_button(&mut self, ui: &mut Ui, ctx: &egui::Context, labelled: bool) {
        let left = self.client.as_ref().and_then(|c| c.audio.lock().unwrap().as_ref().map(|a| a.sound_left())).unwrap_or(0.0);
        let button = if labelled { egui::Button::new("🎵 Soundboard") } else { egui::Button::new(RichText::new("🎵").size(16.0)) };
        let resp = ui.add(button.selected(left > 0.0)).on_hover_text("Soundboard: play a sound into the call");
        if left > 0.0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let mut play = None;
        let mut stop = false;
        let mut manage = false;
        if resp.clicked() {
            self.board_open = if self.board_open == Some(labelled) { None } else { Some(labelled) };
        }
        if self.board_open == Some(labelled) {
            let area = egui::Area::new(egui::Id::new(("soundboard-menu", labelled)))
                .order(egui::Order::Foreground)
                .pivot(Align2::LEFT_BOTTOM)
                .fixed_pos(resp.rect.left_top() - vec2(0.0, 6.0))
                .constrain(true)
                .show(ctx, |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_width(258.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Soundboard").strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("⚙").on_hover_text("Add or change sounds").clicked() {
                                    manage = true;
                                }
                                if left > 0.0 && ui.small_button("⏹ Stop").clicked() {
                                    stop = true;
                                }
                            });
                        });
                        ui.add_space(4.0);
                        if self.settings.sounds.is_empty() {
                            ui.label(RichText::new("No sounds yet.").color(C_MUTED));
                            if ui.add(accent_button("➕ Add sounds…")).clicked() {
                                manage = true;
                            }
                            return;
                        }
                        // A scroll area never grows past the room below where it starts, which
                        // is little here (the menu opens upwards), so it's only used for long lists.
                        let grid = |ui: &mut Ui, play: &mut Option<SoundClip>| {
                            egui::Grid::new(("soundboard-grid", labelled)).num_columns(3).spacing(vec2(6.0, 6.0)).show(ui, |ui| {
                                for (i, clip) in self.settings.sounds.iter().enumerate() {
                                    let mut label: String = clip.name.chars().take(11).collect();
                                    if clip.name.chars().count() > 11 {
                                        label.push('…');
                                    }
                                    if ui.add_sized([78.0, 34.0], egui::Button::new(RichText::new(label).size(12.0))).on_hover_text(&clip.name).clicked() {
                                        *play = Some(clip.clone());
                                    }
                                    if i % 3 == 2 {
                                        ui.end_row();
                                    }
                                }
                            });
                        };
                        if self.settings.sounds.len() > 18 {
                            egui::ScrollArea::vertical().min_scrolled_height(260.0).max_height(260.0).show(ui, |ui| grid(ui, &mut play));
                        } else {
                            grid(ui, &mut play);
                        }
                    });
                });
            // A click anywhere else closes it (playing a sound keeps it open for the next one).
            let outside = ctx.input(|i| i.pointer.any_click() && i.pointer.interact_pos().map_or(false, |p| !area.response.rect.contains(p)));
            if (outside && !resp.clicked()) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.board_open = None;
            }
        }
        if let Some(c) = play {
            self.play_board_sound(ctx, &c);
        }
        if stop {
            if let Some(c) = &self.client {
                if let Some(a) = c.audio.lock().unwrap().as_ref() {
                    a.stop_sound();
                }
            }
        }
        if manage {
            self.board_open = None;
            self.open_settings(SettingsTab::Soundboard);
        }
    }

    /// Sounds picked in Settings → Soundboard.
    pub(super) fn soundboard_upkeep(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.picking_sounds {
            if let Ok(picked) = rx.try_recv() {
                self.picking_sounds = None;
                match picked {
                    Ok(files) => self.add_sounds(ctx, files),
                    Err(e) => self.toast(e),
                }
            }
        }
        if !self.show_settings && self.sound_preview.is_some() {
            self.stop_preview();
        }
        if let Some(clip) = self.pending_sound.clone() {
            let state = self.sounds.get(&clip.file).map(|c| !matches!(&*c.lock().unwrap(), SoundLoad::Loading));
            if state != Some(false) {
                self.pending_sound = None;
                if state == Some(true) {
                    self.play_board_sound(ctx, &clip);
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        // A sound just added that can't be played is taken out again, with the reason.
        let mut checked = Vec::new();
        for (file, shown) in &self.new_sounds {
            let state = self.sounds.get(file).map(|c| match &*c.lock().unwrap() {
                SoundLoad::Loading => None,
                SoundLoad::Ready(_) => Some(None),
                SoundLoad::Failed(e) => Some(Some(e.clone())),
            });
            match state {
                Some(Some(Some(e))) => checked.push((file.clone(), Some(format!("\"{shown}\" can't go on the soundboard: {e}")))),
                Some(Some(None)) | None => checked.push((file.clone(), None)),
                Some(None) => {}
            }
        }
        for (file, err) in checked {
            self.new_sounds.retain(|(f, _)| *f != file);
            if let Some(e) = err {
                if let Some(i) = self.settings.sounds.iter().position(|c| c.file == file) {
                    self.remove_sound(i);
                }
                self.toast(e);
            }
        }
    }
}
