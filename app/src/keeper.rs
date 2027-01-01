//! Keeps hosted servers up to date with nobody at the computer. A systemd timer runs
//! `hearth --update-servers` every quarter of an hour. It installs a newer signed version where
//! servers run from (`update` does the checking), then restarts each server that runs another
//! version, once nobody is in a call on it. If a server doesn't come back with the new version, the
//! old one is put back and that version isn't tried again.
//!
//! The servers themselves can't do this: they're locked in and can't change their own program.

use crate::hosting::{self, server_program, systemctl};
use crate::proto::*;
use crate::server::ServerConfig;
use crate::update;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const UNIT: &str = "hearth-update";

fn say(text: &str) {
    println!("{text}");
    crate::settings::log_line(&format!("servers: {text}"));
}

/// The version of the Hearth at `program`.
pub fn version_of(program: &Path) -> Option<String> {
    let out = Command::new(program).arg("--version").env_remove("APPIMAGE").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().strip_prefix("Hearth ").map(String::from)
}

fn beside(ext: &str) -> PathBuf {
    server_program().with_extension(ext)
}

/// The version that servers here didn't come back with.
fn refused() -> Option<String> {
    std::fs::read_to_string(beside("refused")).ok().map(|v| v.trim().to_string())
}

/// Whether servers should keep the program they have, rather than get this copy's version.
pub fn keep_program() -> bool {
    let have = version_of(&server_program());
    have.as_deref().is_some_and(|v| update::newer(v, update::current())) || (have.is_some() && refused().as_deref() == Some(update::current()))
}

/// The folder in a service file's `--data "…"`.
fn data_dir(unit: &str) -> Option<PathBuf> {
    let line = unit.lines().find(|l| l.starts_with("ExecStart="))?;
    let s = line.split_once("--data \"")?.1.strip_suffix('"')?;
    Some(PathBuf::from(s.replace("\\\"", "\"").replace("%%", "%")))
}

/// The servers that start with the computer and want to be kept up to date.
fn servers() -> Vec<ServerConfig> {
    let Ok(base) = crate::settings::config_base() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(base.join("systemd").join("user")) else { return Vec::new() };
    let mut v: Vec<ServerConfig> = rd
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("hearth-server-") && n.ends_with(".service")))
        .filter_map(|e| {
            let dir = data_dir(&std::fs::read_to_string(e.path()).ok()?)?;
            let cfg: ServerConfig = serde_json::from_str(&std::fs::read_to_string(dir.join("server.json")).ok()?).ok()?;
            Some(ServerConfig { data_dir: dir, ..cfg })
        })
        .filter(|c| c.auto_update)
        .collect();
    v.sort_by(|a, b| a.data_dir.cmp(&b.data_dir));
    v
}

/// What a running server says about itself.
struct Said {
    version: String,
    in_call: u32,
    locked: bool,
}

/// Versions up to 1.0.9 can't say.
fn ask(cfg: &ServerConfig) -> Option<Said> {
    let port = hosting::status(cfg)?.port;
    let key = std::fs::read_to_string(cfg.data_dir.join("local.key")).ok()?;
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    std::io::Write::write_all(&mut s, &encode_json(&C2S::HostState { key })).ok()?;
    match serde_json::from_slice(&read_packet(&mut s).ok()?.1) {
        Ok(S2C::HostState { version, in_call, locked }) => Some(Said { version, in_call, locked }),
        _ => None,
    }
}

/// Whether a server may be restarted now. Someone alone in a call, and servers that can't say who
/// is, wait for the early morning.
fn good_moment(in_call: Option<u32>, hour: u32) -> bool {
    match in_call {
        Some(0) => true,
        Some(n) if n > 1 => false,
        _ => (4..6).contains(&hour),
    }
}

fn hour() -> u32 {
    if let Some(h) = std::env::var("HEARTH_TEST_HOUR").ok().and_then(|h| h.parse().ok()) {
        return h; // tests only
    }
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_hour as u32
    }
}

/// It runs version `want`, in its box if it's to have one.
fn as_wanted(cfg: &ServerConfig, said: &Said, want: &str) -> bool {
    said.version == want && (said.locked || !hosting::boxed(cfg))
}

/// Restart a server and see that it's back as it should be.
fn restart(cfg: &ServerConfig, want: &str) -> bool {
    hosting::stop_for_update(cfg);
    if let Some(unit) = hosting::unit_name(cfg) {
        if let Err(e) = systemctl(&["restart", &unit]) {
            say(&format!("\"{}\": {e}", cfg.name));
        }
    }
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(500));
        if ask(cfg).is_some_and(|s| as_wanted(cfg, &s, want)) {
            return true;
        }
    }
    false
}

/// One round: what the timer runs.
pub fn run() {
    let servers = servers();
    if servers.is_empty() {
        println!("No server here is set to update itself.");
        return;
    }
    // Servers set up by 1.0.10 or older move to the plain program and into their box.
    if let Err(e) = hosting::refresh_server_program() {
        return say(&e);
    }
    let program = server_program();
    let old = beside("before");
    match update::check() {
        Ok(Some(info)) if refused().as_deref() != Some(info.version.as_str()) => {
            // Kept in case servers don't start with the new one.
            if let Err(e) = std::fs::copy(&program, &old) {
                return say(&format!("couldn't keep a copy of the old version, so nothing was updated: {e}"));
            }
            match update::install(&info, &beside("appimage"), Default::default()) {
                Ok(()) => match unpack(&info.version, &program) {
                    Ok(()) => say(&format!("downloaded Hearth {}", info.version)),
                    Err(e) => {
                        let _ = std::fs::write(beside("refused"), &info.version);
                        say(&format!("Hearth {} can't run servers here, so they stay as they are: {e}", info.version));
                    }
                },
                Err(e) => say(&e),
            }
        }
        Ok(_) => {}
        Err(e) => println!("{e}"),
    }
    if let Err(e) = set_timer() {
        say(&e);
    }
    let Some(want) = version_of(&program) else { return say("the servers' program doesn't start") };
    for cfg in servers {
        if let Err(e) = hosting::refresh_unit(&cfg) {
            say(&e);
        }
        let active = hosting::unit_name(&cfg).is_some_and(|u| systemctl(&["is-active", &u]).is_ok());
        if !active {
            continue; // stopped on purpose
        }
        let now = ask(&cfg);
        if now.as_ref().is_some_and(|s| as_wanted(&cfg, s, &want)) {
            continue;
        }
        match &now {
            Some(s) => println!("\"{}\" runs Hearth {}, with {} in calls.", cfg.name, s.version, s.in_call),
            None => println!("\"{}\" runs an older Hearth that can't say whether it's in use.", cfg.name),
        }
        if !good_moment(now.as_ref().map(|s| s.in_call), hour()) {
            println!("\"{}\" gets Hearth {want} later: it may be in use.", cfg.name);
            continue;
        }
        if restart(&cfg, &want) {
            say(&format!("\"{}\" now runs Hearth {want}{}", cfg.name, if hosting::boxed(&cfg) { ", locked in" } else { "" }));
            continue;
        }
        // Maybe only the box is new, and that's what it can't start in.
        if hosting::boxed(&cfg) && now.as_ref().is_none_or(|s| !s.locked) {
            hosting::give_up_box(&cfg);
            if restart(&cfg, &want) {
                say(&format!("\"{}\" doesn't start locked in, so it runs Hearth {want} without that", cfg.name));
                continue;
            }
        }
        let before = version_of(&old).filter(|v| *v != want);
        let Some(before) = before else { return say(&format!("\"{}\" didn't come back with Hearth {want}", cfg.name)) };
        let _ = std::fs::write(beside("refused"), &want);
        if let Err(e) = std::fs::rename(&old, &program) {
            return say(&format!("\"{}\" didn't come back with Hearth {want}, and the old version couldn't be put back: {e}", cfg.name));
        }
        let back = restart(&cfg, &before) || hosting::status(&cfg).is_some();
        return say(&format!("\"{}\" didn't start with Hearth {want}, so Hearth {before} was put back{}", cfg.name, if back { "" } else { ", but that didn't start either" }));
    }
}

/// Take the program out of the AppImage just downloaded and checked, and put it where servers run it.
fn unpack(version: &str, program: &Path) -> Result<(), String> {
    let (app, new) = (beside("appimage"), beside("new"));
    let out = Command::new(&app).arg("--unpack-program").arg(&new).env_remove("APPIMAGE").stdin(Stdio::null()).output();
    let _ = std::fs::remove_file(&app);
    let out = out.map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("it couldn't be unpacked ({})", String::from_utf8_lossy(&out.stderr).trim()));
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755));
    if version_of(&new).as_deref() != Some(version) {
        let _ = std::fs::remove_file(&new);
        return Err("it doesn't start".into());
    }
    std::fs::rename(&new, program).map_err(|e| e.to_string())
}

/// Have the timer running while there's a server to look after, and gone when there isn't.
pub fn set_timer() -> Result<(), String> {
    let dir = crate::settings::config_base()?.join("systemd").join("user");
    let (service, timer) = (dir.join(format!("{UNIT}.service")), dir.join(format!("{UNIT}.timer")));
    let name = format!("{UNIT}.timer");
    if servers().is_empty() {
        if timer.exists() {
            let _ = systemctl(&["disable", "--now", &name]);
            let _ = std::fs::remove_file(&timer);
            let _ = std::fs::remove_file(&service);
            let _ = systemctl(&["daemon-reload"]);
        }
        return Ok(());
    }
    let program = server_program().display().to_string().replace('%', "%%").replace('"', "\\\"");
    let files = [
        (service, format!("[Unit]\nDescription=Update Hearth servers\n\n[Service]\nType=oneshot\nExecStart=\"{program}\" --update-servers\nTimeoutStartSec=30min\n")),
        (timer, "[Unit]\nDescription=Keep Hearth servers up to date\n\n[Timer]\nOnStartupSec=3min\nOnUnitInactiveSec=15min\n\n[Install]\nWantedBy=timers.target\n".to_string()),
    ];
    let mut changed = false;
    for (path, text) in &files {
        if std::fs::read_to_string(path).ok().as_ref() != Some(text) {
            std::fs::write(path, text).map_err(|e| format!("Couldn't save {}: {e}", path.display()))?;
            changed = true;
        }
    }
    if changed {
        systemctl(&["daemon-reload"])?;
    }
    systemctl(&["enable", "--now", &name]).map(|_| ()).map_err(|e| format!("The server won't update by itself: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_left_alone() {
        for h in 0..24 {
            let night = h == 4 || h == 5;
            assert!(good_moment(Some(0), h));
            assert!(!good_moment(Some(2), h) && !good_moment(Some(9), h));
            assert_eq!(good_moment(Some(1), h), night);
            assert_eq!(good_moment(None, h), night);
        }
    }

    #[test]
    fn finds_a_servers_folder() {
        let unit = "[Service]\nExecStart=\"/a b/hearth\" --server --data \"/x/my \\\"50%%\\\" server\"\nRestart=on-failure\n";
        assert_eq!(data_dir(unit), Some(PathBuf::from("/x/my \"50%\" server")));
        assert_eq!(data_dir("[Service]\nExecStart=/bin/true\n"), None);
    }
}
