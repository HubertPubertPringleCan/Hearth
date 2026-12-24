//! Your camera's window (which camera, how it looks, what's behind you and on your face), and the
//! cameras of the others in your call.

use super::emoji::{people, Field};
use super::pics::Target;
use super::*;
use egui::{pos2, Rect};
use crate::camera::{Background, Camera, CameraSettings, Prop, Spot, HEIGHTS, KBPS};
use crate::client::Client;

/// Things to wear that are one click away, and where they go.
const WARDROBE: [(&str, Spot); 18] = [
    ("🕶", Spot::Eyes),
    ("👓", Spot::Eyes),
    ("🥽", Spot::Eyes),
    ("🎩", Spot::Head),
    ("👑", Spot::Head),
    ("🧢", Spot::Head),
    ("🎓", Spot::Head),
    ("🎀", Spot::Head),
    ("🔴", Spot::Nose),
    ("🐽", Spot::Nose),
    ("👄", Spot::Mouth),
    ("🤡", Spot::Face),
    ("🤖", Spot::Face),
    ("🐶", Spot::Face),
    ("🐱", Spot::Face),
    ("👽", Spot::Face),
    ("💀", Spot::Face),
    ("🎃", Spot::Face),
];
const WIDTH: f32 = 436.0;
const MOST_PROPS: usize = 8;
const SPOTS: [(Spot, &str); 5] = [(Spot::Eyes, "Eyes"), (Spot::Head, "On the head"), (Spot::Nose, "Nose"), (Spot::Mouth, "Mouth"), (Spot::Face, "Whole face")];

/// Everything about your own camera the window keeps.
#[derive(Default)]
pub(super) struct MyCamera {
    camera: Option<Camera>,
    /// Shown to the call.
    pub on: bool,
    pub window: bool,
    error: Option<String>,
    texture: Option<(TextureHandle, u64)>,
    /// The cameras there are, once looked up.
    names: Arc<std::sync::Mutex<Option<Vec<String>>>>,
    asked: bool,
}

impl HearthApp {
    /// The camera button: on or off. The first time, the window opens so you see yourself first.
    pub(super) fn toggle_camera(&mut self) {
        let too_old = self.call_client().is_some_and(|c| c.shared.lock().unwrap().settings.features < 4);
        if self.cam.on {
            self.cam.on = false;
        } else if too_old {
            self.toast("This server runs an older Hearth that doesn't know cameras. Its host has to update it first.");
        } else if self.settings.camera.seen {
            self.cam.error = None;
            self.cam.on = true;
        } else {
            self.cam.window = true;
        }
    }

    /// Start, stop and adjust your camera as needed.
    pub(super) fn camera_upkeep(&mut self, ctx: &egui::Context) {
        // Test hook: press the camera button on frame N.
        if self.screenshot.is_some() && std::env::var("HEARTH_TEST_CAMERA_ON").is_ok_and(|n| n == self.frames.to_string()) {
            self.toggle_camera();
        }
        if self.my_call.is_none() && self.call_addr().is_none() {
            self.cam.on = false;
        }
        let c = &mut self.cam;
        if let Some(e) = c.camera.as_ref().and_then(|c| c.error()) {
            c.camera = None;
            let was_on = std::mem::take(&mut c.on);
            c.error = Some(e.clone());
            if was_on && !c.window {
                self.toast(e);
            }
        }
        let c = &mut self.cam;
        if !(c.window || c.on) {
            (c.camera, c.texture, c.error, c.asked) = (None, None, None, false);
            return;
        }
        if c.camera.is_none() && c.error.is_none() {
            c.camera = Some(Camera::start(self.settings.camera.clone(), ctx.clone()));
        }
        let outbox = if self.cam.on { self.call_client().map(|c| c.outbox.clone()) } else { None };
        let c = &mut self.cam;
        let Some(cam) = &c.camera else { return };
        cam.set(&self.settings.camera);
        cam.show_to(outbox);
        let v = cam.view();
        if v.seq > 0 && c.texture.as_ref().is_none_or(|t| t.1 != v.seq) {
            let img = ColorImage::from_rgb([v.width as usize, v.height as usize], &v.rgb);
            match &mut c.texture {
                Some((t, seq)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *seq = v.seq;
                }
                None => c.texture = Some((ctx.load_texture("camera", img, egui::TextureOptions::LINEAR), v.seq)),
            }
        }
    }

    /// Ask for the cameras of the others in the call while they're on screen.
    pub(super) fn others_cameras(&mut self, ctx: &egui::Context, client: &Client, members: &std::collections::BTreeMap<u32, Member>, me: u32) {
        let shown = !self.in_away && self.page.is_none() && self.my_call.is_some_and(|c| self.view == MainView::Call(c));
        let wanted: Vec<(u32, &StreamInfo)> = members
            .values()
            .filter(|m| shown && m.id != me && m.call == self.my_call)
            .filter_map(|m| Some((m.id, m.camera.as_ref()?)))
            .collect();
        let mut cams = client.cameras.lock().unwrap();
        cams.retain(|u, _| wanted.iter().any(|w| w.0 == *u));
        let mut again = false;
        for (u, info) in &wanted {
            let attempts = self.decoder_attempts.entry(CAMERA | u).or_default();
            let fits = cams.get(u).is_some_and(|d| {
                if d.failed_early() {
                    *attempts += 1;
                    return false;
                }
                d.width == info.width & !1 && d.height == info.height & !1
            });
            if fits || *attempts > 5 {
                continue;
            }
            cams.remove(u);
            if let Ok(d) = media::VideoDecoder::new(info.width, info.height, *attempts, ctx.clone()) {
                cams.insert(*u, d);
                again = true;
            }
        }
        let users: Vec<u32> = cams.keys().copied().collect::<BTreeSet<_>>().into_iter().collect();
        drop(cams);
        let mut asked = client.asked_cameras.lock().unwrap();
        if again && !asked.is_empty() {
            // A new decoder starts from a whole picture: have them sent from there.
            client.send(&C2S::Cameras { users: Vec::new() });
        }
        if again || *asked != users {
            client.send(&C2S::Cameras { users: users.clone() });
            *asked = users;
        }
    }

    /// Draw someone's camera into `rect`, if there's a picture. True if there was.
    pub(super) fn paint_camera(&mut self, ui: &Ui, rect: Rect, user: u32, me: u32) -> bool {
        let fit = |s: egui::Vec2| Rect::from_center_size(rect.center(), s * (rect.width() / s.x).min(rect.height() / s.y));
        if user == me {
            let Some((t, _)) = self.cam.texture.as_ref().filter(|_| self.cam.on) else { return false };
            self.paint_mirror(ui, fit(t.resolution_vec2()), t);
            return true;
        }
        let Some(client) = &self.client else { return false };
        let Some(frame) = client.cameras.lock().unwrap().get(&user).map(|d| d.frame.clone()) else { return false };
        let size = {
            let f = frame.lock().unwrap();
            if f.seq == 0 {
                return false;
            }
            vec2(f.width as f32, f.height as f32)
        };
        self.video.paint(&ui.painter_at(rect), fit(size), Default::default(), watch::Place::Call, frame);
        true
    }

    fn paint_mirror(&self, ui: &Ui, rect: Rect, t: &TextureHandle) {
        let (a, b) = if self.settings.camera.mirror { (1.0, 0.0) } else { (0.0, 1.0) };
        ui.painter().image(t.id(), rect, Rect::from_min_max(pos2(a, 0.0), pos2(b, 1.0)), Color32::WHITE);
    }

    /// Someone pressed "choose a picture" for the background or something to wear.
    pub(super) fn use_camera_picture(&mut self, target: Target, id: String) {
        let c = &mut self.settings.camera;
        if target == Target::CameraBackground {
            c.picture = Some(id);
            c.background = Background::Picture;
        } else if c.props.len() < MOST_PROPS {
            c.props.push(Prop { what: format!("pic:{id}"), spot: Spot::Face, ..Default::default() });
        }
        self.settings.save();
    }

    pub(super) fn camera_window(&mut self, ctx: &egui::Context) {
        if !self.cam.window {
            return;
        }
        if !self.cam.asked {
            self.cam.asked = true;
            let (names, ctx) = (self.cam.names.clone(), ctx.clone());
            std::thread::spawn(move || {
                let found = crate::camera::devices().into_iter().map(|d| d.name).collect();
                *names.lock().unwrap() = Some(found);
                ctx.request_repaint();
            });
        }
        let mut open = true;
        let tallest = (ctx.content_rect().height() - 70.0).clamp(200.0, 900.0);
        egui::Window::new("Camera")
            .open(&mut open)
            .collapsible(true)
            .resizable(false)
            .default_pos(ctx.content_rect().right_top() + vec2(-WIDTH - 40.0, 20.0))
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                self.camera_preview(ui);
                egui::ScrollArea::vertical().max_height(tallest - 320.0).min_scrolled_height((tallest - 320.0).max(120.0)).show(ui, |ui| {
                    ui.set_width(WIDTH - 12.0);
                    let mut s = self.settings.camera.clone();
                    self.camera_controls(ui, ctx, &mut s);
                    // (An emoji may have been picked meanwhile.)
                    if s != self.settings.camera {
                        self.settings.camera = s;
                        self.unsaved = Some(Instant::now());
                    }
                });
            });
        if !open {
            self.cam.window = false;
        }
    }

    fn camera_preview(&mut self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, WIDTH * 9.0 / 16.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(0x11, 0x12, 0x15));
        let say = |text: &str, color| {
            let g = ui.painter().layout(text.to_string(), FontId::proportional(13.0), color, rect.width() - 40.0);
            ui.painter().galley(rect.center() - g.size() / 2.0, g, color);
        };
        if let Some(e) = &self.cam.error {
            say(e, C_LIVE);
        } else if let Some((t, _)) = &self.cam.texture {
            let s = t.resolution_vec2();
            self.paint_mirror(ui, Rect::from_center_size(rect.center(), s * (rect.width() / s.x).min(rect.height() / s.y)), t);
        } else {
            say("Starting the camera…", c_muted());
        }
        if self.cam.on {
            let tag = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(118.0, 20.0));
            ui.painter().rect_filled(tag, CornerRadius::same(5), C_LIVE);
            ui.painter().text(tag.center(), Align2::CENTER_CENTER, "The call sees this", FontId::proportional(11.5), Color32::WHITE);
        }
        let face = self.cam.camera.as_ref().map(|c| {
            let v = c.view();
            (v.face, v.width, v.height, v.fps, v.work)
        });
        ui.horizontal(|ui| {
            let in_call = self.call_addr().is_some();
            if self.cam.error.is_some() {
                if ui.button("Try again").clicked() {
                    self.cam.error = None;
                    self.cam.asked = false;
                }
            } else if self.cam.on {
                if ui.add(colored_button("⏹ Turn off", C_LIVE)).clicked() {
                    self.cam.on = false;
                }
            } else if ui.add_enabled(in_call, accent_button("📷 Show to the call")).on_disabled_hover_text("Join a call first. Nobody sees you until then.").clicked() {
                self.settings.camera.seen = true;
                self.settings.save();
                self.toggle_camera();
            }
            if let Some((face, w, h, fps, work)) = face.filter(|f| f.1 > 0) {
                let r = ui.label(RichText::new(format!("{w}×{h} · {fps:.0} fps")).size(11.5).color(c_muted()));
                r.on_hover_text(format!("Backgrounds and effects take {work:.0} ms per picture. In the dark, most cameras give fewer pictures per second."));
                if face == Some(false) {
                    ui.label(RichText::new("Looking for your face…").size(11.5).color(c_accent()));
                }
            }
        });
    }

    fn camera_controls(&mut self, ui: &mut Ui, ctx: &egui::Context, s: &mut CameraSettings) {
        // A slider from 0 (or -100) to 100 %.
        let percent = |ui: &mut Ui, label: &str, v: &mut f32, low: f32| {
            ui.label(label);
            let mut p = *v * 100.0;
            ui.spacing_mut().slider_width = 190.0;
            let r = ui.add(egui::Slider::new(&mut p, low..=100.0).fixed_decimals(0).suffix(" %"));
            if r.changed() {
                *v = p / 100.0;
            }
            if r.double_clicked() && low < 0.0 {
                *v = 0.0;
            }
            ui.end_row();
        };
        let grid = |name: &str| egui::Grid::new(name.to_string()).num_columns(2).spacing(vec2(10.0, 5.0)).min_col_width(100.0);

        section_label(ui, "CAMERA");
        let names = self.cam.names.lock().unwrap().clone();
        ui.horizontal(|ui| {
            let list = names.unwrap_or_default();
            let shown = if list.contains(&s.device) { s.device.clone() } else { list.first().cloned().unwrap_or_else(|| "No camera found".into()) };
            egui::ComboBox::from_id_salt("camera").width(250.0).truncate().selected_text(shown.clone()).show_ui(ui, |ui| {
                for n in &list {
                    if ui.selectable_label(*n == shown, n).clicked() {
                        s.device = n.clone();
                        self.cam.error = None;
                    }
                }
            });
            if ui.button("↻").on_hover_text("Look for cameras again").clicked() {
                self.cam.asked = false;
            }
        });
        ui.horizontal(|ui| {
            for h in HEIGHTS {
                ui.selectable_value(&mut s.height, h, format!("{h}p"));
            }
            ui.separator();
            for f in [15, 30, 60] {
                ui.selectable_value(&mut s.fps, f, format!("{f} fps"));
            }
        });
        grid("cam-quality").show(ui, |ui| {
            ui.label("Bitrate");
            ui.spacing_mut().slider_width = 190.0;
            ui.add(egui::Slider::new(&mut s.kbps, KBPS).step_by(100.0).logarithmic(true).suffix(" kbps"));
            ui.end_row();
        });
        ui.checkbox(&mut s.mirror, "Show me to myself as in a mirror").on_hover_text("Others always see you the right way round");

        section_label(ui, "BACKGROUND");
        ui.horizontal(|ui| {
            for (b, label) in [(Background::Real, "My room"), (Background::Blur, "Blurred"), (Background::Color, "Colour"), (Background::Picture, "Picture")] {
                if ui.selectable_label(s.background == b, label).clicked() {
                    s.background = b;
                }
            }
        });
        match s.background {
            Background::Color => {
                ui.horizontal(|ui| {
                    ui.label("Colour");
                    ui.color_edit_button_srgb(&mut s.color);
                });
            }
            Background::Picture => {
                ui.horizontal(|ui| {
                    if let Some(id) = &s.picture {
                        let (r, _) = ui.allocate_exact_size(vec2(80.0, 45.0), Sense::hover());
                        self.paint_pic(ui, r, id);
                    }
                    if ui.button("Choose a picture…").clicked() {
                        self.choose_picture(ctx, Target::CameraBackground);
                    }
                });
            }
            _ => {}
        }
        if s.background != Background::Real {
            grid("cam-back").show(ui, |ui| {
                if s.background == Background::Blur {
                    percent(ui, "How blurred", &mut s.blur, 0.0);
                }
                percent(ui, "Soft edge", &mut s.edge, 0.0);
            });
        }

        section_label(ui, "ON YOUR FACE");
        let mut gone = None;
        for (i, p) in s.props.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, CornerRadius::same(6), c_hover());
                }
                match p.what.strip_prefix("pic:") {
                    Some(id) => self.paint_pic(ui, r.shrink(2.0), id),
                    None => _ = ui.painter().text(r.center(), Align2::CENTER_CENTER, &p.what, people(21.0), c_text()),
                }
                if resp.on_hover_text("Choose something else").clicked() {
                    self.open_picker(Field::Prop(i), r.right_top());
                }
                let label = SPOTS.iter().find(|x| x.0 == p.spot).map_or("", |x| x.1);
                egui::ComboBox::from_id_salt(("spot", i)).width(88.0).selected_text(label).show_ui(ui, |ui| {
                    for (v, l) in SPOTS {
                        ui.selectable_value(&mut p.spot, v, l);
                    }
                });
                ui.spacing_mut().slider_width = 62.0;
                ui.label("Size");
                ui.add(egui::Slider::new(&mut p.size, 0.3..=2.5).show_value(false));
                ui.label("Up");
                ui.add(egui::Slider::new(&mut p.up, -1.0..=1.0).show_value(false));
                if ui.small_button("✖").on_hover_text("Take off").clicked() {
                    gone = Some(i);
                }
            });
        }
        if let Some(i) = gone {
            s.props.remove(i);
        }
        if s.props.len() < MOST_PROPS {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                for (what, spot) in WARDROBE {
                    if ui.add(egui::Button::new(RichText::new(what).font(people(19.0))).frame(false).min_size(vec2(30.0, 30.0))).on_hover_text("Put on").clicked() {
                        s.props.push(Prop { what: what.into(), spot, ..Default::default() });
                    }
                }
            });
            ui.horizontal(|ui| {
                let r = ui.button("Any emoji…");
                if r.clicked() {
                    self.open_picker(Field::Prop(s.props.len()), r.rect.right_top());
                }
                if ui.button("Your own picture…").on_hover_text("Best with a see-through background (PNG)").clicked() {
                    self.choose_picture(ctx, Target::Prop);
                }
            });
        }
        grid("cam-face").show(ui, |ui| {
            percent(ui, "Big eyes", &mut s.eyes, 0.0);
            percent(ui, "Thin or round face", &mut s.round, -100.0);
            percent(ui, "Hide face in pixels", &mut s.pixels, 0.0);
        });

        section_label(ui, "PICTURE");
        grid("cam-picture").show(ui, |ui| {
            percent(ui, "Brightness", &mut s.brightness, -100.0);
            percent(ui, "Contrast", &mut s.contrast, -100.0);
            percent(ui, "Colours", &mut s.color_strength, -100.0);
            percent(ui, "Cool or warm", &mut s.warmth, -100.0);
        });
        ui.horizontal(|ui| {
            let plain = CameraSettings { device: s.device.clone(), seen: s.seen, picture: s.picture.clone(), ..Default::default() };
            if *s != plain && ui.small_button("Everything back to normal").clicked() {
                *s = plain;
            }
        });
        ui.label(RichText::new("Backgrounds and effects are made on this computer. Others only get the finished picture.").size(11.5).color(c_muted()));
    }
}
