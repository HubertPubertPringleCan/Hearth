//! Files dragged onto the window on Wayland. The window library (winit 0.30) only reports
//! dropped files on X11, so on Wayland Hearth listens itself: it joins the window's own Wayland
//! connection (the way the clipboard library does), takes a drag-and-drop device for each seat,
//! accepts drags that carry files (`text/uri-list`) and reads the file list when they're dropped.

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
    /// Files dropped since the app last looked.
    pub dropped: Mutex<Vec<PathBuf>>,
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

/// Files dropped on the window since the last call.
pub fn take_dropped() -> Vec<PathBuf> {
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
    /// The offer over the window, if it carries files.
    current: Option<WlDataOffer>,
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
                let files = state.offers.get(&offer.id()).map_or(false, |m| m.iter().any(|t| t == URI_LIST));
                if files {
                    offer.accept(serial, Some(URI_LIST.into()));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                    state.current = Some(offer);
                    state.set_hover(true);
                } else {
                    offer.accept(serial, None);
                }
            }
            wl_data_device::Event::Leave => {
                if let Some(offer) = state.current.take() {
                    state.offers.remove(&offer.id());
                    offer.destroy();
                }
                state.set_hover(false);
            }
            wl_data_device::Event::Drop => {
                state.set_hover(false);
                let Some(offer) = state.current.take() else { return };
                state.offers.remove(&offer.id());
                let Ok((mut reader, writer)) = std::io::pipe() else { return };
                offer.receive(URI_LIST.into(), writer.as_fd());
                let _ = state.conn.flush();
                drop(writer);
                // The dragging program writes the list now; read it off this thread.
                let (shared, ctx, conn) = (state.shared.clone(), state.ctx.clone(), state.conn.clone());
                std::thread::spawn(move || {
                    let mut text = String::new();
                    let _ = reader.read_to_string(&mut text);
                    if offer.version() >= 3 {
                        offer.finish();
                    }
                    offer.destroy();
                    let _ = conn.flush();
                    let paths: Vec<PathBuf> = parse_uri_list(&text);
                    if !paths.is_empty() {
                        shared.dropped.lock().unwrap().extend(paths);
                        ctx.request_repaint();
                    }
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
