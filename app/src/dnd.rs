//! Files dragged onto the window on Wayland. The window library (winit 0.30) only reports
//! dropped files on X11, so on Wayland Hearth listens itself: it joins the window's own Wayland
//! connection (the way the clipboard library does), takes a drag-and-drop device for each seat,
//! accepts drags that carry files or a picture, and reads them when they're dropped. Pictures on
//! the clipboard that egui can't get at (copied in a browser, say) are read here too.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use wayland_backend::client::Backend;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle};

const URI_LIST: &str = "text/uri-list";

#[derive(Default)]
pub struct Shared {
    /// Files are being dragged over the window right now.
    pub hovering: AtomicBool,
    /// What was dropped (or taken from the clipboard) since the app last looked.
    pub dropped: Mutex<Vec<Dropped>>,
}

#[derive(Debug, PartialEq)]
pub enum Dropped {
    File(PathBuf),
    /// A picture itself, as the bytes of its file.
    Picture(Vec<u8>),
    /// Nothing that can be sent: why.
    Failed(String),
}

impl Shared {
    fn arrived(&self, got: Vec<Dropped>, ctx: &egui::Context) {
        self.dropped.lock().unwrap().extend(got);
        ctx.request_repaint();
    }
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

/// Stop listening. Must happen before the window closes its Wayland connection: a read still
/// going on then would crash the program as it exits.
pub fn stop() {
    STOP.store(true, Ordering::Relaxed);
    if let Some(t) = THREAD.lock().unwrap().take() {
        let _ = t.join();
    }
}

/// Is a file drag over the window right now?
pub fn hovering() -> bool {
    SHARED.get().map_or(false, |s| s.hovering.load(Ordering::Relaxed))
}

/// What was dropped on the window since the last call.
pub fn take_dropped() -> Vec<Dropped> {
    SHARED.get().map(|s| std::mem::take(&mut *s.dropped.lock().unwrap())).unwrap_or_default()
}

/// Start listening on the window's Wayland connection (once). `display` is the `wl_display`
/// pointer from the window's display handle.
pub fn start(display: *mut std::ffi::c_void, ctx: egui::Context) {
    if SHARED.get().is_some() || display.is_null() {
        return;
    }
    let shared = SHARED.get_or_init(|| Arc::new(Shared::default())).clone();
    // The display pointer stays valid for as long as the window exists (the whole run).
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let Ok((globals, mut queue)) = registry_queue_init::<State>(&conn) else {
        crate::settings::log_line("drag and drop: couldn't read the Wayland globals");
        return;
    };
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<WlDataDeviceManager, _, _>(&qh, 1..=3, ()) else {
        crate::settings::log_line("drag and drop: this desktop offers no data device manager");
        return;
    };
    let mut state = State { conn: conn.clone(), manager, devices: Vec::new(), offers: HashMap::new(), current: None, shared, ctx };
    for g in globals.contents().clone_list() {
        if g.interface == WlSeat::interface().name {
            let seat: WlSeat = globals.registry().bind(g.name, g.version.min(5), &qh, ());
            state.devices.push(state.manager.get_data_device(&seat, &qh, ()));
        }
    }
    // Waits a tenth of a second at a time (never inside a blocking read), so stop() is quick.
    let thread = std::thread::Builder::new()
        .name("wayland-dnd".into())
        .spawn(move || {
            use std::os::fd::AsRawFd;
            while !STOP.load(Ordering::Relaxed) {
                if let Err(e) = queue.dispatch_pending(&mut state) {
                    crate::settings::log_line(&format!("drag and drop stopped: {e}"));
                    break;
                }
                let _ = queue.flush();
                let Some(guard) = queue.prepare_read() else { continue };
                let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
                let ready = unsafe { libc::poll(&mut pfd, 1, 100) } > 0;
                if ready && !STOP.load(Ordering::Relaxed) {
                    if let Err(e) = guard.read() {
                        if !matches!(e, wayland_client::backend::WaylandError::Io(ref io) if io.kind() == std::io::ErrorKind::WouldBlock) {
                            crate::settings::log_line(&format!("drag and drop stopped: {e}"));
                            break;
                        }
                    }
                }
                // Not ready: dropping the guard cancels the read.
            }
        })
        .ok();
    *THREAD.lock().unwrap() = thread;
}

struct State {
    conn: Connection,
    manager: WlDataDeviceManager,
    devices: Vec<WlDataDevice>,
    /// Kinds of data each offer carries.
    offers: HashMap<wayland_client::backend::ObjectId, Vec<String>>,
    /// The offer over the window and its kinds, if there's something for the chat in it.
    current: Option<(WlDataOffer, Vec<String>)>,
    shared: Arc<Shared>,
    ctx: egui::Context,
}

impl State {
    fn set_hover(&self, on: bool) {
        if self.shared.hovering.swap(on, Ordering::Relaxed) != on {
            self.ctx.request_repaint();
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for State {
    fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wayland_client::protocol::wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(state: &mut Self, offer: &WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                state.offers.entry(id.id()).or_default();
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                let Some(offer) = id else { return };
                let types = state.offers.get(&offer.id()).cloned().unwrap_or_default();
                if wanted(&types) {
                    let main = if types.iter().any(|t| t == URI_LIST) { Some(URI_LIST) } else { picture_type(&types) };
                    offer.accept(serial, main.map(String::from));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                    state.current = Some((offer, types));
                    state.set_hover(true);
                } else {
                    offer.accept(serial, None);
                }
            }
            wl_data_device::Event::Leave => {
                if let Some((offer, _)) = state.current.take() {
                    state.offers.remove(&offer.id());
                    offer.destroy();
                }
                state.set_hover(false);
            }
            wl_data_device::Event::Drop => {
                state.set_hover(false);
                let Some((offer, types)) = state.current.take() else { return };
                state.offers.remove(&offer.id());
                // The dragging program writes what's asked for now; read it off this thread.
                let (shared, ctx, conn) = (state.shared.clone(), state.ctx.clone(), state.conn.clone());
                std::thread::spawn(move || {
                    let got = make_of(&types, |t| {
                        let (reader, writer) = std::io::pipe().ok()?;
                        offer.receive(t.into(), writer.as_fd());
                        let _ = conn.flush();
                        drop(writer);
                        let mut b = Vec::new();
                        reader.take(MAX_PICTURE).read_to_end(&mut b).ok()?;
                        Some(b)
                    });
                    if offer.version() >= 3 {
                        offer.finish();
                    }
                    offer.destroy();
                    let _ = conn.flush();
                    shared.arrived(got, &ctx);
                });
            }
            wl_data_device::Event::Selection { id } => {
                // Clipboard offers: not ours to read (egui does that); just forget them.
                if let Some(o) = id {
                    state.offers.remove(&o.id());
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

/// Kinds of picture that can be sent, the ones kept best first.
const PICTURES: [&str; 5] = ["image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp"];
/// Largest picture taken from another program or fetched from a page.
const MAX_PICTURE: u64 = 64 * 1024 * 1024;

/// Which of the kinds on offer is a picture itself. (Chromium names dragged ones as a file.)
fn picture_type(types: &[String]) -> Option<&str> {
    let named = |t: &&String| {
        let t = t.to_ascii_lowercase();
        t.starts_with("application/octet-stream;name=") && [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"].iter().any(|e| t.trim_end_matches('"').ends_with(e))
    };
    PICTURES.iter().find_map(|p| types.iter().find(|t| t == p)).or_else(|| types.iter().find(named)).map(|t| t.as_str())
}

/// Whether a drag carries something for the chat.
fn wanted(types: &[String]) -> bool {
    types.iter().any(|t| t == URI_LIST) || picture_type(types).is_some()
}

fn web_address(s: &str) -> bool {
    let l = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://")) && !s.contains(char::is_whitespace)
}

/// Where the picture in a piece of a web page is.
fn picture_in_html(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let tag = low.find("<img")?;
    let end = low[tag..].find('>').map_or(low.len(), |e| tag + e);
    let at = tag + low[tag..end].find(" src=")? + 5;
    let quote = html[at..].chars().next()?;
    let src = match quote {
        '"' | '\'' => html[at + 1..].split(quote).next()?,
        _ => html[at..end].split_whitespace().next()?,
    };
    let src = src.replace("&amp;", "&");
    (web_address(&src) || src.starts_with("data:image/")).then_some(src)
}

fn is_picture(b: &[u8]) -> bool {
    image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().is_ok_and(|r| r.into_dimensions().is_ok())
}

/// Get a picture from its address, for a browser that gives only that.
fn fetch(address: &str) -> Option<Vec<u8>> {
    if let Some(data) = address.strip_prefix("data:image/") {
        use base64::Engine;
        return base64::engine::general_purpose::STANDARD.decode(data.split_once(";base64,")?.1.trim()).ok();
    }
    let out = std::process::Command::new("curl")
        .args(["-fsSL", "--proto", "=http,https", "--proto-redir", "=http,https", "--max-time", "20", "--max-filesize"])
        .arg(MAX_PICTURE.to_string())
        .args(["-A", "Mozilla/5.0 (X11; Linux x86_64)", "-H", "Accept: image/png,image/jpeg,image/webp,image/gif,image/*;q=0.5", "--url", address])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// What can be made of something dropped or pasted: `types` are the kinds on offer and `read`
/// gets one of them. Files first, then the picture itself, then the picture at its address.
fn make_of(types: &[String], read: impl Fn(&str) -> Option<Vec<u8>>) -> Vec<Dropped> {
    let text = |t: &str| types.iter().find(|x| x.split(';').next() == Some(t)).and_then(|t| read(t)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let uris = text(URI_LIST);
    let files = parse_uri_list(&uris);
    if !files.is_empty() {
        return files.into_iter().map(Dropped::File).collect();
    }
    if let Some(b) = picture_type(types).and_then(&read).filter(|b| is_picture(b)) {
        return vec![Dropped::Picture(b)];
    }
    let address = picture_in_html(&text("text/html")).or_else(|| uris.lines().map(str::trim).find(|l| web_address(l)).map(String::from));
    vec![match address {
        Some(a) => match fetch(&a).filter(|b| is_picture(b)) {
            Some(b) => Dropped::Picture(b),
            None => Dropped::Failed("Couldn't get a picture from that page. Save it first, then add the file.".into()),
        },
        None => Dropped::Failed("Only pictures and files can be added here.".into()),
    }]
}

/// Whether pasted text only stands in for a picture: browsers put a bit of the page (or the
/// address) next to a picture they copy, and that's what comes first.
pub fn stands_for_picture(text: &str) -> bool {
    let t = text.trim();
    if !t.starts_with('<') && !web_address(t) {
        return false;
    }
    let types = clipboard_types();
    let plain = types.iter().any(|t| t.starts_with("text/plain") || t == "UTF8_STRING");
    if plain { web_address(t) && picture_type(&types).is_some() } else { picture_type(&types).is_some() || picture_in_html(t).is_some() }
}

fn clipboard_types() -> Vec<String> {
    use wl_clipboard_rs::paste::{get_mime_types_ordered, ClipboardType, Seat};
    get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified).unwrap_or_default()
}

/// Take what's on the clipboard, in the background; it arrives like something dropped. Text is
/// left alone unless `anyway` (it only stands in for a picture).
pub fn take_clipboard(anyway: bool, ctx: egui::Context) {
    let Some(shared) = SHARED.get().cloned() else { return };
    std::thread::spawn(move || {
        use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};
        let types = clipboard_types();
        if types.is_empty() || (!anyway && types.iter().any(|t| t.starts_with("text/plain") || t == "UTF8_STRING")) {
            return;
        }
        let got = make_of(&types, |t| {
            let (pipe, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(t)).ok()?;
            let mut b = Vec::new();
            pipe.take(MAX_PICTURE).read_to_end(&mut b).ok()?;
            Some(b)
        });
        shared.arrived(got, &ctx);
    });
}

/// Paths from a `text/uri-list` (or a plain list of paths), skipping anything that isn't a
/// local file.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| if l.starts_with("file://") { crate::client::uri_to_path(l) } else if l.starts_with('/') { Some(PathBuf::from(l)) } else { None })
        .filter(|p| p.is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut b = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(3, 2).write_to(&mut b, image::ImageFormat::Png).unwrap();
        b.into_inner()
    }

    fn types(t: &[&str]) -> Vec<String> {
        t.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn a_picture_from_a_browser_is_the_picture() {
        let t = types(&["text/x-moz-url", "text/uri-list", "text/html", "image/bmp", "image/png"]);
        assert!(wanted(&t));
        let got = make_of(&t, |t| match t {
            "text/uri-list" => Some(b"https://x.invalid/page\r\n".to_vec()),
            "image/png" => Some(png()),
            _ => None,
        });
        assert_eq!(got, [Dropped::Picture(png())]);
        assert_eq!(picture_type(&types(&["text/html", "application/octet-stream;name=\"cat.JPG\""])), Some("application/octet-stream;name=\"cat.JPG\""));
        assert!(!wanted(&types(&["text/html", "text/plain"])), "a piece of text isn't for dropping");
    }

    #[test]
    fn files_come_before_pictures() {
        let f = std::env::temp_dir().join(format!("hearth-drop-{}.png", std::process::id()));
        std::fs::write(&f, png()).unwrap();
        let got = make_of(&types(&["image/png", "text/uri-list"]), |t| Some(if t == "text/uri-list" { format!("file://{}\r\n", f.display()).into_bytes() } else { png() }));
        assert_eq!(got, [Dropped::File(f.clone())]);
        let _ = std::fs::remove_file(f);
        // Something that only says it's a picture, and nothing else to go by.
        assert!(matches!(make_of(&types(&["image/png"]), |_| Some(b"no".to_vec()))[..], [Dropped::Failed(_)]));
    }

    #[test]
    fn finds_the_picture_in_a_bit_of_page() {
        let find = |h: &str| picture_in_html(h);
        assert_eq!(find("<meta charset=utf-8><a href='https://a/b'><IMG alt=\"x\" src=\"https://a/c.png?x=1&amp;y=2\"></a>").as_deref(), Some("https://a/c.png?x=1&y=2"));
        assert_eq!(find("<img src='http://a/c.png'>").as_deref(), Some("http://a/c.png"));
        assert_eq!(find("<img src=https://a/c.png width=3>").as_deref(), Some("https://a/c.png"));
        assert_eq!(find("<img src=\"file:///etc/passwd\">"), None);
        assert_eq!(find("<b>é</b> <img src=\"--output\">"), None);
        assert_eq!(find("<p>hello</p>"), None);
        use base64::Engine;
        let data = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png()));
        assert_eq!(fetch(&data), Some(png()));
    }
}
