//! The soundboard: your own sounds (added in Settings → Soundboard), played into a call from the
//! 🎵 button next to mute. They come from files or from a video link, and any part of them can be
//! picked in the crop editor (crop.rs). Sounds are copied into Hearth's settings folder, decoded once to the
//! call's format and mixed into what your microphone sends, so everyone in the call hears them.

use super::*;
use crate::settings::SoundClip;
use std::sync::Mutex;

/// Biggest sound file accepted (hours of music, but not a film by accident).
const SOUND_MAX_BYTES: u64 = 500 * 1024 * 1024;
/// Files up to this many seconds go straight on the soundboard; longer ones open the crop editor.
const STRAIGHT_ON: f64 = 30.0;

pub(super) enum SoundLoad {
    Loading,
    Ready(Arc<Vec<i16>>),
    Failed(String),
}

pub(super) fn sounds_dir() -> PathBuf {
    crate::settings::account_dir().join("sounds")
}

/// Milliseconds since 1970, for file names.
pub(super) fn stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// A sound being opened: a new one on its way to the soundboard, or one about to be cropped.
pub(super) struct Opening {
    clip: SoundClip,
    /// Its name for messages.
    shown: String,
    new: bool,
    /// Always open the crop editor, however short it is.
    edit: bool,
    /// Where a link said to start, in seconds.
    hint: f64,
    sound: Arc<Mutex<Option<Result<Arc<media::Unpacked>, String>>>>,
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
        let (c2, path, limit, ctx2) = (cell.clone(), clip_path(clip), clip.limit(), ctx.clone());
        std::thread::spawn(move || {
            let r = media::decode_sound(&path, limit);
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
                todo.push((cell, clip_path(clip), clip.limit()));
            }
        }
        if todo.is_empty() {
            return;
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (cell, path, limit) in todo {
                *cell.lock().unwrap() = match media::decode_sound(&path, limit) {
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
        let stamp = stamp();
        let mut opening = Vec::new();
        for (i, f) in files.into_iter().enumerate() {
            let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            let shown = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if size > SOUND_MAX_BYTES {
                self.toast(format!("\"{shown}\" is too big for the soundboard (up to 500 MB)."));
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
            let clip = SoundClip { name: name.trim().to_string(), file, source: None, start: 0.0, end: None };
            opening.push(Opening { clip, shown, new: true, edit: false, hint: 0.0, sound: Arc::new(Mutex::new(None)) });
        }
        self.open_sounds(ctx, opening);
    }

    /// Unpack sounds in the background, one at a time; `soundboard_upkeep` takes them from there.
    fn open_sounds(&mut self, ctx: &egui::Context, list: Vec<Opening>) {
        let todo: Vec<_> = list
            .iter()
            .map(|o| (o.sound.clone(), sounds_dir().join(o.clip.source.as_ref().unwrap_or(&o.clip.file))))
            .collect();
        self.opening.extend(list);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for (cell, path) in todo {
                let r = media::unpack_sound(&path).map(Arc::new);
                *cell.lock().unwrap() = Some(r);
                ctx.request_repaint();
            }
        });
    }

    /// Open a sound that's on the soundboard in the crop editor.
    fn edit_sound(&mut self, ctx: &egui::Context, clip: &SoundClip) {
        if self.opening.iter().any(|o| o.clip.file == clip.file) {
            return;
        }
        let o = Opening { clip: clip.clone(), shown: clip.name.clone(), new: false, edit: true, hint: 0.0, sound: Arc::new(Mutex::new(None)) };
        self.open_sounds(ctx, vec![o]);
    }

    /// Fetch the sound of the video at the pasted link.
    pub(super) fn grab_sound(&mut self, ctx: &egui::Context) {
        if self.grab.is_some() || self.sound_link.trim().is_empty() {
            return;
        }
        self.grab_error = None;
        if let Err(e) = std::fs::create_dir_all(sounds_dir()) {
            self.grab_error = Some(format!("Couldn't make the sounds folder: {e}"));
            return;
        }
        let c2 = ctx.clone();
        self.grab = Some(crate::grab::Grab::start(&self.sound_link, sounds_dir().join(format!("sound-{}-link", stamp())), move || c2.request_repaint()));
    }

    fn remove_sound(&mut self, index: usize) {
        if index < self.settings.sounds.len() {
            let c = self.settings.sounds.remove(index);
            let _ = std::fs::remove_file(clip_path(&c));
            if let Some(original) = &c.source {
                let _ = std::fs::remove_file(sounds_dir().join(original));
            }
            self.sounds.remove(&c.file);
            self.settings.save();
        }
    }

    /// Play a sound into the call you're in.
    pub(super) fn play_board_sound(&mut self, ctx: &egui::Context, clip: &SoundClip) {
        let Some(client) = self.call_client() else { return };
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
            RichText::new("Sounds you can play into a call with the 🎵 button next to mute. Everyone in the call hears them. Add files (MP3, WAV, OGG, Opus, FLAC, M4A) or paste a video link, then crop out the part you want.")
                .color(c_muted())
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
        self.link_row(ui, ctx);
        if self.crop.is_none() && !self.opening.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(format!("Opening \"{}\"…", self.opening[0].shown)).color(c_accent()));
            });
        }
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
            ui.label(RichText::new("No sounds yet.").color(c_muted()));
            return;
        }
        if self.sound_preview.as_ref().is_some_and(|(p, _)| p.finished()) {
            self.sound_preview = None;
        }
        let playing = self.sound_preview.as_ref().map(|(_, f)| f.clone());
        if playing.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut remove = None;
        let mut edit = None;
        let mut preview = None;
        let mut renamed = false;
        let clips = self.settings.sounds.clone();
        egui::ScrollArea::vertical().max_height(250.0).auto_shrink([false, true]).show(ui, |ui| {
            for (i, clip) in clips.iter().enumerate() {
                let load = self.sound(ctx, clip);
                ui.horizontal(|ui| {
                    let is_playing = playing.as_deref() == Some(clip.file.as_str());
                    if ui.button(if is_playing { "⏹" } else { "▶" }).on_hover_text("Listen (only you hear it)").clicked() {
                        preview = Some((clip.file.clone(), is_playing, load.clone()));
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
                            ui.label(RichText::new(length(pcm.len())).color(c_muted()).size(12.0));
                        }
                        SoundLoad::Failed(e) => {
                            ui.label(RichText::new("✖ can't play").color(c_live()).size(12.0)).on_hover_text(e);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("🗑").on_hover_text("Remove this sound").clicked() {
                            remove = Some(i);
                        }
                        if ui.button("✂ Crop").on_hover_text("Choose which part plays").clicked() {
                            edit = Some(clip.clone());
                        }
                    });
                });
            }
        });
        if renamed {
            self.settings.save();
        }
        if let Some((file, stop, load)) = preview {
            self.sound_preview = None;
            if let (false, SoundLoad::Ready(pcm)) = (stop, &*load.lock().unwrap()) {
                match media::SoundPlayer::start(pcm.clone(), self.settings.sound_volume) {
                    Ok(p) => self.sound_preview = Some((p, file)),
                    Err(e) => self.toast(format!("Couldn't play it: {e}")),
                }
            }
        }
        if let Some(clip) = edit {
            self.sound_preview = None;
            self.edit_sound(ctx, &clip);
        }
        if let Some(i) = remove {
            self.sound_preview = None;
            self.remove_sound(i);
        }
    }

    /// Paste a video link, get its sound.
    fn link_row(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(4.0);
        if let Some(g) = self.grab.clone() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(g.status.lock().unwrap().clone()).color(c_accent()));
                if ui.link("Cancel").clicked() {
                    g.cancel();
                }
            });
        } else {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.sound_link).hint_text("Paste a YouTube or other video link").desired_width(270.0));
                if r.changed() {
                    self.grab_error = None;
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(!self.sound_link.trim().is_empty(), accent_button("Get sound")).clicked() || enter {
                    self.grab_sound(ctx);
                }
            });
        }
        if let Some(e) = &self.grab_error {
            ui.label(RichText::new(format!("✖ {e}")).color(c_live()).size(12.5));
        }
        ui.label(RichText::new("Uses yt-dlp, a free open-source program Hearth fetches the first time. Only take sounds you're allowed to use.").color(c_muted()).size(11.5));
    }

    /// The 🎵 button in a call and its small menu of sounds (`labelled`: with the word too; `size`:
    /// at least this big).
    pub(super) fn soundboard_button(&mut self, ui: &mut Ui, ctx: &egui::Context, labelled: bool, size: egui::Vec2) {
        let left = self.call_client().as_ref().and_then(|c| c.audio.lock().unwrap().as_ref().map(|a| a.sound_left())).unwrap_or(0.0);
        let button = if labelled { egui::Button::new("🎵 Soundboard") } else { egui::Button::new(RichText::new("🎵").size(16.0)) };
        let resp = ui.add(button.min_size(size).selected(left > 0.0)).on_hover_text("Soundboard: play a sound into the call");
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
                            ui.label(RichText::new("No sounds yet.").color(c_muted()));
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
            if let Some(c) = &self.call_client() {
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
            self.sound_preview = None;
        }
        self.grab_upkeep(ctx);
        self.opening_upkeep(ctx);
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
    }

    /// A link's sound arrived (or didn't).
    fn grab_upkeep(&mut self, ctx: &egui::Context) {
        let Some(r) = self.grab.as_ref().and_then(|g| g.result.lock().unwrap().take()) else { return };
        self.grab = None;
        match r {
            Ok(g) => {
                self.sound_link.clear();
                let file = g.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let mut name: String = g.title.chars().take(32).collect::<String>().trim().to_string();
                if name.is_empty() {
                    name = "Sound".into();
                }
                let clip = SoundClip { name: name.clone(), file, source: None, start: 0.0, end: None };
                self.open_sounds(ctx, vec![Opening { clip, shown: name, new: true, edit: true, hint: g.start, sound: Arc::new(Mutex::new(None)) }]);
            }
            Err(e) if e == crate::grab::CANCELLED => {}
            Err(e) => {
                if !self.show_settings {
                    self.toast(e.clone());
                }
                self.grab_error = Some(e);
            }
        }
    }

    /// Sounds that finished opening: short new ones go straight on the soundboard, the others
    /// to the crop editor, one after the other.
    fn opening_upkeep(&mut self, ctx: &egui::Context) {
        let mut i = 0;
        while i < self.opening.len() {
            let o = &self.opening[i];
            let ready = match &*o.sound.lock().unwrap() {
                None => None,
                Some(Err(e)) => Some(Err(e.clone())),
                Some(Ok(s)) => Some(Ok(s.clone())),
            };
            match ready {
                None => i += 1,
                Some(Err(e)) => {
                    let o = self.opening.remove(i);
                    if o.new {
                        let _ = std::fs::remove_file(clip_path(&o.clip));
                    }
                    self.toast(format!("\"{}\" can't {}: {e}", o.shown, if o.new { "go on the soundboard" } else { "be opened" }));
                }
                Some(Ok(s)) if o.edit || s.seconds() > STRAIGHT_ON => {
                    if self.crop.is_some() {
                        i += 1;
                        continue;
                    }
                    let o = self.opening.remove(i);
                    self.crop = Some(crop::Crop::new(o.clip, o.new, s, o.hint));
                }
                Some(Ok(_)) => {
                    let o = self.opening.remove(i);
                    self.sound(ctx, &o.clip);
                    self.settings.sounds.push(o.clip);
                    self.settings.save();
                }
            }
        }
    }
}

/// "3.2 s", or "4:05" for long ones.
fn length(samples: usize) -> String {
    let s = samples as f64 / media::SOUND_RATE as f64;
    if s < 60.0 {
        format!("{s:.1} s")
    } else {
        format!("{}:{:02}", s as u64 / 60, s as u64 % 60)
    }
}
