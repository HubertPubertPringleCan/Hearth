//! The system tray icon, and hiding the window to it.
//!
//! Wayland lets no program hide its own window. On KDE, Hearth asks KWin (through its scripting
//! interface) to minimize the window and take it off the taskbar, which is what "in the tray"
//! looks like; on X11 the window is simply hidden; elsewhere it is minimized. The process keeps
//! running either way, so calls, streams and downloads carry on.
//!
//! Opening Hearth again while it runs (from the app menu, say) brings the running window back
//! instead of starting a second copy: the first copy listens on a small local socket.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// The window is currently hidden in the tray.
static HIDDEN: AtomicBool = AtomicBool::new(false);
/// "Quit Hearth" was chosen: the next close really closes.
static QUIT: AtomicBool = AtomicBool::new(false);
/// The tray icon is up (closing the window hides it only when there is a tray to get it back from).
static TRAY_UP: AtomicBool = AtomicBool::new(false);
static CTX: OnceLock<egui::Context> = OnceLock::new();
/// "Check for updates" was chosen in the tray menu.
static CHECK_UPDATES: AtomicBool = AtomicBool::new(false);

/// "Game mode on or off" was chosen in the tray menu.
static GAME_MODE: AtomicBool = AtomicBool::new(false);

pub fn take_game_request() -> bool {
    GAME_MODE.swap(false, Ordering::Relaxed)
}

pub fn take_update_request() -> bool {
    CHECK_UPDATES.swap(false, Ordering::Relaxed)
}

pub fn available() -> bool {
    TRAY_UP.load(Ordering::Relaxed)
}

pub fn hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

pub fn quitting() -> bool {
    QUIT.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------- one copy at a time

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("hearth-window.sock")
}

/// If Hearth's window is already open, ask it to come forward and return true (this copy should
/// then exit). Otherwise return false.
///
/// A newer Hearth takes over from an older one instead: the older copy quits and this one starts,
/// so installing a new version and opening it shows the new version even while the old one sits
/// in the tray. Copies up to 1.0.2 answer just "ok" and don't know how to step aside, so they are
/// asked to stop (SIGTERM) by process id.
pub fn hand_over_to_running() -> bool {
    let Ok(mut s) = UnixStream::connect(socket_path()) else { return false };
    let _ = s.write_all(format!("show {}\n", env!("CARGO_PKG_VERSION")).as_bytes());
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    let reply = String::from_utf8_lossy(&buf[..n]).trim().to_string();
    if n == 0 {
        return false; // nobody really answering: start normally
    }
    if reply == "quit" {
        crate::settings::log_line("an older Hearth was open; it's making way for this one");
        wait_until_gone(None);
        return false;
    }
    if reply == "ok" {
        // A copy from before versions were exchanged, so older than this one.
        if let Some(pid) = peer_pid(&s).filter(|&p| is_hearth(p)) {
            crate::settings::log_line(&format!("an older Hearth (process {pid}) was open; stopping it for this one"));
            drop(s);
            unsafe { libc::kill(pid, libc::SIGTERM) };
            wait_until_gone(Some(pid));
            return false;
        }
    }
    true
}

/// Wait (up to 10 s) for the older copy to be gone: its process, or its answering the socket.
fn wait_until_gone(pid: Option<i32>) {
    for i in 0..100 {
        let gone = match pid {
            Some(p) => (unsafe { libc::kill(p, 0) }) != 0,
            None => UnixStream::connect(socket_path()).is_err(),
        };
        if gone {
            return;
        }
        if i == 50 {
            if let Some(p) = pid {
                unsafe { libc::kill(p, libc::SIGKILL) };
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// The process on the other end of a local socket.
fn peer_pid(s: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len) };
    (r == 0 && cred.pid > 0 && cred.uid == unsafe { libc::getuid() }).then_some(cred.pid)
}

/// That process is a Hearth window (not something else that took the socket's name).
fn is_hearth(pid: i32) -> bool {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let args = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    comm.trim() == "hearth" && !String::from_utf8_lossy(&args).contains("--server")
}

/// Listen for later copies asking this one to show its window (or, when they're a newer
/// version, to make way for them).
fn listen_for_other_copies() {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let mut buf = [0u8; 64];
            let Ok(n) = s.read(&mut buf) else { continue };
            let msg = String::from_utf8_lossy(&buf[..n]).to_string();
            let theirs = msg.trim().strip_prefix("show").map(str::trim).unwrap_or("");
            if !theirs.is_empty() && crate::update::newer(theirs, env!("CARGO_PKG_VERSION")) {
                crate::settings::log_line(&format!("Hearth {theirs} was opened; this {} is making way", env!("CARGO_PKG_VERSION")));
                let _ = s.write_all(b"quit");
                drop(s);
                drop(listener);
                let _ = std::fs::remove_file(&path);
                quit();
                return;
            }
            show_window();
            let _ = s.write_all(format!("ok {}", env!("CARGO_PKG_VERSION")).as_bytes());
        }
    });
}

// ---------------------------------------------------------------- hiding and showing

pub fn on_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").map(|d| d.to_uppercase().contains("KDE")).unwrap_or(false)
}

fn on_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Run a command on this system (through the host system when inside a Flatpak sandbox).
fn host_command(program: &str) -> Command {
    if std::path::Path::new("/.flatpak-info").exists() {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", program]);
        c
    } else {
        Command::new(program)
    }
}

/// Ask KWin for something over D-Bus.
fn kwin(args: &[&str]) -> Option<String> {
    let out = host_command("busctl")
        .args(["--user", "call", "org.kde.KWin"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn unload_from_kwin(name: &str) {
    let _ = kwin(&["/Scripting", "org.kde.kwin.Scripting", "unloadScript", "s", name]);
}

/// Run a script inside KWin; it stays there if `keep`. Returns false when KWin couldn't be asked.
pub fn run_in_kwin(file: &str, name: &str, script: &str, keep: bool) -> bool {
    let path = crate::settings::config_dir().join(file);
    let _ = std::fs::create_dir_all(crate::settings::config_dir());
    if std::fs::write(&path, script).is_err() {
        return false;
    }
    unload_from_kwin(name);
    let path_s = path.to_string_lossy().to_string();
    // Answer looks like "i 7".
    let Some(id) = kwin(&["/Scripting", "org.kde.kwin.Scripting", "loadScript", "ss", &path_s, name])
        .and_then(|o| o.split_whitespace().nth(1).and_then(|n| n.parse::<i32>().ok()))
        .filter(|id| *id >= 0)
    else {
        return false;
    };
    let ran = kwin(&[&format!("/Scripting/Script{id}"), "org.kde.kwin.Script", "run"]).is_some();
    if !keep {
        std::thread::sleep(std::time::Duration::from_millis(150));
        unload_from_kwin(name);
    }
    ran
}

/// Ask KWin to hide (minimize and take off the taskbar) or show (restore and focus) this
/// process's window. Returns false when KWin couldn't be asked.
fn kwin_set_hidden(hide: bool) -> bool {
    if !on_kde() {
        return false;
    }
    let pid = std::process::id();
    let script = format!(
        r#"
const list = workspace.windowList ? workspace.windowList() : workspace.clientList();
for (const w of list) {{
    if (w.pid !== {pid} || !(w.normalWindow || w.criticalNotification)) continue;
    if ({hide}) {{
        w.skipTaskbar = true; w.skipSwitcher = true; w.skipPager = true; w.minimized = true;
    }} else {{
        w.skipTaskbar = false; w.skipSwitcher = false; w.skipPager = false; w.minimized = false;
        if (workspace.activeWindow !== undefined) {{ workspace.activeWindow = w; }} else {{ workspace.activeClient = w; }}
    }}
}}
"#
    );
    run_in_kwin("kwin-tray.js", "hearth-tray", &script, false)
}

/// The window is coming back as the game bar: no longer in the tray. Says whether it was.
pub fn unhide() -> bool {
    HIDDEN.swap(false, Ordering::Relaxed)
}

/// Hide the window to the tray. Safe to call from any thread.
pub fn hide_window() {
    let Some(ctx) = CTX.get() else { return };
    HIDDEN.store(true, Ordering::Relaxed);
    if kwin_set_hidden(true) {
        return;
    }
    if on_wayland() {
        // No way to hide on other Wayland desktops: minimizing is the closest.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    } else {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }
    ctx.request_repaint();
}

/// Bring the window to the front, over whatever is there.
pub fn come_forward(ctx: &egui::Context) {
    HIDDEN.store(false, Ordering::Relaxed);
    if !kwin_set_hidden(false) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
    ctx.request_repaint();
}

/// Bring the window back from the tray and focus it. Safe to call from any thread.
pub fn show_window() {
    if let Some(ctx) = CTX.get() {
        come_forward(ctx);
    }
}

/// Really quit (from the tray menu): show the window so it can process the close, then close.
pub fn quit() {
    QUIT.store(true, Ordering::Relaxed);
    if hidden() {
        show_window();
    }
    if let Some(ctx) = CTX.get() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------- the tray icon

/// Hearth's flame (same shape as the in-app logo), drawn into an ARGB32 picture.
fn flame_icon(size: i32) -> ksni::Icon {
    let s = size as f32;
    let inside = |x: f32, y: f32, scale: f32| {
        let (cx, cy, r) = (s / 2.0, s / 2.0 + s * 0.04, s * 0.42 * scale);
        let pts = [(0.0, -1.15), (0.55, -0.1), (0.62, 0.45), (0.0, 0.95), (-0.62, 0.45), (-0.55, -0.1)];
        let poly: Vec<(f32, f32)> = pts.iter().map(|(px, py)| (cx + px * r, cy + py * r)).collect();
        // Even-odd point-in-polygon.
        let mut c = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                c = !c;
            }
            j = i;
        }
        c
    };
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            // 4x supersampling for smooth edges.
            let (mut outer, mut inner) = (0u32, 0u32);
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let (x, y) = (px as f32 + ox, py as f32 + oy);
                if inside(x, y, 0.5) {
                    inner += 1;
                } else if inside(x, y, 1.0) {
                    outer += 1;
                }
            }
            let a = ((outer + inner) * 255 / 4) as u8;
            let (r, g, b) = if inner > outer { (0xff, 0xd2, 0x7a) } else { (0xf0, 0x8a, 0x3c) };
            data.extend_from_slice(&[a, r, g, b]);
        }
    }
    ksni::Icon { width: size, height: size, data }
}

struct HearthTray;

impl ksni::Tray for HearthTray {
    fn id(&self) -> String {
        "hearth".into()
    }
    fn title(&self) -> String {
        "Hearth".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [16, 22, 32, 48, 64].into_iter().map(flame_icon).collect()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Hearth".into(), description: "Click to show or hide".into(), ..Default::default() }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        std::thread::spawn(|| if hidden() { show_window() } else { hide_window() });
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Show Hearth".into(),
                activate: Box::new(|_| {
                    std::thread::spawn(show_window);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Hide to tray".into(),
                activate: Box::new(|_| {
                    std::thread::spawn(hide_window);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Game mode on or off".into(),
                icon_name: "input-gaming".into(),
                activate: Box::new(|_| {
                    GAME_MODE.store(true, Ordering::Relaxed);
                    std::thread::spawn(|| if hidden() { show_window() });
                    if let Some(ctx) = CTX.get() {
                        ctx.request_repaint();
                    }
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Check for updates".into(),
                icon_name: "system-software-update".into(),
                activate: Box::new(|_| {
                    CHECK_UPDATES.store(true, Ordering::Relaxed);
                    std::thread::spawn(show_window);
                    if let Some(ctx) = CTX.get() {
                        ctx.request_repaint();
                    }
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit Hearth".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_| {
                    std::thread::spawn(quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Put Hearth's icon in the system tray and start answering later copies. Call once, with the
/// window's context.
pub fn start(ctx: &egui::Context) {
    if CTX.set(ctx.clone()).is_err() {
        return;
    }
    listen_for_other_copies();
    std::thread::spawn(|| {
        use ksni::blocking::TrayMethods;
        // Inside a Flatpak sandbox the tray can't own its own bus name.
        let sandboxed = std::path::Path::new("/.flatpak-info").exists();
        match HearthTray.disable_dbus_name(sandboxed).spawn() {
            Ok(handle) => {
                TRAY_UP.store(true, Ordering::Relaxed);
                // The handle must stay alive for the icon to stay up.
                std::mem::forget(handle);
            }
            Err(e) => crate::settings::log_line(&format!("tray icon unavailable: {e}")),
        }
    });
}
