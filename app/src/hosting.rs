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

fn port_answers(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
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

/// Stop the host on `port` (process `pid` if known) and make sure the port is free again.
pub fn stop_port(port: u16, pid: Option<i32>) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        use std::io::Write;
        let _ = s.write_all(&encode_json(&C2S::Shutdown));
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
    let st = status(cfg);
    let port = st.as_ref().map(|s| s.port).unwrap_or(cfg.port);
    let pid = st
        .map(|s| s.pid as i32)
        .filter(|p| *p > 0)
        .or_else(|| std::fs::read_to_string(cfg.data_dir.join("server.pid")).ok().and_then(|p| p.trim().parse().ok()));
    if stop_port(port, pid) {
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

fn autostart_file(cfg: &ServerConfig) -> Option<PathBuf> {
    let name = cfg.data_dir.file_name()?.to_string_lossy().to_string();
    Some(crate::settings::config_base().ok()?.join("autostart").join(format!("hearth-host-{name}.desktop")))
}

pub fn autostart_enabled(cfg: &ServerConfig) -> bool {
    autostart_file(cfg).map_or(false, |p| p.exists())
}

/// Start a host automatically when you log in.
pub fn set_autostart(enabled: bool, cfg: &ServerConfig) -> Result<(), String> {
    let file = autostart_file(cfg).ok_or("No autostart folder")?;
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
