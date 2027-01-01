//! Keeping a small window over a game, and knowing that a game is being played.
//!
//! On Wayland no program can put itself on top or choose its place. KDE has a way for its own
//! panels and notifications (the `plasma_shell` protocol), and Hearth's window takes it while it's
//! the game bar: as a "critical notification" it's above everything, games that fill the screen
//! too, and never takes the keyboard from them. Elsewhere the window only asks to be on top.
//!
//! Which window is in front comes from KWin: a small script in it tells Hearth, over D-Bus, when
//! another window comes to the front, fills the screen or closes. On other desktops Hearth looks
//! every few seconds whether Steam has a game running.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::{wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_plasma::plasma_shell::client::org_kde_plasma_shell::{self, OrgKdePlasmaShell};
use wayland_protocols_plasma::plasma_shell::client::org_kde_plasma_surface::{self, OrgKdePlasmaSurface, Role};

/// Hearth's window, as KDE's shell sees it.
struct Shell {
    conn: Connection,
    queue: EventQueue<Heard>,
    surface: OrgKdePlasmaSurface,
    heard: Heard,
}

/// Where the pointer is in the window. egui knows that too, but not whether it was told before or
/// after the window last moved; on a connection of its own, that's certain.
#[derive(Default)]
struct Heard {
    mouse: Option<WlPointer>,
    pointer: Option<[f32; 2]>,
}

impl Dispatch<WlSeat, ()> for Heard {
    fn event(s: &mut Self, seat: &WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: wayland_client::WEnum::Value(c) } = e {
            let has = c.contains(wl_seat::Capability::Pointer);
            if has != s.mouse.is_some() {
                s.mouse = has.then(|| seat.get_pointer(qh, ()));
                s.pointer = None;
            }
        }
    }
}
impl Dispatch<WlPointer, ()> for Heard {
    fn event(s: &mut Self, _: &WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Motion { surface_x: x, surface_y: y, .. } | wl_pointer::Event::Enter { surface_x: x, surface_y: y, .. } = e {
            s.pointer = Some([x as f32, y as f32]);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Heard {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<OrgKdePlasmaShell, ()> for Heard {
    fn event(_: &mut Self, _: &OrgKdePlasmaShell, _: org_kde_plasma_shell::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<OrgKdePlasmaSurface, ()> for Heard {
    fn event(_: &mut Self, _: &OrgKdePlasmaSurface, _: org_kde_plasma_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

static SHELL: Mutex<Option<Shell>> = Mutex::new(None);

/// A window on the desktop.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Seen {
    pub id: String,
    pub pid: i32,
    pub class: String,
    pub title: String,
    pub full: bool,
    /// The screen it's on: left, top, width, height.
    pub out: [f32; 4],
    /// Filled in here: what it's known by, if it looks like a game.
    #[serde(skip)]
    pub game: Option<Game>,
    /// Filled in here: the program's file.
    #[serde(skip)]
    pub program: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Game {
    pub key: String,
    pub name: String,
}

/// What's known about the other windows.
#[derive(Clone, Debug, Default)]
pub struct Desk {
    pub windows: BTreeMap<String, Seen>,
    pub front: String,
    /// Goes up each time another window comes to the front.
    pub turns: u64,
    /// Hearth's own window, when it was last a normal one: place and screen.
    pub own: Option<([f32; 2], [f32; 4])>,
    /// Where it is right now, bar or not.
    pub now: Option<[f32; 2]>,
}

static DESK: Mutex<Desk> = Mutex::new(Desk { windows: BTreeMap::new(), front: String::new(), turns: 0, own: None, now: None });
static CTX: OnceLock<egui::Context> = OnceLock::new();
/// Shrink as soon as one of these comes to the front (asked by game mode, every frame): what the
/// user said is a game, and what isn't one.
static WANT: Mutex<Option<(Vec<String>, Vec<String>)>> = Mutex::new(None);
/// It was in the tray when a game came to the front.
static WAS_HIDDEN: AtomicBool = AtomicBool::new(false);
/// The window is the game bar now.
static OVER: AtomicBool = AtomicBool::new(false);

pub fn desk() -> Desk {
    DESK.lock().unwrap().clone()
}

pub fn take_was_hidden() -> bool {
    WAS_HIDDEN.swap(false, Ordering::Relaxed)
}

pub fn want(lists: Option<(Vec<String>, Vec<String>)>) {
    *WANT.lock().unwrap() = lists;
}

impl Seen {
    /// What a window is known by in the settings.
    pub fn key(&self) -> String {
        match &self.game {
            Some(g) => g.key.clone(),
            None if !self.program.is_empty() => self.program.clone(),
            None => self.class.clone(),
        }
    }

    pub fn name(&self) -> String {
        let name = match &self.game {
            Some(g) => &g.name,
            None if !self.title.is_empty() => &self.title,
            None => &self.class,
        };
        name.chars().take(60).collect()
    }

    /// Is this a game, going by what was found out and what the user said?
    pub fn counts(&self, yes: &[String], no: &[String]) -> bool {
        let key = self.key();
        !no.contains(&key) && (yes.contains(&key) || self.game.is_some())
    }
}

/// Programs that are started like games but aren't: launchers and what comes with them.
const LAUNCHERS: [&str; 17] = [
    "steam", "steamwebhelper", "steam.exe", "lutris", "heroic", "bottles", "explorer.exe", "epicgameslauncher.exe", "battle.net.exe", "eadesktop.exe", "ealauncher.exe", "galaxyclient.exe",
    "ubisoftconnect.exe", "upc.exe", "rockstarservice.exe", "launcher.exe", "winecfg.exe",
];

/// What game a window belongs to. `env` and `args` are the program's variables and command line.
fn game_of(class: &str, title: &str, full: bool, program: &str, args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Option<Game> {
    let file = |p: &str| p.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    // Programs for Windows: what Wine runs is in the command line.
    let exe = args.iter().take(4).map(|a| file(a)).find(|a| a.to_lowercase().ends_with(".exe"));
    let what = exe.clone().unwrap_or_else(|| file(program));
    if LAUNCHERS.contains(&what.to_lowercase().as_str()) || LAUNCHERS.contains(&class.to_lowercase().as_str()) {
        return None;
    }
    let plain = |s: &str| s.trim_end_matches(".exe").trim_end_matches(".x86_64").to_string();
    let name = [title.trim(), &plain(&what), class].into_iter().find(|s| !s.is_empty()).unwrap_or("Game").to_string();
    let number = |v: Option<String>| v.filter(|n| n.len() <= 20 && n.chars().all(|c| c.is_ascii_digit()) && n.trim_start_matches('0') != "");
    let steam = number(class.strip_prefix("steam_app_").map(String::from)).or_else(|| number(env("SteamAppId"))).or_else(|| number(env("SteamGameId")));
    if let Some(n) = steam {
        return Some(Game { key: format!("steam:{n}"), name });
    }
    let started_by = ["LUTRIS_GAME_UUID", "HEROIC_APP_NAME", "GAMESCOPE_WAYLAND_DISPLAY"].iter().any(|v| env(v).is_some_and(|v| !v.is_empty()));
    let known = started_by || class == "gamescope" || class.starts_with("Minecraft") || program.contains("/steamapps/common/");
    // Anything for Windows that fills the screen.
    (known || (exe.is_some() && full)).then(|| Game { key: plain(&what).to_lowercase(), name })
}

fn look_at(w: &mut Seen) {
    let dir = std::path::PathBuf::from(format!("/proc/{}", w.pid));
    let split = |f: &str| -> Vec<String> {
        let b = if w.pid > 0 { std::fs::read(dir.join(f)).unwrap_or_default() } else { Vec::new() };
        b.split(|c| *c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).to_string()).collect()
    };
    let (args, vars) = (split("cmdline"), split("environ"));
    let program = std::fs::read_link(dir.join("exe")).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let env = |name: &str| vars.iter().find_map(|v| v.strip_prefix(name)?.strip_prefix('=').map(String::from));
    w.program = program.rsplit('/').next().unwrap_or_default().to_string();
    w.game = game_of(&w.class, &w.title, w.full, &program, &args, &env);
}

// ---------------------------------------------------------------- the window itself

/// Get hold of the window (once). Without KDE's shell there's nothing to get.
fn take(display: *mut std::ffi::c_void, surface: *mut std::ffi::c_void) -> Option<Shell> {
    // Both stay valid for as long as the window exists (the whole run).
    let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
    let (globals, mut queue) = registry_queue_init::<Heard>(&conn).ok()?;
    let qh = queue.handle();
    let shell = globals.bind::<OrgKdePlasmaShell, _, _>(&qh, 6..=8, ()).ok()?;
    let id = unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.cast()) }.ok()?;
    let surface = wl_surface::WlSurface::from_id(&conn, id).ok()?;
    let surface = shell.get_surface(&surface, &qh, ());
    let mut heard = Heard::default();
    // (The seat says whether it has a pointer, now or when a mouse is plugged in.)
    let _ = globals.bind::<WlSeat, _, _>(&qh, 1..=5, ());
    let _ = queue.roundtrip(&mut heard);
    let _ = conn.flush();
    Some(Shell { conn, queue, surface, heard })
}

fn with_shell(f: impl FnOnce(&OrgKdePlasmaSurface)) -> bool {
    let guard = SHELL.lock().unwrap();
    let Some(s) = guard.as_ref() else { return false };
    f(&s.surface);
    let _ = s.conn.flush();
    true
}

/// Can the window be put over everything, and anywhere?
pub fn can_place() -> bool {
    SHELL.lock().unwrap().is_some()
}

/// Above everything, never in the way of the keyboard, and not in the taskbar; or normal again.
pub fn over(on: bool) {
    OVER.store(on, Ordering::Relaxed);
    with_shell(|s| {
        s.set_role(if on { Role::Criticalnotification } else { Role::Normal } as u32);
        s.set_skip_taskbar(on as u32);
        s.set_skip_switcher(on as u32);
    });
}

pub fn place(x: f32, y: f32) -> bool {
    with_shell(|s| s.set_position(x.round() as i32, y.round() as i32))
}

static PLACING: AtomicBool = AtomicBool::new(false);

/// Hearth is asking KWin right now.
pub fn placing() -> bool {
    PLACING.load(Ordering::Relaxed)
}

/// The same through a script in KWin, which takes a moment. While a window turns into the bar, KWin
/// keeps it away from the right and bottom edges, whatever `place` says; a script gets it there.
pub fn place_exactly(x: f32, y: f32) {
    if PLACING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        to_window(&format!("const g = w.frameGeometry; w.frameGeometry = {{ x: {}, y: {}, width: g.width, height: g.height }};", x.round(), y.round()));
        PLACING.store(false, Ordering::Relaxed);
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
    });
}

/// Have KWin do something with Hearth's main window (`w`).
fn to_window(what: &str) {
    let script = format!(
        "const all = workspace.windowList ? workspace.windowList() : workspace.clientList();\nfor (const w of all) if (w.pid === {} && String(w.caption) === \"Hearth\") {{ {what} }}",
        std::process::id()
    );
    crate::tray::run_in_kwin("kwin-place.js", "hearth-place", &script, false);
}

/// Where the pointer is in the window, by the desktop's measure. (To be asked every frame: what's
/// heard waits here until then.)
pub fn pointer() -> Option<[f32; 2]> {
    let mut guard = SHELL.lock().unwrap();
    let s = guard.as_mut()?;
    let _ = s.queue.dispatch_pending(&mut s.heard);
    s.heard.pointer
}

/// The window was just moved by this much. Waits until KWin has done it: everything heard of the
/// pointer until then was still about the old place.
pub fn moved(by: [f32; 2]) {
    let mut guard = SHELL.lock().unwrap();
    let Some(s) = guard.as_mut() else { return };
    let _ = s.queue.roundtrip(&mut s.heard);
    if let Some(p) = &mut s.heard.pointer {
        *p = [p[0] - by[0], p[1] - by[1]];
    }
}

// ---------------------------------------------------------------- news from KWin

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum News {
    Window {
        #[serde(flatten)]
        w: Seen,
        front: bool,
    },
    Gone {
        id: String,
    },
    Own {
        at: [f32; 2],
        out: [f32; 4],
        normal: bool,
    },
    /// Something that isn't a program's window is in front (the desktop, say, or Hearth itself).
    Nothing,
}

fn heard(text: &str) {
    let Ok(news) = serde_json::from_str::<News>(text) else { return };
    let mut nudge = None;
    {
        let mut d = DESK.lock().unwrap();
        match news {
            News::Window { mut w, front } => {
                drop(d);
                look_at(&mut w);
                d = DESK.lock().unwrap();
                if front {
                    d.turns += (d.front != w.id) as u64;
                    d.front = w.id.clone();
                    let want = WANT.lock().unwrap();
                    if want.as_ref().is_some_and(|(yes, no)| w.counts(yes, no)) && !OVER.load(Ordering::Relaxed) {
                        nudge = Some(w.out);
                    }
                }
                d.windows.insert(w.id.clone(), w);
            }
            News::Gone { id } => {
                d.windows.remove(&id);
            }
            News::Own { at, out, normal } => {
                d.now = Some(at);
                if normal && !OVER.load(Ordering::Relaxed) {
                    d.own = Some((at, out));
                }
            }
            News::Nothing => {
                d.turns += !d.front.is_empty() as u64;
                d.front.clear();
            }
        }
    }
    if let Some(out) = nudge {
        // A window behind a game that fills the screen isn't drawn, so Hearth couldn't shrink it.
        // A corner of it on top is enough; the bar's own place follows right after.
        WAS_HIDDEN.store(crate::tray::unhide(), Ordering::Relaxed);
        over(true);
        place(out[0] + out[2] - 24.0, out[1] + out[3] - 24.0);
        // It may have been minimized or in the tray, where moving it changes nothing.
        to_window("if (w.criticalNotification) { w.minimized = false; w.keepAbove = true; }");
    }
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

struct Ear;

#[zbus::interface(name = "app.hearth.Game")]
impl Ear {
    fn tell(&self, text: String) {
        // (Looks at files: not on the bus's own thread.)
        let _ = EAR.get().map(|e| e.lock().unwrap().send(text));
    }
}

static EAR: OnceLock<Mutex<std::sync::mpsc::Sender<String>>> = OnceLock::new();

/// The script that runs inside KWin (5 and 6 name some things differently).
fn script(to: &str) -> String {
    format!(
        r#"
const TO = "{to}", ME = {me};
function tell(o) {{ callDBus(TO, "/game", "app.hearth.Game", "Tell", JSON.stringify(o)); }}
function front() {{ return workspace.activeWindow !== undefined ? workspace.activeWindow : workspace.activeClient; }}
function id(w) {{ return String(w.internalId); }}
function screen(w) {{ const s = w.output ? w.output.geometry : workspace.clientArea(0, w); return [s.x, s.y, s.width, s.height]; }}
function window(w) {{
    const f = front();
    tell({{ kind: "window", id: id(w), pid: w.pid, class: String(w.resourceClass), title: String(w.caption), full: !!w.fullScreen,
        out: screen(w), front: !!f && id(f) === id(w) }});
}}
function own(w) {{ tell({{ kind: "own", at: [w.frameGeometry.x, w.frameGeometry.y], out: screen(w), normal: w.normalWindow }}); }}
function meet(w) {{
    if (!w) return;
    if (w.pid === ME) {{
        if (String(w.caption) !== "Hearth") return;
        own(w);
        // KWin only works out again how high a window belongs when something else about it changes:
        // as the game bar it would stay below the game.
        w.frameGeometryChanged.connect(() => {{
            if (w.keepAbove !== w.criticalNotification) w.keepAbove = w.criticalNotification;
            own(w);
        }});
        return;
    }}
    if (!w.normalWindow) return;
    window(w);
    w.fullScreenChanged.connect(() => window(w));
}}
(workspace.windowList ? workspace.windowList() : workspace.clientList()).forEach(meet);
(workspace.windowAdded || workspace.clientAdded).connect(meet);
(workspace.windowRemoved || workspace.clientRemoved).connect(w => {{ if (w) tell({{ kind: "gone", id: id(w) }}); }});
(workspace.windowActivated || workspace.clientActivated).connect(w => {{
    if (w && w.normalWindow && w.pid !== ME) window(w); else tell({{ kind: "nothing" }});
}});
"#,
        me = std::process::id()
    )
}

fn script_name() -> String {
    format!("hearth-game-{}", std::process::id())
}

/// Get news from KWin. The connection has to stay, or nobody is listening.
fn listen() -> zbus::Result<zbus::blocking::Connection> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let _ = EAR.set(Mutex::new(tx));
    std::thread::Builder::new().name("windows".into()).spawn(move || rx.iter().for_each(|t| heard(&t))).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let bus = zbus::blocking::connection::Builder::session()?.serve_at("/game", Ear)?.build()?;
    let me = bus.unique_name().map(|n| n.to_string()).unwrap_or_default();
    crate::tray::run_in_kwin("kwin-game.js", &script_name(), &script(&me), true);
    Ok(bus)
}

/// Start, once the window is there. `surface` is the window's own, on Wayland.
pub fn start(ctx: &egui::Context, handles: Option<(*mut std::ffi::c_void, *mut std::ffi::c_void)>) {
    if CTX.set(ctx.clone()).is_err() {
        return;
    }
    if let Some((display, surface)) = handles {
        *SHELL.lock().unwrap() = take(display, surface);
    }
    let _ = std::thread::Builder::new().name("games".into()).spawn(|| {
        if crate::tray::on_kde() {
            static BUS: OnceLock<zbus::blocking::Connection> = OnceLock::new();
            match listen() {
                Ok(c) => {
                    let _ = BUS.set(c);
                    return;
                }
                Err(e) => crate::settings::log_line(&format!("game mode: no word from KWin: {e}")),
            }
        }
        loop {
            steam_round();
            std::thread::sleep(Duration::from_secs(4));
        }
    });
}

/// Leave nothing behind in KWin.
pub fn stop() {
    // The window is about to go, and its connection with it.
    *SHELL.lock().unwrap() = None;
    if EAR.get().is_some() {
        crate::tray::unload_from_kwin(&script_name());
    }
}

/// Without KWin: is a game from Steam running? It counts as being in front.
fn steam_round() {
    let mut found = None;
    for p in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        let Ok(b) = std::fs::read(p.path().join("cmdline")) else { continue };
        if let Some(n) = steam_game(&String::from_utf8_lossy(&b)) {
            found = Some((pid, n));
            break;
        }
    }
    let mut d = DESK.lock().unwrap();
    let id = found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    if d.front == id {
        return;
    }
    d.windows.clear();
    if let Some((pid, n)) = found {
        let game = Game { key: format!("steam:{n}"), name: steam_name(&n).unwrap_or_else(|| format!("Steam game {n}")) };
        d.windows.insert(id.clone(), Seen { id: id.clone(), pid, full: true, game: Some(game), ..Default::default() });
    }
    d.front = id;
    d.turns += 1;
    drop(d);
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

/// Steam starts every game through a helper: "reaper SteamLaunch AppId=1234 -- …".
fn steam_game(cmdline: &str) -> Option<String> {
    let mut args = cmdline.split('\0');
    args.by_ref().find(|a| *a == "SteamLaunch")?;
    let n = args.next()?.strip_prefix("AppId=")?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then(|| n.to_string())
}

fn steam_name(n: &str) -> Option<String> {
    let text = std::fs::read_to_string(dirs::data_dir()?.join(format!("Steam/steamapps/appmanifest_{n}.acf"))).ok()?;
    let line = text.lines().find(|l| l.trim_start().starts_with("\"name\""))?;
    line.split('"').nth(3).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(class: &str, title: &str, full: bool, program: &str, args: &[&str], vars: &[(&str, &str)]) -> Option<String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        game_of(class, title, full, program, &args, &|n| vars.iter().find(|v| v.0 == n).map(|v| v.1.to_string())).map(|g| g.key)
    }

    #[test]
    fn games_are_told_from_other_programs() {
        assert_eq!(game("steam_app_730", "Counter-Strike 2", false, "", &[], &[]).as_deref(), Some("steam:730"));
        assert_eq!(game("cs2", "Counter-Strike 2", true, "/home/a/cs2", &[], &[("SteamAppId", "730")]).as_deref(), Some("steam:730"));
        assert_eq!(game("steam", "Steam", true, "/home/a/steam", &[], &[("SteamAppId", "0")]), None);
        assert_eq!(game("steamwebhelper", "Steam", true, "/x/steamwebhelper", &[], &[("SteamGameId", "730")]), None);
        assert_eq!(game("firefox", "A film", true, "/usr/lib/firefox", &["firefox"], &[]), None);
        // A Windows program in a small window may be anything.
        assert_eq!(game("notepad.exe", "Notepad", false, "/usr/bin/wine64-preloader", &["C:\\windows\\notepad.exe"], &[]), None);
        assert_eq!(game("hades.exe", "Hades", true, "/usr/bin/wine64-preloader", &["Z:\\games\\Hades.exe"], &[]).as_deref(), Some("hades"));
        assert_eq!(game("battle.net.exe", "Battle.net", true, "/w", &["C:\\x\\Battle.net.exe"], &[("LUTRIS_GAME_UUID", "1")]), None);
        assert_eq!(game("supertuxkart", "STK", false, "/usr/bin/supertuxkart", &["supertuxkart"], &[("LUTRIS_GAME_UUID", "1")]).as_deref(), Some("supertuxkart"));
    }

    #[test]
    fn what_the_user_said_wins() {
        let mut w = Seen { program: "chess".into(), ..Default::default() };
        assert!(!w.counts(&[], &[]));
        assert!(w.counts(&["chess".into()], &[]));
        w.game = Some(Game { key: "steam:1".into(), name: "A".into() });
        assert!(w.counts(&[], &[]) && !w.counts(&[], &["steam:1".into()]));
    }

    #[test]
    fn steam_says_which_game_runs() {
        assert_eq!(steam_game("/home/a/reaper\0SteamLaunch\0AppId=730\0--\0game").as_deref(), Some("730"));
        assert_eq!(steam_game("grep\0SteamLaunch"), None);
        assert_eq!(steam_game("steam\0-silent"), None);
    }

    #[test]
    fn news_is_understood() {
        let n: News = serde_json::from_str(r#"{"kind":"window","id":"{a}","pid":4,"class":"x","title":"y","full":true,"out":[0,0,1920,1080.5],"front":true}"#).unwrap();
        assert!(matches!(n, News::Window { w, front: true } if w.full && w.out[3] == 1080.5));
        assert!(matches!(serde_json::from_str(r#"{"kind":"nothing"}"#), Ok(News::Nothing)));
    }
}
