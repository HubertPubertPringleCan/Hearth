//! Starting and stopping hosts. Each hosted server is its own small background program that
//! keeps running after the window closes (and outside the app's sandbox when there is one).
//! Several can run on one computer, each with its own port and folder.

use crate::proto::*;
use crate::server::{ServerConfig, ServerStatus};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn in_sandbox() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// Something is listening on this computer's `port`. It asks for the info page and hangs up:
/// every Hearth version finishes such a request by itself, while a bare connect-and-hang-up
/// left a thread behind in servers up to 1.0.3, and checks every few seconds wore them out.
fn port_answers(port: u16) -> bool {
    use std::io::Write;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&addr, Duration::from_millis(150)) {
        Ok(mut s) => {
            let _ = s.write_all(b"GET /info HTTP/1.0\r\n\r\n");
            true
        }
        Err(_) => false,
    }
}

/// The running host's report, or None when it isn't running.
pub fn status(cfg: &ServerConfig) -> Option<ServerStatus> {
    let st: ServerStatus = std::fs::read_to_string(cfg.data_dir.join("status.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())?;
    port_answers(st.port).then_some(st)
}

fn exe() -> Result<PathBuf, String> {
    // Run from an AppImage, the program sits in a temporary folder that goes away when the
    // window closes; background servers start from the AppImage file itself instead.
    if let Some(a) = std::env::var_os("APPIMAGE").filter(|a| std::path::Path::new(a).exists()) {
        return Ok(PathBuf::from(a));
    }
    std::env::current_exe().map_err(|e| e.to_string())
}

pub fn write_config(cfg: &ServerConfig) -> Result<(), String> {
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let file = cfg.data_dir.join("server.json");
    let direct = std::fs::create_dir_all(&cfg.data_dir).and_then(|_| std::fs::write(&file, &text));
    match direct {
        Ok(()) => Ok(()),
        // A sandbox may only be allowed to read this folder: write it through the host system.
        Err(e) if in_sandbox() => {
            let q = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"));
            let mut child = Command::new("flatpak-spawn")
                .args(["--host", "sh", "-c", &format!("mkdir -p {} && cat > {}", q(&cfg.data_dir), q(&file))])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| e.to_string())?;
            use std::io::Write;
            child.stdin.take().unwrap().write_all(text.as_bytes()).map_err(|x| x.to_string())?;
            if child.wait().map(|s| s.success()).unwrap_or(false) {
                Ok(())
            } else {
                Err(format!("Couldn't save the server's settings in {}: {e}", cfg.data_dir.display()))
            }
        }
        Err(e) => Err(format!("Couldn't save the server's settings in {}: {e}", cfg.data_dir.display())),
    }
}

/// Start a host in the background, detached from this window.
pub fn start(cfg: &ServerConfig) -> Result<(), String> {
    if status(cfg).is_some() {
        return Ok(());
    }
    if port_answers(cfg.port) {
        return Err(format!("Port {} is already used by another program or server. Pick another port.", cfg.port));
    }
    write_config(cfg)?;
    let _ = std::fs::remove_file(cfg.data_dir.join("status.json"));
    // A server that starts with the computer is run by systemd, so it's looked after the same
    // way when started from here.
    if service_installed(cfg) {
        let unit = unit_name(cfg).unwrap_or_default();
        let _ = refresh_server_program();
        systemctl(&["start", &unit]).map_err(|e| format!("The host didn't start: {e}"))?;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(100));
            if status(cfg).is_some() {
                return Ok(());
            }
        }
        let why = Command::new("journalctl")
            .args(["--user", "-u", &unit, "-n", "1", "-o", "cat", "--no-pager"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        return Err(format!("The host didn't start{}", if why.is_empty() { ".".into() } else { format!(": {why}") }));
    }
    let log_path = cfg.data_dir.join("server.log");
    // The log is best-effort: a folder this window may only read still lets the server run.
    let (log, log2): (Stdio, Stdio) = match std::fs::File::create(&log_path).and_then(|f| Ok((f.try_clone()?, f))) {
        Ok((a, b)) => (a.into(), b.into()),
        Err(_) => (Stdio::null(), Stdio::null()),
    };
    let exe = exe()?;
    // Inside a sandbox, ask the system to run the host itself so it outlives the sandbox.
    let mut cmd = if in_sandbox() {
        let mut c = Command::new("flatpak-spawn");
        c.arg("--host").arg(&exe);
        c
    } else {
        Command::new(&exe)
    };
    cmd.arg("--server").arg("--data").arg(&cfg.data_dir).stdin(Stdio::null()).stdout(log).stderr(log2);
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start the host: {e}"))?;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if status(cfg).is_some() {
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            if in_sandbox() && status(cfg).is_some() {
                break;
            }
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            if !log.is_empty() {
                let last = log.lines().last().unwrap_or("").to_string();
                return Err(format!("The host didn't start: {last}"));
            }
        }
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// End a process by id, on the host system when it isn't visible from here.
fn end_process(pid: i32, force: bool) {
    let visible = std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| String::from_utf8_lossy(&c).contains("--server"))
        .unwrap_or(false);
    if visible {
        unsafe {
            libc::kill(pid, if force { libc::SIGKILL } else { libc::SIGTERM });
        }
    } else if in_sandbox() {
        // Only ever end a process the host confirms is a Hearth server.
        let args = Command::new("flatpak-spawn")
            .args(["--host", "ps", "-p", &pid.to_string(), "-o", "args="])
            .stderr(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        let first = args.split_whitespace().next().unwrap_or("");
        if !(first.ends_with("hearth") && (args.contains("--server") || args.contains("--no-gui"))) {
            return;
        }
        let sig = if force { "-KILL" } else { "-TERM" };
        let _ = Command::new("flatpak-spawn")
            .args(["--host", "kill", sig, &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn wait_port_free(port: u16, ms: u64) -> bool {
    for _ in 0..(ms / 100).max(1) {
        if !port_answers(port) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !port_answers(port)
}

/// The secret of the server on `port`, when it's one on this computer (see the server's
/// `make_local_key`): showing it makes this app the host's.
pub fn local_key(port: u16) -> Option<String> {
    let dir = running_hosts().into_iter().find(|h| h.port == Some(port)).map(|h| h.data_dir.unwrap_or_else(crate::server::default_data_dir))?;
    std::fs::read_to_string(dir.join("local.key")).ok().filter(|k| !k.is_empty())
}

/// Ask the server running from this folder for a code (see `door`).
pub fn code_for(dir: &Path, admin: bool, hours: u32, label: &str) -> Result<String, String> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).map_err(|_| format!("No server is running from {}.", dir.display()));
    let key = read("local.key")?;
    let st: ServerStatus = serde_json::from_str(&read("status.json")?).map_err(|e| e.to_string())?;
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], st.port)), Duration::from_secs(2)).map_err(|_| "The server isn't running.".to_string())?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    std::io::Write::write_all(&mut s, &encode_json(&C2S::HostCode { key, admin, hours, label: label.into() })).map_err(|e| e.to_string())?;
    let (_, body) = read_packet(&mut s).map_err(|_| "The server didn't answer. It may be an older version.".to_string())?;
    match serde_json::from_slice(&body) {
        Ok(S2C::Code { code, .. }) => Ok(code),
        Ok(S2C::CodeFailed { reason }) => Err(reason),
        _ => Err("The server didn't understand. It may be an older version.".into()),
    }
}

/// The secret to show the server at `addr`: only for servers on this very computer.
pub fn local_key_for(addr: &str) -> String {
    let (host, port) = addr.trim().rsplit_once(':').unwrap_or((addr.trim(), ""));
    let here = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let port = port.parse().unwrap_or(crate::proto::DEFAULT_PORT);
    here.then(|| local_key(port)).flatten().unwrap_or_default()
}

/// Stop the host on `port` (process `pid` if known) and make sure the port is free again.
pub fn stop_port(port: u16, pid: Option<i32>) -> bool {
    free_port(port, pid, false)
}

fn free_port(port: u16, pid: Option<i32>, updating: bool) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        use std::io::Write;
        // Hosts up to 1.0.4 only know the bare request.
        let ask = match local_key(port) {
            Some(key) => C2S::StopHost { key, updating },
            None => C2S::Shutdown,
        };
        let _ = s.write_all(&encode_json(&ask));
        let _ = s.flush();
    }
    if wait_port_free(port, 1200) {
        return true;
    }
    // It didn't listen (an older version, or stuck): end the program itself.
    let pids: Vec<i32> = match pid {
        Some(p) => vec![p],
        None => running_hosts().iter().filter(|h| h.port == Some(port)).map(|h| h.pid).collect(),
    };
    for p in &pids {
        end_process(*p, false);
    }
    if wait_port_free(port, 1500) {
        return true;
    }
    for p in &pids {
        end_process(*p, true);
    }
    wait_port_free(port, 1500)
}

/// Ask a host on this computer to shut down, and free its port.
pub fn stop(cfg: &ServerConfig) {
    stop_telling(cfg, false);
}

/// The same, telling the people on it that it comes right back.
pub fn stop_for_update(cfg: &ServerConfig) {
    stop_telling(cfg, true);
}

fn stop_telling(cfg: &ServerConfig, updating: bool) {
    let st = status(cfg);
    let port = st.as_ref().map(|s| s.port).unwrap_or(cfg.port);
    let pid = st
        .map(|s| s.pid as i32)
        .filter(|p| *p > 0)
        .or_else(|| std::fs::read_to_string(cfg.data_dir.join("server.pid")).ok().and_then(|p| p.trim().parse().ok()));
    if free_port(port, pid, updating) {
        let _ = std::fs::remove_file(cfg.data_dir.join("status.json"));
        let _ = std::fs::remove_file(cfg.data_dir.join("server.pid"));
    }
}

/// Remove a hosted server for good: stop it, free its port, don't start it at log-in any more,
/// and (if asked) delete its messages and files.
pub fn remove(cfg: &ServerConfig, delete_data: bool) -> Result<String, String> {
    stop(cfg);
    let _ = set_autostart(false, cfg);
    if port_answers(cfg.port) && status(cfg).is_some() {
        return Err(format!("The server didn't stop, so port {} is still in use.", cfg.port));
    }
    if delete_data && cfg.data_dir.join("server.json").exists() {
        std::fs::remove_dir_all(&cfg.data_dir).map_err(|e| format!("Stopped, but couldn't delete its files: {e}"))?;
        return Ok(format!("Removed \"{}\" and deleted its messages and files. Port {} is free.", cfg.name, cfg.port));
    }
    Ok(format!("Removed \"{}\". Port {} is free; its messages and files are kept in {}.", cfg.name, cfg.port, cfg.data_dir.display()))
}

/// A Hearth host program running on this computer.
#[derive(Clone, Debug)]
pub struct RunningHost {
    pub pid: i32,
    pub port: Option<u16>,
    pub data_dir: Option<PathBuf>,
    pub name: String,
}

/// Every Hearth host running on this computer (including ones started by other copies of the
/// app, or no longer in the list).
pub fn running_hosts() -> Vec<RunningHost> {
    let out = if in_sandbox() {
        Command::new("flatpak-spawn").args(["--host", "ps", "-eo", "pid=,args="]).stderr(Stdio::null()).output()
    } else {
        Command::new("ps").args(["-eo", "pid=,args="]).stderr(Stdio::null()).output()
    };
    let Ok(out) = out else { return Vec::new() };
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((pid, args)) = line.split_once(' ') else { continue };
        let Ok(pid) = pid.trim().parse::<i32>() else { continue };
        let words: Vec<&str> = args.split_whitespace().collect();
        if !words.iter().any(|w| *w == "--server" || *w == "--no-gui") {
            continue;
        }
        let prog = words.first().copied().unwrap_or("");
        if !prog.ends_with("hearth") {
            continue;
        }
        // The folder may contain spaces: take everything up to the next option.
        let data_dir = args.find("--data ").map(|i| {
            let rest = &args[i + 7..];
            let end = rest.find(" --").unwrap_or(rest.len());
            PathBuf::from(rest[..end].trim().trim_matches('"'))
        });
        let dir = data_dir.clone().unwrap_or_else(crate::server::default_data_dir);
        let st: Option<ServerStatus> = std::fs::read_to_string(dir.join("status.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
        let cfg: Option<ServerConfig> = std::fs::read_to_string(dir.join("server.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
        let port_arg = words.iter().position(|w| *w == "--port").and_then(|i| words.get(i + 1)).and_then(|p| p.parse().ok());
        let port = port_arg.or(st.as_ref().map(|s| s.port)).or(cfg.as_ref().map(|c| c.port));
        let name = st.map(|s| s.name).or(cfg.map(|c| c.name)).unwrap_or_else(|| "Hearth server".into());
        found.push(RunningHost { pid, port, data_dir: Some(dir), name });
    }
    found
}

/// Stop and start again (after changing the port or other settings).
pub fn restart(old: &ServerConfig, new: &ServerConfig) -> Result<(), String> {
    stop(old);
    for _ in 0..20 {
        if status(old).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    start(new)
}

// ---------------------------------------------------------------- starting with the computer
//
// Where systemd runs (almost every Linux desktop), a hosted server that should start by itself is
// a systemd user service: it starts when the computer starts (with "linger", which Hearth turns
// on, even before anyone logs in), keeps running when Hearth closes or you log out, and is
// started again if it ever crashes. It runs a copy of Hearth kept in Hearth's data folder, so
// moving or deleting the downloaded AppImage doesn't break it; each newer Hearth refreshes the
// copy. Elsewhere (or inside a sandbox) a log-in autostart entry is used instead.

/// The older log-in autostart entry.
fn autostart_file(cfg: &ServerConfig) -> Option<PathBuf> {
    let name = cfg.data_dir.file_name()?.to_string_lossy().to_string();
    Some(crate::settings::config_base().ok()?.join("autostart").join(format!("hearth-host-{name}.desktop")))
}

pub fn unit_name(cfg: &ServerConfig) -> Option<String> {
    let name: String = cfg
        .data_dir
        .file_name()?
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    Some(format!("hearth-server-{name}.service"))
}

fn unit_file(cfg: &ServerConfig) -> Option<PathBuf> {
    Some(crate::settings::config_base().ok()?.join("systemd").join("user").join(unit_name(cfg)?))
}

pub fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("systemctl").arg("--user").args(args).stdin(Stdio::null()).output().map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// systemd user services can be used here.
fn have_systemd() -> bool {
    use std::sync::OnceLock;
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| !in_sandbox() && Path::new("/run/systemd/system").exists() && systemctl(&["--version"]).is_ok())
}

/// The copy of Hearth that background servers run: the plain program, because an AppImage can't
/// unpack itself in a server's box. (Up to 1.0.10 it was the AppImage, one folder up. Those
/// versions still write there, which does no harm.)
pub fn server_program() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("hearth").join("bin").join("server").join("hearth")
}

/// Put this Hearth where background servers run it, unless an identical copy is there already.
/// The copy is written beside and renamed into place, so a server running the old one is fine.
pub fn refresh_server_program() -> Result<PathBuf, String> {
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    let dst = server_program();
    let same = match (std::fs::metadata(&src), std::fs::metadata(&dst)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && std::fs::read(&src).ok() == std::fs::read(&dst).ok(),
        _ => false,
    };
    // Servers update on their own (`keeper`), so theirs may be the newer one.
    if same || crate::keeper::keep_program() {
        return Ok(dst);
    }
    let dir = dst.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
    let tmp = dir.join("hearth.new");
    std::fs::copy(&src, &tmp).map_err(|e| format!("Couldn't copy Hearth to {}: {e}", dir.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    std::fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
    Ok(dst)
}

/// "Linger": your own services start when the computer starts, not when you log in.
fn ensure_linger() {
    let user = std::env::var("USER").unwrap_or_default();
    if user.is_empty() {
        return;
    }
    let on = Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger", "--value"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "yes")
        .unwrap_or(false);
    if !on {
        let ok = Command::new("loginctl").args(["enable-linger", &user]).stdin(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        crate::settings::log_line(if ok {
            "hosting: turned on linger, so servers start when the computer starts"
        } else {
            "hosting: couldn't turn on linger; servers will start when you log in"
        });
    }
}

pub fn service_installed(cfg: &ServerConfig) -> bool {
    have_systemd() && unit_file(cfg).map_or(false, |p| p.exists())
}

pub fn autostart_enabled(cfg: &ServerConfig) -> bool {
    service_installed(cfg) || autostart_file(cfg).map_or(false, |p| p.exists())
}

/// A server's box: of your files it only sees its own folder and Hearth's network, and it can't
/// change the system or use up all the memory. So even a mistake in it that let someone in wouldn't
/// reach the rest of the computer.
fn box_settings(cfg: &ServerConfig, program: &Path) -> Vec<String> {
    let q = |p: &Path| format!("\"{}\"", p.display().to_string().replace('%', "%%").replace(':', "\\:").replace('"', "\\\""));
    let mut l: Vec<String> = ["NoNewPrivileges=yes", "ProtectSystem=strict", "ProtectHome=tmpfs", "PrivateTmp=yes", "RestrictSUIDSGID=yes", "LockPersonality=yes", "MemoryMax=2G", "TasksMax=2000"]
        .map(String::from)
        .into();
    // Other drives, except the one the server is on.
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    for d in ["/mnt", "/media", "/run/media", "/srv"] {
        if !real(&cfg.data_dir).starts_with(real(Path::new(d))) {
            l.push(format!("InaccessiblePaths=-{d}"));
        }
    }
    l.push("Environment=HEARTH_LOCKED=1".into());
    l.push(format!("BindPaths={}", q(&cfg.data_dir)));
    let net = crate::mesh::dir();
    if net.exists() {
        l.push(format!("BindPaths={}", q(&net)));
    }
    l.push(format!("BindReadOnlyPaths={}", q(program.parent().unwrap_or(program))));
    l
}

/// Whether servers can run in that box here: not every system allows it.
fn box_works(settings: &[String], program: &Path) -> bool {
    let mut c = Command::new("systemd-run");
    c.args(["--user", "--wait", "--collect", "-q"]);
    for s in settings {
        c.arg("-p").arg(s);
    }
    c.arg(program).arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().is_ok_and(|s| s.success())
}

/// Left in a service file when the server didn't start in its box, so it isn't tried over and over.
const NO_BOX: &str = "# It didn't start locked in.";

/// Write a server's service file. Returns whether it changed.
fn write_unit(cfg: &ServerConfig, program: &Path, boxed: bool) -> Result<bool, String> {
    let file = unit_file(cfg).ok_or("No settings folder")?;
    let q = |p: &Path| format!("\"{}\"", p.display().to_string().replace('%', "%%").replace('"', "\\\""));
    let mut settings = if boxed { box_settings(cfg, program) } else { vec![NO_BOX.into()] };
    if boxed && !box_works(&settings, program) {
        settings.clear();
    }
    let locked: String = settings.iter().map(|l| format!("{l}\n")).collect();
    let text = format!(
        "[Unit]\nDescription=Hearth server: {name}\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\nExecStart={prog} --server --data {data}\nRestart=on-failure\nRestartSec=5\n{locked}\n\
         [Install]\nWantedBy=default.target\n",
        name = cfg.name.replace(['\n', '%'], " "),
        prog = q(program),
        data = q(&cfg.data_dir),
    );
    if std::fs::read_to_string(&file).ok().as_ref() == Some(&text) {
        return Ok(false);
    }
    if settings.is_empty() {
        crate::settings::log_line("hosting: this system can't lock a server in, so it runs without that");
    }
    std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| format!("Couldn't save {}: {e}", file.display()))?;
    systemctl(&["daemon-reload"])?;
    Ok(true)
}

/// Bring the service file of a server up to what this version writes. It counts from the
/// server's next start.
pub fn refresh_unit(cfg: &ServerConfig) -> Result<(), String> {
    let old = unit_file(cfg).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    write_unit(cfg, &server_program(), !old.contains(NO_BOX)).map(|_| ())
}

/// Let a server run without its box: it doesn't start in it.
pub fn give_up_box(cfg: &ServerConfig) {
    if let Err(e) = write_unit(cfg, &server_program(), false) {
        crate::settings::log_line(&format!("hosting: {e}"));
    }
}

/// Whether a server's service file puts it in its box.
pub fn boxed(cfg: &ServerConfig) -> bool {
    unit_file(cfg).and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|t| t.contains("HEARTH_LOCKED=1"))
}

/// Start a host automatically when the computer starts (or, without systemd, when you log in).
/// Turning it on doesn't restart a server that's already running.
pub fn set_autostart(enabled: bool, cfg: &ServerConfig) -> Result<(), String> {
    let legacy = autostart_file(cfg);
    if have_systemd() {
        if let Some(f) = &legacy {
            let _ = std::fs::remove_file(f);
        }
        let (Some(unit), Some(file)) = (unit_name(cfg), unit_file(cfg)) else { return Err("No settings folder".into()) };
        if !enabled {
            if file.exists() {
                let _ = systemctl(&["disable", &unit]);
                let _ = std::fs::remove_file(&file);
                let _ = systemctl(&["daemon-reload"]);
                let _ = crate::keeper::set_timer();
            }
            return Ok(());
        }
        write_config(cfg)?;
        let program = refresh_server_program()?;
        write_unit(cfg, &program, true)?;
        systemctl(&["enable", &unit]).map_err(|e| format!("Couldn't set the server to start with the computer: {e}"))?;
        ensure_linger();
        return crate::keeper::set_timer();
    }
    let file = legacy.ok_or("No autostart folder")?;
    if !enabled {
        let _ = std::fs::remove_file(file);
        return Ok(());
    }
    write_config(cfg)?;
    std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Hearth host: {}\nComment=Keeps your Hearth server running\nExec=\"{}\" --server --data \"{}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        cfg.name,
        exe()?.display(),
        cfg.data_dir.display()
    );
    std::fs::write(file, text).map_err(|e| e.to_string())
}

/// Run once per start of the app: servers set to start by themselves get the service form
/// (older versions used a log-in entry), and the copy they run is brought up to this version.
/// `first_time`: turn starting-with-the-computer on for every hosted server (new default).
pub fn upkeep_autostart(hosted: &[ServerConfig], first_time: bool) {
    let mut any = false;
    for cfg in hosted {
        let legacy = autostart_file(cfg).map_or(false, |p| p.exists());
        if first_time || (legacy && have_systemd()) {
            if let Err(e) = set_autostart(true, cfg) {
                crate::settings::log_line(&format!("hosting: couldn't set \"{}\" to start with the computer: {e}", cfg.name));
            }
        }
        any |= service_installed(cfg);
    }
    if any {
        if let Err(e) = refresh_server_program() {
            crate::settings::log_line(&format!("hosting: {e}"));
        } else {
            for cfg in hosted.iter().filter(|c| service_installed(c)) {
                if let Err(e) = refresh_unit(cfg) {
                    crate::settings::log_line(&format!("hosting: {e}"));
                }
            }
        }
        if let Err(e) = crate::keeper::set_timer() {
            crate::settings::log_line(&format!("hosting: {e}"));
        }
    }
}

/// A folder for a new hosted server.
pub fn new_server_dir() -> PathBuf {
    let root = crate::server::servers_root();
    let mut i = 1;
    loop {
        let p = root.join(if i == 1 { "server".to_string() } else { format!("server-{i}") });
        if !p.exists() {
            return p;
        }
        i += 1;
    }
}
