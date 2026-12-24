//! The channel list folded to a narrow strip: the server's initials, abbreviated channels, only
//! the pictures of the people in calls, and the bottom buttons stacked on top of each other.
//! Everything says its full name when the mouse is on it.

use super::*;
use egui::{pos2, Rect};

/// Width of the strip.
pub(super) const STRIP_W: f32 = 64.0;
/// In windows shorter than this the buttons go two to a row, leaving room for channels.
const SHORT_WINDOW: f32 = 640.0;
const GAP: f32 = 4.0;

/// A button: what it looks like and what it does.
struct Tool {
    icon: &'static str,
    tip: String,
    fill: Option<Color32>,
    on: bool,
    act: Act,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Camera,
    Mic,
    Deafen,
    /// Draws itself (it has its own menu).
    Soundboard,
    Music,
    Share,
    StopShare,
    /// The screen picker is open.
    CancelShare,
    Quality,
    Leave,
    Notifications,
    Settings,
    ServerSettings,
    Invite,
    Guests,
}

fn tool(icon: &'static str, tip: &str, act: Act) -> Tool {
    Tool { icon, tip: tip.to_string(), fill: None, on: false, act }
}

/// How many buttons go side by side, and their size.
fn tool_grid(short_window: bool) -> (usize, egui::Vec2) {
    if short_window {
        (2, vec2(26.0, 26.0))
    } else {
        (1, vec2(44.0, 28.0))
    }
}

/// Short names for a list of channels: initials for several words ("clips-and-pics" → CAP), the
/// first letters for one ("general" → gen). No two are the same.
fn abbreviations(names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let short: String = match words[..] {
            // Nothing but signs or emoji.
            [] => name.trim().chars().take(2).collect(),
            [w] => w.chars().take(3).collect(),
            _ => words.iter().take(3).filter_map(|w| w.chars().next()).flat_map(|c| c.to_uppercase()).collect(),
        };
        let mut pick = if short.is_empty() { "?".to_string() } else { short.clone() };
        if out.contains(&pick) {
            // Taken: end with a later letter of the name instead ("gen" → "geh"), or a number.
            let two: String = short.chars().take(2).collect();
            let letters = words.concat();
            pick = letters
                .chars()
                .skip(3)
                .map(|c| format!("{two}{c}"))
                .chain((2..).map(|n| format!("{two}{n}")))
                .find(|p| !out.contains(p))
                .unwrap_or(short);
        }
        out.push(pick);
    }
    out
}

impl HearthApp {
    pub(super) fn set_sidebar_collapsed(&mut self, collapsed: bool) {
        self.settings.sidebar_collapsed = collapsed;
        self.sidebar_dirty = false;
        self.settings.save();
    }

    pub(super) fn server_strip(&mut self, ui: &mut Ui) {
        let Some(client) = self.client.clone() else { return };
        let (server_name, channels, current, unread, members, me, is_admin, guest_list) = {
            let s = client.shared.lock().unwrap();
            (s.server_name.clone(), s.channels.clone(), s.current_channel, s.unread.clone(), s.members.clone(), s.me, s.is_admin, s.settings.features >= 2)
        };
        let addr = client.addr.clone();
        let short_window = ui.available_height() < SHORT_WINDOW;
        self.strip_tools(ui, &client, me, short_window);

        // The server, under the same initials as in the server list on the left.
        let label = self.settings.saved.iter().find(|s| s.addr == addr).map(|s| s.label.clone()).unwrap_or_else(|| server_name.clone());
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = GAP;
            ui.add_space(8.0);
            if icon_button(ui, "»", vec2(44.0, 24.0), None, false).on_hover_text("Expand the channel list").clicked() {
                self.set_sidebar_collapsed(false);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
            let icon = match self.look_draft.as_ref() {
                Some(d) => d.icon.clone(),
                None => client.shared.lock().unwrap().settings.icon.clone(),
            };
            self.server_icon(ui, rect, 12.0, icon.as_deref(), &label, c_accent_dark());
            resp.on_hover_text(format!("{server_name}\n{addr}{}", if is_admin { "\nYou're the host" } else { "" }));
        });
        let mut tools = Vec::new();
        if is_admin {
            tools.push(tool("⚙", "Server settings", Act::ServerSettings));
        }
        if guest_list {
            tools.push(tool("👥", if is_admin { "Guests: who can get in, and codes" } else { "Your devices on this server" }, Act::Guests));
        }
        let tip = if is_admin && guest_list { "Invite: make a code for a friend" } else { "Invite: copy the address to invite people" };
        tools.push(tool("✉", tip, Act::Invite));
        let (cols, size) = tool_grid(short_window);
        ui.add_space(GAP);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            self.tool_rows(ui, &client, tools, cols, size);
        });
        ui.add_space(4.0);
        line(ui);

        let (mut watch, mut popup, mut join) = (None, None, None);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = GAP;
                ui.add_space(6.0);
                let of = |kind: ChannelKind| channels.iter().filter(|c| c.kind == kind).collect::<Vec<_>>();
                let text = of(ChannelKind::Text);
                let short = abbreviations(&text.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());
                for (ch, short) in text.iter().zip(short) {
                    let selected = ch.id == current && self.view == MainView::Text;
                    let count = unread.get(&ch.id).copied().unwrap_or(0);
                    if channel_tile(ui, "#", &short, selected, count).on_hover_text(format!("# {}", ch.name)).clicked() {
                        let mut s = client.shared.lock().unwrap();
                        s.current_channel = ch.id;
                        s.unread.remove(&ch.id);
                        self.view = MainView::Text;
                    }
                }
                ui.add_space(4.0);
                line(ui);
                ui.add_space(4.0);
                let voice = of(ChannelKind::Voice);
                let short = abbreviations(&voice.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());
                for (ch, short) in voice.iter().zip(short) {
                    let selected = self.view == MainView::Call(ch.id);
                    let count = unread.get(&ch.id).copied().unwrap_or(0);
                    let resp = channel_tile(ui, "🔊", &short, selected, count).on_hover_text(format!("🔊 {}\nDouble-click to join", ch.name));
                    if resp.clicked() {
                        client.shared.lock().unwrap().unread.remove(&ch.id);
                        self.view = MainView::Call(ch.id);
                    }
                    if resp.double_clicked() && self.my_call != Some(ch.id) {
                        join = Some(ch.id);
                    }
                    for m in members.values().filter(|m| m.call == Some(ch.id)) {
                        let level = self.talk_level(&client, m.id, me);
                        let state = if m.device == crate::music::DEVICE { "" } else if m.deafened { " (deafened)" } else if m.muted { " (muted)" } else { "" };
                        let resp = self.avatar(ui, &m.profile, 32.0, level).on_hover_text(format!("{}{state}", m.name()));
                        if (m.deafened || m.muted) && m.device != crate::music::DEVICE {
                            let c = resp.rect.right_bottom() - vec2(4.0, 4.0);
                            ui.painter().circle_filled(c, 8.5, c_side());
                            ui.painter().text(c, Align2::CENTER_CENTER, if m.deafened { "🎧" } else { "🔇" }, FontId::proportional(11.0), C_LIVE);
                        }
                        if resp.clicked() {
                            popup = Some(m.id);
                        }
                        if m.stream.is_some() && stream_tile(ui, m.name(), m.id == me).clicked() && m.id != me {
                            watch = Some(m.id);
                        }
                    }
                }
                // Sharing without being in a call: whose screen it is only shows on hover.
                for m in members.values().filter(|m| m.call.is_none() && m.stream.is_some()) {
                    if stream_tile(ui, m.name(), m.id == me).clicked() && m.id != me {
                        watch = Some(m.id);
                    }
                }
                ui.add_space(6.0);
            });
        });
        if let Some(u) = watch {
            self.watch(u);
        }
        if let Some(u) = popup {
            self.member_popup = Some(u);
        }
        if let Some(ch) = join {
            self.join_call(&client, ch);
        }
    }

    /// The bottom of the strip: call controls (in a call), your picture, settings.
    pub(super) fn strip_tools(&mut self, ui: &mut Ui, client: &Client, me: u32, short_window: bool) {
        let mut call = Vec::new();
        // The call screen has these buttons already.
        if self.my_call.is_some() && !self.on_call_screen() {
            let mic = if self.muted { ("🔇", "Unmute") } else { ("🎤", "Mute") };
            call.push(Tool { on: self.muted, ..tool(mic.0, mic.1, Act::Mic) });
            call.push(Tool { on: self.deafened, ..tool("🎧", if self.deafened { "Undeafen" } else { "Deafen (hear nothing)" }, Act::Deafen) });
            call.push(tool("🎵", "", Act::Soundboard));
            if !client.is_dm() {
                call.push(Tool { on: self.music_win.open, ..tool("🎶", "Music: play songs from YouTube to everyone in the call", Act::Music) });
            }
            call.push(Tool { on: self.cam.on, ..tool("📷", if self.cam.on { "Turn your camera off" } else { "Show your camera to the call" }, Act::Camera) });
            match self.share.as_ref().map(|s| s.phase()) {
                Some(SharePhase::Live) => {
                    call.push(Tool { fill: Some(C_LIVE), ..tool("⏹", "Stop sharing your screen", Act::StopShare) });
                    call.push(tool("📺", "Stream quality", Act::Quality));
                }
                Some(_) => call.push(tool("✖", "Pick a screen in the picker window. Click here to cancel.", Act::CancelShare)),
                None => call.push(Tool { fill: Some(c_accent()), ..tool("🖥", "Share screen", Act::Share) }),
            }
            call.push(Tool { fill: Some(C_LIVE), ..tool("✆", "Leave the call", Act::Leave) });
        }
        let mut own = Vec::new();
        if self.my_call.is_none() {
            own.push(tool("🔔", "Notifications", Act::Notifications));
        }
        own.push(tool("⚙", "Settings", Act::Settings));

        let (cols, size) = tool_grid(short_window);
        let rows = |n: usize| n.div_ceil(cols) as f32 * (size.y + GAP);
        let height = 16.0 + if self.my_call.is_none() { 0.0 } else { 16.0 + GAP + rows(call.len()) } + 34.0 + GAP + rows(own.len());
        egui::Panel::bottom("me-strip")
            .exact_size(height)
            .frame(Frame::new().fill(over(c_panel())).inner_margin(Margin::symmetric(4, 8)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                ui.vertical_centered(|ui| {
                    if let Some(id) = self.my_call {
                        let (name, ping) = {
                            let s = client.shared.lock().unwrap();
                            (s.channels.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_default(), s.ping_ms)
                        };
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
                        let text = ping.map(|p| format!("{p} ms")).unwrap_or_else(|| "call".into());
                        let g = ui.painter().layout_no_wrap(text, FontId::proportional(10.5), C_GREEN);
                        let left = rect.center().x - (g.size().x + 9.0) / 2.0;
                        ui.painter().circle_filled(pos2(left + 3.0, rect.center().y), 3.0, C_GREEN);
                        ui.painter().galley(pos2(left + 9.0, rect.center().y - g.size().y / 2.0), g, C_GREEN);
                        resp.on_hover_text(format!("In a call: {name}"));
                    }
                });
                self.tool_rows(ui, client, call, cols, size);
                ui.vertical_centered(|ui| {
                    let p = self.settings.profile.clone();
                    let level = self.talk_level(client, me, me);
                    if self.avatar(ui, &p, 34.0, level).on_hover_text(format!("{}\nEdit profile", p.name)).clicked() {
                        self.open_profile();
                    }
                });
                self.tool_rows(ui, client, own, cols, size);
            });
    }

    fn tool_rows(&mut self, ui: &mut Ui, client: &Client, tools: Vec<Tool>, cols: usize, size: egui::Vec2) {
        let ctx = ui.ctx().clone();
        let mut act = None;
        for row in tools.chunks(cols) {
            ui.horizontal(|ui| {
                let w = row.len() as f32 * (size.x + GAP) - GAP;
                ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                for t in row {
                    if t.act == Act::Soundboard {
                        ui.scope(|ui| {
                            ui.spacing_mut().button_padding = vec2(2.0, 2.0);
                            self.soundboard_button(ui, &ctx, false, size);
                        });
                    } else if icon_button(ui, t.icon, size, t.fill, t.on).on_hover_text(&t.tip).clicked() {
                        act = Some(t.act);
                    }
                }
            });
        }
        let Some(act) = act else { return };
        match act {
            Act::Mic => {
                self.toggle_mute(client);
            }
            Act::Deafen => {
                self.toggle_deafen(client);
            }
            Act::Camera => self.toggle_camera(),
            Act::Music => self.music_win.open = !self.music_win.open,
            Act::StopShare | Act::CancelShare => {
                if let Some(s) = self.share.take() {
                    s.stop();
                }
            }
            Act::Share | Act::Quality => self.show_golive = true,
            Act::Leave => self.leave_call(client),
            Act::Notifications => self.open_settings(SettingsTab::Notifications),
            Act::Settings => self.open_settings(if self.my_call.is_some() { SettingsTab::Audio } else { SettingsTab::Account }),
            Act::ServerSettings => self.server_draft = Some(ServerDraft::default()),
            Act::Invite => {
                let code = {
                    let s = client.shared.lock().unwrap();
                    s.is_admin && s.settings.features >= 2
                };
                self.invite_here(&ctx, &client.addr, code);
            }
            Act::Guests => self.open_guests(false),
            Act::Soundboard => {}
        }
    }
}

fn line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(0x34, 0x36, 0x3d));
}

fn icon_button(ui: &mut Ui, icon: &str, size: egui::Vec2, fill: Option<Color32>, on: bool) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(2.0, 2.0);
        ui.spacing_mut().interact_size.y = size.y;
        let mut text = RichText::new(icon).size(15.0);
        if fill.is_some() {
            text = text.color(Color32::WHITE);
        }
        let mut b = egui::Button::new(text).min_size(size).selected(on);
        if let Some(f) = fill {
            b = b.fill(f);
        }
        ui.add(b)
    })
    .inner
}

/// An abbreviated channel: its kind's sign and short name, with a red count of unread messages.
fn channel_tile(ui: &mut Ui, icon: &str, short: &str, selected: bool, unread: u32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(52.0, 32.0), Sense::click());
    let p = ui.painter();
    let fill = if selected { c_hover() } else if resp.hovered() { c_card() } else { Color32::TRANSPARENT };
    p.rect_filled(rect, CornerRadius::same(8), fill);
    let color = if selected || unread > 0 { c_text() } else { c_muted() };
    let sign = p.layout_no_wrap(icon.to_string(), FontId::proportional(11.0), c_muted());
    let name = p.layout_no_wrap(short.to_string(), FontId::proportional(13.5), color);
    let x = rect.center().x - (sign.size().x + 3.0 + name.size().x) / 2.0;
    let name_x = x + sign.size().x + 3.0;
    p.galley(pos2(x, rect.center().y - sign.size().y / 2.0), sign, c_muted());
    p.galley(pos2(name_x, rect.center().y - name.size().y / 2.0), name, color);
    if unread > 0 {
        let c = rect.right_top() + vec2(-6.0, 7.0);
        p.circle_filled(c, 8.0, C_LIVE);
        p.text(c, Align2::CENTER_CENTER, unread.min(99).to_string(), FontId::proportional(9.5), Color32::WHITE);
    }
    resp
}

/// Someone's shared screen, under their picture.
fn stream_tile(ui: &mut Ui, name: &str, mine: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(44.0, 18.0), Sense::click());
    let p = ui.painter();
    let r = Rect::from_center_size(rect.center(), vec2(if resp.hovered() { 40.0 } else { 36.0 }, 17.0));
    p.rect_filled(r, CornerRadius::same(4), C_LIVE);
    p.text(r.center(), Align2::CENTER_CENTER, "LIVE", FontId::proportional(10.0), Color32::WHITE);
    resp.on_hover_text(if mine { "You're sharing your screen".to_string() } else { format!("{name}'s screen: click to watch") })
}

#[cfg(test)]
mod tests {
    use super::abbreviations;

    #[test]
    fn channels_get_short_names_that_differ() {
        assert_eq!(abbreviations(&["general", "clips-and-pics", "files"]), ["gen", "CAP", "fil"]);
        assert_eq!(abbreviations(&["general", "gentle", "genesis"]), ["gen", "get", "gee"]);
        assert_eq!(abbreviations(&["game one", "great-ones", "Go"]), ["GO", "GOa", "Go"]);
        assert_eq!(abbreviations(&["abc", "abc", "abc"]), ["abc", "ab2", "ab3"]);
        assert_eq!(abbreviations(&["🎮", "", "été"]), ["🎮", "?", "été"]);
        // Long lists of look-alikes stay distinct.
        let names: Vec<String> = (0..40).map(|i| format!("room{i}")).collect();
        let short = abbreviations(&names.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        assert_eq!(short.iter().collect::<std::collections::HashSet<_>>().len(), 40);
    }
}
