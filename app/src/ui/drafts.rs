//! Pictures and files waiting in the message box: added by dropping them on the window, pasting
//! (a copied picture or copied files) or the + button, shown as small previews above the box,
//! each with an ✕, and sent together with the message.

use super::*;
use crate::client::human_size;
use crate::dnd::Dropped;
use egui::Rect;
use std::sync::Mutex;
use std::path::PathBuf;

const THUMB: u32 = 160;
/// Preview size in the strip above the message box.
const CARD: f32 = 84.0;

pub(super) struct DraftFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub image: bool,
    /// Made from the clipboard: deleted again when removed.
    pub temporary: bool,
    thumb: Arc<Mutex<Option<ColorImage>>>,
    tex: Option<egui::TextureHandle>,
}

pub(super) fn is_image(path: &std::path::Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

fn thumbnail(img: image::DynamicImage) -> ColorImage {
    let t = img.thumbnail(THUMB, THUMB).to_rgba8();
    ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw())
}

/// Where pasted pictures are saved before they're sent. Old ones are cleared at start.
pub(super) fn paste_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("hearth").join("pasted")
}

/// A new file for a picture that comes without one: "Pasted image 2026-12-20 14.05.31.png" (local
/// time), made unique if needed.
fn new_paste(what: &str, ext: &str) -> PathBuf {
    let dir = paste_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stamp = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{}-{:02}-{:02} {:02}.{:02}.{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
    };
    let mut path = dir.join(format!("{what} {stamp}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{what} {stamp} ({n}).{ext}"));
        n += 1;
    }
    path
}

pub(super) fn clear_old_pastes() {
    let Ok(dir) = std::fs::read_dir(paste_dir()) else { return };
    for e in dir.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map_or(false, |a| a > Duration::from_secs(86_400));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

impl HearthApp {
    /// Put a file in a channel's message box (not sent until the message is).
    pub(super) fn add_draft(&mut self, ctx: &egui::Context, channel: u32, path: PathBuf, temporary: bool) {
        let Ok(meta) = std::fs::metadata(&path) else { return };
        if !meta.is_file() {
            self.toast(format!("\"{}\" is a folder: only files can be sent.", path.display()));
            return;
        }
        let list = self.drafts.entry(channel).or_default();
        if list.iter().any(|d| d.path == path) {
            return;
        }
        let image = is_image(&path);
        let thumb = Arc::new(Mutex::new(None));
        if image {
            let (t2, p2, c2) = (thumb.clone(), path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let img = image::ImageReader::open(&p2).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok());
                if let Some(img) = img {
                    *t2.lock().unwrap() = Some(thumbnail(img));
                    c2.request_repaint();
                }
            });
        }
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
        list.push(DraftFile { path, name, size: meta.len(), image, temporary, thumb, tex: None });
        // Typing goes on where it was: the message box keeps (or gets) the focus.
        ctx.memory_mut(|m| m.request_focus(emoji::Field::Composer(channel).id()));
    }

    /// A picture from the clipboard: saved as a PNG file and added to the message box.
    pub(super) fn add_pasted_image(&mut self, ctx: &egui::Context, channel: u32, img: &ColorImage) {
        let [w, h] = img.size();
        let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
        let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, rgba) else { return };
        let path = new_paste("Pasted image", "png");
        let saved = std::fs::File::create(&path).map_err(|e| e.to_string()).and_then(|f| {
            use image::ImageEncoder;
            image::codecs::png::PngEncoder::new_with_quality(
                std::io::BufWriter::new(f),
                image::codecs::png::CompressionType::Fast,
                image::codecs::png::FilterType::Adaptive,
            )
            .write_image(buf.as_raw(), w as u32, h as u32, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())
        });
        match saved {
            Ok(()) => self.add_draft(ctx, channel, path, true),
            Err(e) => self.toast(format!("Couldn't use the pasted picture: {e}")),
        }
    }

    /// Something dropped on the window, or taken from the clipboard, goes into a message box.
    pub(super) fn add_dropped(&mut self, ctx: &egui::Context, channel: u32, d: Dropped) {
        match d {
            Dropped::File(f) => self.add_draft(ctx, channel, f, false),
            Dropped::Picture(b) => {
                let ext = image::guess_format(&b).ok().and_then(|f| f.extensions_str().first()).copied().unwrap_or("png");
                let path = new_paste("Picture", ext);
                match std::fs::write(&path, &b) {
                    Ok(()) => self.add_draft(ctx, channel, path, true),
                    Err(e) => self.toast(format!("Couldn't use that picture: {e}")),
                }
            }
            Dropped::Failed(why) => self.toast(why),
        }
    }

    /// Pastes the message box should turn into attachments: a copied picture, or copied files
    /// (which arrive as a list of file addresses). Taken out of the input so the text box
    /// doesn't also paste them as text.
    pub(super) fn take_pastes(&mut self, ctx: &egui::Context, channel: u32) {
        let focus = ctx.memory(|m| m.focused());
        // Text is only for the message box (or when nothing else has the keyboard). A picture
        // can't go anywhere else.
        let here = focus.is_none() || focus == Some(emoji::Field::Composer(channel).id());
        let mut images = Vec::new();
        let mut files = Vec::new();
        let mut stand_in = false;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::PasteImage(img) => {
                    images.push(img.clone());
                    false
                }
                egui::Event::Paste(text) if here && text.lines().all(|l| l.trim().starts_with("file://") || l.trim().is_empty()) => {
                    let paths = crate::dnd::parse_uri_list(text);
                    let keep = paths.is_empty();
                    files.extend(paths);
                    keep
                }
                egui::Event::Paste(text) if here && crate::dnd::stands_for_picture(text) => {
                    stand_in = true;
                    false
                }
                _ => true,
            })
        });
        if stand_in {
            crate::dnd::take_clipboard(true, ctx.clone());
        }
        for img in images {
            self.add_pasted_image(ctx, channel, &img);
        }
        for f in files {
            self.add_draft(ctx, channel, f, false);
        }
    }

    /// Dropped things, and pastes where no message box is on screen: they go to the chat that's
    /// open behind it, which then shows.
    pub(super) fn dropped_upkeep(&mut self, ctx: &egui::Context) {
        // egui gives nothing at all for a clipboard it can't read (a JPEG alone, say): only the
        // key coming up again shows that something was to be pasted.
        let (pasted, up) = ctx.input(|i| {
            let up = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::V, pressed: false, modifiers, .. } if modifiers.command);
            (i.events.iter().any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))), i.events.iter().any(up))
        });
        self.paste_seen |= pasted;
        let chat = self.client.as_ref().map(|c| match self.view {
            MainView::Call(id) => id,
            _ => c.shared.lock().unwrap().current_channel,
        });
        if up && !std::mem::take(&mut self.paste_seen) {
            let focus = ctx.memory(|m| m.focused());
            if focus.is_none() || chat.is_some_and(|c| focus == Some(emoji::Field::Composer(c).id())) {
                crate::dnd::take_clipboard(false, ctx.clone());
            }
        }
        // X11 reports drops through the window, Wayland through Hearth's own listener.
        let mut dropped: Vec<Dropped> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).map(Dropped::File).collect());
        dropped.extend(crate::dnd::take_dropped());
        let showing = self.page.is_none() && self.view != MainView::Stage && self.client.as_ref().is_some_and(|c| c.status() == ConnStatus::Connected);
        let paste = pasted && !showing && ctx.memory(|m| m.focused()).is_none();
        if dropped.is_empty() && !paste {
            return;
        }
        let images = |i: &egui::InputState| i.events.iter().any(|e| matches!(e, egui::Event::PasteImage(_)));
        let Some(ch) = chat.filter(|_| self.page.is_none()) else {
            if !dropped.is_empty() || ctx.input(images) {
                self.toast("Open a chat first, then add pictures or files there.");
            }
            return;
        };
        let before = self.drafts.get(&ch).map_or(0, |d| d.len());
        if paste {
            self.take_pastes(ctx, ch);
        }
        for d in dropped {
            self.add_dropped(ctx, ch, d);
        }
        if self.view == MainView::Stage && self.drafts.get(&ch).map_or(0, |d| d.len()) > before {
            self.view = MainView::Text;
        }
    }

    pub(super) fn remove_draft(&mut self, channel: u32, index: usize) {
        if let Some(list) = self.drafts.get_mut(&channel) {
            if index < list.len() {
                let d = list.remove(index);
                if d.temporary {
                    let _ = std::fs::remove_file(&d.path);
                }
            }
        }
    }

    /// Small previews of what's waiting in the message box, each with an ✕ to take it out.
    pub(super) fn draft_strip(&mut self, ui: &mut Ui, channel: u32) {
        let ctx = ui.ctx().clone();
        let mut remove = None;
        let Some(list) = self.drafts.get_mut(&channel).filter(|l| !l.is_empty()) else { return };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (i, d) in list.iter_mut().enumerate() {
                if d.tex.is_none() {
                    if let Some(img) = d.thumb.lock().unwrap().take() {
                        d.tex = Some(ctx.load_texture(format!("draft-{}", d.path.display()), img, egui::TextureOptions::LINEAR));
                    }
                }
                let (rect, resp) = ui.allocate_exact_size(vec2(CARD, CARD), Sense::hover());
                let p = ui.painter_at(rect);
                p.rect_filled(rect, CornerRadius::same(8), c_input());
                match &d.tex {
                    Some(tex) => {
                        let s = tex.size_vec2();
                        let scale = ((CARD - 6.0) / s.x).min((CARD - 6.0) / s.y);
                        let r = Rect::from_center_size(rect.center(), s * scale);
                        p.image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        let icon = if d.image { "🖼" } else { "📄" };
                        p.text(rect.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, icon, egui::FontId::proportional(26.0), c_muted());
                        let mut short: String = d.name.chars().take(12).collect();
                        if d.name.chars().count() > 12 {
                            short.push('…');
                        }
                        p.text(rect.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, short, egui::FontId::proportional(11.0), c_text());
                    }
                }
                resp.on_hover_text(format!("{} · {}", d.name, human_size(d.size)));
                let x = Rect::from_center_size(rect.right_top() + vec2(-11.0, 11.0), vec2(20.0, 20.0));
                let xr = ui.interact(x, egui::Id::new(("draft-x", channel, i)), Sense::click());
                let fill = if xr.hovered() { C_LIVE } else { Color32::from_black_alpha(170) };
                ui.painter().circle_filled(x.center(), 10.0, fill);
                let (c, r) = (x.center(), 3.6);
                let stroke = Stroke::new(1.8, Color32::WHITE);
                ui.painter().line_segment([c + vec2(-r, -r), c + vec2(r, r)], stroke);
                ui.painter().line_segment([c + vec2(-r, r), c + vec2(r, -r)], stroke);
                if xr.on_hover_text("Remove").clicked() {
                    remove = Some(i);
                }
            }
        });
        ui.add_space(6.0);
        if let Some(i) = remove {
            self.remove_draft(channel, i);
        }
    }

    /// Send what's in a channel's message box: the files, with the text on the first one.
    pub(super) fn send_drafts(&mut self, client: &crate::client::Client, channel: u32, text: String) -> bool {
        let list = self.drafts.remove(&channel).unwrap_or_default();
        if list.is_empty() {
            return false;
        }
        let (text, emojis) = self.with_emojis(&text);
        let mut text = Some((text, emojis));
        for d in list {
            let (text, emojis) = text.take().unwrap_or_default();
            client.upload(d.path, channel, text, emojis);
        }
        true
    }

    /// Shown over the whole window while files are dragged over it.
    pub(super) fn drop_overlay(&self, ctx: &egui::Context) {
        let test = self.screenshot.is_some() && std::env::var_os("HEARTH_TEST_OVERLAY").is_some();
        let dragging = test || crate::dnd::hovering() || ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !dragging || self.client.is_none() {
            return;
        }
        let screen = ctx.content_rect();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop-overlay")));
        p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(150));
        let card = Rect::from_center_size(screen.center(), vec2(360.0, 120.0));
        p.rect_filled(card, CornerRadius::same(14), c_accent_dark());
        p.text(card.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, "📎", egui::FontId::proportional(30.0), Color32::WHITE);
        p.text(card.center() + vec2(0.0, 24.0), Align2::CENTER_CENTER, "Drop to add to your message", egui::FontId::proportional(17.0), Color32::WHITE);
    }
}
