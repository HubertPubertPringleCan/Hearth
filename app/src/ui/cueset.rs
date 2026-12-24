//! Hearth's own sounds: playing them, and Settings → Voice & audio → Advanced, where each one has
//! its own volume and can be swapped for another sound.

use super::soundboard::{sounds_dir, stamp, SoundLoad};
use super::*;
use crate::settings::{CueChoice, CueSound, SoundClip};

/// Longer files are cut off here.
const LONGEST: f64 = 10.0;

fn as_clip(file: &str) -> SoundClip {
    SoundClip { name: String::new(), file: file.into(), source: None, start: 0.0, end: Some(LONGEST) }
}

impl HearthApp {
    pub(super) fn cue(&self, cue: Cue) {
        if !self.settings.cues || (cue == Cue::CallLeave && self.quiet_leave) {
            return;
        }
        self.play_cue(cue);
    }

    /// What plays for `cue`, and how loud. A file that's missing or broken: Hearth's own sound.
    fn cue_sound(&self, cue: Cue) -> (Arc<Vec<i16>>, f32) {
        let choice = self.settings.cue_choices.get(&cue).cloned().unwrap_or_default();
        let pcm = match &choice.sound {
            CueSound::Own => None,
            CueSound::Other(c) => Some(c.pcm()),
            CueSound::File { file, .. } => self.sounds.get(file).and_then(|s| match &*s.lock().unwrap() {
                SoundLoad::Ready(pcm) if !pcm.is_empty() => Some(pcm.clone()),
                _ => None,
            }),
        };
        (pcm.unwrap_or_else(|| cue.pcm()), choice.volume.clamp(0.0, 2.0) * self.settings.cue_volume)
    }

    /// False while the file chosen for `cue` is still being read.
    fn cue_loaded(&self, cue: Cue) -> bool {
        match self.settings.cue_choices.get(&cue).map(|c| &c.sound) {
            Some(CueSound::File { file, .. }) => self.sounds.get(file).is_some_and(|s| !matches!(&*s.lock().unwrap(), SoundLoad::Loading)),
            _ => true,
        }
    }

    /// In a call it's mixed into the call's sound, which is quicker. (The end of a call can't be:
    /// its sound stops right then.)
    pub(super) fn play_cue(&self, cue: Cue) {
        let (pcm, volume) = self.cue_sound(cue);
        // Automated checks: say it instead of playing it on somebody's speakers.
        if std::env::var_os("HEARTH_TEST_CUES").is_some() {
            println!("sound: {cue:?} {:.2} s at {volume:.2}", pcm.len() as f32 / media::SOUND_RATE as f32);
            return;
        }
        if volume <= 0.0 {
            return;
        }
        if cue != Cue::CallLeave {
            let mixed = self.call_client().is_some_and(|c| c.audio.lock().unwrap().as_ref().map(|a| a.cue(pcm.clone(), volume)).is_some());
            if mixed {
                return;
            }
        }
        media::play_cue(pcm, volume * self.settings.out_volume);
    }

    /// Decode the files that were chosen, a file that was just picked, and save what sliders changed.
    pub(super) fn cue_upkeep(&mut self, ctx: &egui::Context) {
        let files: Vec<String> = self
            .settings
            .cue_choices
            .values()
            .filter_map(|c| if let CueSound::File { file, .. } = &c.sound { Some(file.clone()) } else { None })
            .filter(|f| !self.sounds.contains_key(f))
            .collect();
        for f in files {
            self.sound(ctx, &as_clip(&f));
        }
        if let Some((cue, picked)) = self.picking_cue.as_ref().and_then(|(c, rx)| Some((*c, rx.try_recv().ok()?))) {
            self.picking_cue = None;
            match picked {
                Ok(files) => {
                    if let Some(f) = files.first() {
                        let name = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        self.use_file(cue, f, &name);
                        self.cue_waiting = Some(cue);
                    }
                }
                Err(e) => self.toast(e),
            }
        }
        if let Some(cue) = self.cue_waiting {
            if self.cue_loaded(cue) {
                self.cue_waiting = None;
                self.play_cue(cue);
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if self.unsaved.is_some_and(|t| t.elapsed() > Duration::from_millis(600)) {
            self.unsaved = None;
            self.settings.save();
        } else if self.unsaved.is_some() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    /// Copy a sound file for `cue`, so it stays whatever happens to the original.
    pub(super) fn use_file(&mut self, cue: Cue, from: &std::path::Path, name: &str) {
        let size = std::fs::metadata(from).map(|m| m.len()).unwrap_or(0);
        if size > 50 * 1024 * 1024 {
            self.toast("That file is too big for a short sound (up to 50 MB).");
            return;
        }
        // A plain file name: sound pipelines can't take spaces or quotes.
        let ext: String = from.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).take(5).collect();
        let file = format!("cue-{}.{}", stamp(), if ext.is_empty() { "audio" } else { &ext });
        if let Err(e) = std::fs::create_dir_all(sounds_dir()).and_then(|_| std::fs::copy(from, sounds_dir().join(&file))) {
            self.toast(format!("Couldn't use that sound: {e}"));
            return;
        }
        self.set_cue_sound(cue, CueSound::File { file, name: name.trim().chars().take(32).collect() });
    }

    fn set_cue_sound(&mut self, cue: Cue, sound: CueSound) {
        let c = self.settings.cue_choices.entry(cue).or_default();
        let before = std::mem::replace(&mut c.sound, sound);
        // The copy that was used until now belongs to this sound alone.
        if let CueSound::File { file, .. } = before {
            let _ = std::fs::remove_file(sounds_dir().join(&file));
            self.sounds.remove(&file);
        }
        self.tidy_cues();
        self.settings.save();
    }

    fn tidy_cues(&mut self) {
        self.settings.cue_choices.retain(|_, c| *c != CueChoice::default());
    }

    /// On/off and overall volume (Settings → Notifications and → Voice & audio).
    pub(super) fn cue_master(&mut self, ui: &mut Ui) {
        if ui.checkbox(&mut self.settings.cues, "Play sounds for calls, streams, mute and deafen").changed() {
            self.settings.save();
        }
        let mut v = self.settings.cue_volume * 100.0;
        ui.horizontal(|ui| {
            ui.label("Volume of them all");
            if ui.add(egui::Slider::new(&mut v, 0.0..=200.0).fixed_decimals(0).suffix(" %")).changed() {
                self.settings.cue_volume = v / 100.0;
                self.unsaved = Some(Instant::now());
            }
        });
    }

    /// Settings → Voice & audio → Advanced.
    pub(super) fn cue_table(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.add_space(10.0);
        if ui.add(egui::Button::new("Advanced: change Hearth's sounds…").selected(self.cues_open)).clicked() {
            self.cues_open = !self.cues_open;
        }
        if !self.cues_open {
            return;
        }
        ui.add_space(4.0);
        self.cue_master(ui);
        ui.label(RichText::new("Each sound's own volume, and what plays. Only you hear them. Files longer than 10 seconds are cut off there.").size(11.5).color(c_muted()));
        ui.add_space(4.0);
        let board: Vec<(String, String)> = self.settings.sounds.iter().map(|c| (c.name.clone(), c.file.clone())).collect();
        let (mut play, mut pick) = (None, None);
        egui::Grid::new("cue-table").num_columns(5).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
            for (cue, name) in Cue::ALL {
                let choice = self.settings.cue_choices.get(&cue).cloned().unwrap_or_default();
                if ui.button("▶").on_hover_text("Hear it").clicked() {
                    play = Some(cue);
                }
                ui.label(name);
                ui.spacing_mut().slider_width = 80.0;
                let mut v = choice.volume * 100.0;
                if ui.add(egui::Slider::new(&mut v, 0.0..=200.0).fixed_decimals(0).suffix(" %")).changed() {
                    self.settings.cue_choices.entry(cue).or_default().volume = v / 100.0;
                    self.unsaved = Some(Instant::now());
                }
                let shown = match &choice.sound {
                    CueSound::Own => "Hearth's own".to_string(),
                    CueSound::Other(c) => Cue::ALL.iter().find(|x| x.0 == *c).map(|x| x.1.to_string()).unwrap_or_default(),
                    CueSound::File { name, .. } => name.clone(),
                };
                let mut chosen = None;
                egui::ComboBox::from_id_salt(("cue", name)).width(130.0).truncate().selected_text(shown).show_ui(ui, |ui| {
                    if ui.selectable_label(choice.sound == CueSound::Own, "Hearth's own").clicked() {
                        chosen = Some(CueSound::Own);
                    }
                    if ui.button("Choose a file…").clicked() {
                        pick = Some(cue);
                    }
                    if !board.is_empty() {
                        section_label(ui, "YOUR SOUNDBOARD");
                        for (n, file) in &board {
                            if ui.selectable_label(false, emoji::person_text(n, 13.0)).clicked() {
                                self.use_file(cue, &sounds_dir().join(file), n);
                                play = Some(cue);
                            }
                        }
                    }
                    section_label(ui, "HEARTH'S OTHERS");
                    for (c, n) in Cue::ALL.iter().filter(|x| x.0 != cue) {
                        if ui.selectable_label(choice.sound == CueSound::Other(*c), *n).clicked() {
                            chosen = Some(CueSound::Other(*c));
                        }
                    }
                });
                if let Some(s) = chosen {
                    self.set_cue_sound(cue, s);
                    play = Some(cue);
                }
                if choice == CueChoice::default() {
                    ui.label("");
                } else if ui.small_button("↺").on_hover_text("Back to how it came").clicked() {
                    self.set_cue_sound(cue, CueSound::Own);
                    self.settings.cue_choices.remove(&cue);
                    self.settings.save();
                }
                ui.end_row();
            }
        });
        if let Some(c) = pick {
            let (tx, rx) = std::sync::mpsc::channel();
            let (c2, parent) = (ctx.clone(), self.parent_window());
            std::thread::spawn(move || {
                let _ = tx.send(crate::client::pick_files("Choose a sound", parent, crate::client::Pick::Audio));
                c2.request_repaint();
            });
            self.picking_cue = Some((c, rx));
        }
        if let Some(c) = play {
            // (A file that was chosen just now is still being read.)
            self.cue_waiting = Some(c);
        }
    }
}
