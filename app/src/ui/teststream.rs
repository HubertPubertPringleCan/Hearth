//! The test stream window: what the test person shares (real gameplay or a moving test picture),
//! at which size, picture rate and bitrate. Changes apply while you watch.

use super::*;
use crate::clip;
use crate::grab::Grab;
use crate::media::{BITRATE_MAX, BITRATE_MIN};
use crate::testbot::suggested_kbps;

const HEIGHTS: [(u32, &str); 5] = [(480, "480p"), (720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "2160p (4K)")];
const RATES: [u32; 5] = [30, 60, 120, 144, 240];

impl HearthApp {
    pub(super) fn test_stream_window(&mut self, ctx: &egui::Context) {
        let Some(screen) = self.test_people.get(&self.test_channel).map(|t| t.screen.clone()) else {
            // The test person left: nothing to fetch the video for.
            if let Some(g) = self.clip_grab.take() {
                g.cancel();
            }
            self.watch_test = false;
            return;
        };
        // The video has arrived: go live with it.
        let done = self.clip_grab.as_ref().and_then(|g| g.result.lock().unwrap().take());
        if let Some(r) = done {
            self.clip_grab = None;
            match r {
                // The pictures are here: now their sound.
                Ok(g) if self.settings.test_video.sound && g.file == clip::path() => self.get_clip_sound(ctx),
                Ok(_) => self.start_test_stream(),
                // Without sound is better than not at all.
                Err(e) if clip::path().is_file() && e != crate::grab::CANCELLED => {
                    self.start_test_stream();
                    self.test_stream_error = Some(format!("Playing without sound: {e}"));
                }
                Err(e) if e == crate::grab::CANCELLED => {}
                Err(e) => self.test_stream_error = Some(e),
            }
        }
        let (live, joined, id) = {
            let s = screen.lock().unwrap();
            (s.is_live(), s.joined(), s.me)
        };
        if self.watch_test && live {
            let seen = self.client.as_ref().is_some_and(|c| c.shared.lock().unwrap().members.get(&id).is_some_and(|m| m.stream.is_some()));
            if seen {
                self.watch_test = false;
                self.watch(id);
            }
        }
        if !self.show_test_stream {
            return;
        }

        let mut open = true;
        let mut v = self.settings.test_video.clone();
        let mut dragging = false;
        egui::Window::new("Test stream")
            .open(&mut open)
            .collapsible(true)
            .resizable(false)
            .default_pos(ctx.content_rect().right_top() + vec2(-420.0, 60.0))
            .show(ctx, |ui| {
                ui.set_width(380.0);
                section_label(ui, "WHAT TO SHOW");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut v.gameplay, true, "Gameplay").on_hover_text("Need for Speed: Carbon with the Redux mod: a minute of racing, over and over");
                    ui.selectable_value(&mut v.gameplay, false, "Test picture").on_hover_text("Moving colour bars with a clock");
                });
                ui.checkbox(&mut v.sound, "With sound").on_hover_text("Only people who watch the stream hear it");
                let mut cam = screen.lock().unwrap().has_camera();
                if ui.add_enabled(joined, egui::Checkbox::new(&mut cam, "Camera")).on_hover_text("The test person also shows a made-up camera (a moving ball) in the call").changed() {
                    let r = screen.lock().unwrap().set_camera(cam);
                    self.test_stream_error = r.err();
                }
                section_label(ui, "RESOLUTION");
                let before = (v.height, v.fps);
                ui.horizontal(|ui| {
                    for (h, label) in HEIGHTS {
                        ui.selectable_value(&mut v.height, h, label);
                    }
                });
                section_label(ui, "FRAME RATE");
                ui.horizontal(|ui| {
                    for f in RATES {
                        ui.selectable_value(&mut v.fps, f, format!("{f} fps"));
                    }
                });
                if (v.height, v.fps) != before {
                    v.kbps = suggested_kbps(v.height, v.fps);
                }
                if v.gameplay && v.fps > clip::FPS {
                    ui.label(
                        RichText::new(format!(
                            "The gameplay was recorded at {} fps, so above that each picture is sent more than once: it tests the connection but doesn't look smoother. The test picture really moves at {} fps.",
                            clip::FPS, v.fps
                        ))
                        .size(11.5)
                        .color(c_accent()),
                    );
                }
                section_label(ui, "BITRATE (PICTURE QUALITY)");
                ui.spacing_mut().slider_width = 250.0;
                let r = ui.add(egui::Slider::new(&mut v.kbps, BITRATE_MIN..=BITRATE_MAX).step_by(500.0).suffix(" kbps").logarithmic(true));
                dragging = r.dragged();
                let normal = suggested_kbps(v.height, v.fps);
                if v.kbps != normal && ui.small_button(format!("Back to the usual {normal} kbps")).clicked() {
                    v.kbps = normal;
                }
                ui.add_space(8.0);

                if let Some(g) = &self.clip_grab {
                    let status = g.status.lock().unwrap().clone();
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(status).size(12.5));
                        if ui.button("Cancel").clicked() {
                            g.cancel();
                        }
                    });
                    ctx.request_repaint_after(Duration::from_millis(250));
                } else if live {
                    ui.horizontal(|ui| {
                        if ui.add(colored_button("⏹ Stop", c_live())).clicked() {
                            screen.lock().unwrap().stop();
                            self.unwatch(id);
                        }
                        if !self.watching.contains(&id) && ui.add(accent_button("Watch")).clicked() {
                            self.watch(id);
                        }
                        ui.label(RichText::new("Changes apply right away.").size(11.5).color(c_muted()));
                    });
                } else {
                    let need = v.gameplay && !clip::path().is_file();
                    let need_sound = v.gameplay && v.sound && !clip::sound_path().is_file();
                    let label = if need { "Get the video and start" } else if need_sound { "Get its sound and start" } else { "Start and watch" };
                    if ui.add_enabled(joined, accent_button(label).min_size(vec2(150.0, 32.0))).clicked() {
                        self.settings.test_video = v.clone();
                        self.settings.save();
                        self.test_stream_error = None;
                        self.watch_test = true;
                        if need {
                            let ctx = ctx.clone();
                            let (link, start) = clip::source();
                            self.clip_grab = Some(Grab::clip(&link, start, clip::SECONDS, clip::path(), move || ctx.request_repaint()));
                        } else if need_sound {
                            self.get_clip_sound(ctx);
                        } else {
                            self.start_test_stream();
                        }
                    }
                    if !joined {
                        ui.label(RichText::new("The test person is still joining…").size(11.5).color(c_muted()));
                        ctx.request_repaint_after(Duration::from_millis(250));
                    } else if need {
                        ui.label(
                            RichText::new("Downloads one minute of a YouTube video in 4K, about 240 MB, once. It stays on this computer.").size(11.5).color(c_muted()),
                        );
                    } else if need_sound {
                        ui.label(RichText::new("Downloads the sound of the same YouTube video (some 10 MB), once, and keeps the minute that's shown.").size(11.5).color(c_muted()));
                    }
                }
                if let Some(e) = &self.test_stream_error {
                    ui.label(RichText::new(e).size(12.0).color(c_live()));
                }
                // Not while it's being played.
                if self.clip_grab.is_none() && !(live && v.gameplay) {
                    if let Ok(m) = std::fs::metadata(clip::path()) {
                        if ui.small_button(format!("Remove the gameplay video ({} MB)", m.len() / 1_000_000)).clicked() {
                            let _ = std::fs::remove_file(clip::path());
                            let _ = std::fs::remove_file(clip::sound_path());
                        }
                    }
                }
            });
        if !open {
            self.show_test_stream = false;
        }
        if v != self.settings.test_video {
            self.settings.test_video = v.clone();
            if !dragging {
                self.settings.save();
            }
        }
        // Live: change over once the slider is let go.
        let now = screen.lock().unwrap().video.clone();
        if live && !dragging && self.clip_grab.is_none() && now != v {
            if v.gameplay && !clip::path().is_file() {
                // Switching to gameplay without the video: stop, and offer to get it.
                screen.lock().unwrap().stop();
            } else {
                self.settings.save();
                self.start_test_stream();
            }
        }
    }

    fn get_clip_sound(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.clip_grab = Some(Grab::clip_sound(&clip::source().0, move || ctx.request_repaint()));
    }

    fn start_test_stream(&mut self) {
        let Some(t) = self.test_people.get(&self.test_channel) else { return };
        let mut s = t.screen.lock().unwrap();
        s.video = self.settings.test_video.clone();
        self.test_stream_error = s.start().err();
    }
}
