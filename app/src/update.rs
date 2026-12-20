//! Updates. Each release publishes `latest.json` (version, size, SHA-256 of the AppImage) next to
//! the AppImage on GitHub. Hearth reads it now and then; when there's a newer version and Hearth
//! runs as an AppImage it can replace, it downloads the new one beside the old, checks its
//! SHA-256 and that it starts and reports the expected version, swaps it into place (the running
//! copy keeps working from the old file) and offers to restart. Other installs only get told.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const REPO: &str = "HubertPubertPringleCan/Hearth";

/// Where the newest release describes itself (`HEARTH_UPDATE_URL` replaces it, for tests).
fn manifest_url() -> String {
    std::env::var("HEARTH_UPDATE_URL").unwrap_or_else(|_| format!("https://github.com/{REPO}/releases/latest/download/latest.json"))
}

pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

#[derive(Deserialize, Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    /// The AppImage's address (relative to the manifest when it isn't a full address).
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn parse(v: &str) -> Option<(u64, u64, u64)> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|x| x.parse::<u64>().ok());
    Some((p.next()??, p.next()??, p.next().flatten().unwrap_or(0)))
}

/// `a` is a later version than `b`.
pub fn newer(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(x), Some(y)) if x > y)
}

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--proto", "=https,http", "--retry", "2"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl isn't available ({e})"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let e = String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("curl: ").to_string();
        // "(22) The requested URL returned error: 404" → something people can read.
        let e = e.split_once(") ").filter(|(n, _)| n.starts_with('(')).map(|(_, r)| r.to_string()).unwrap_or(e);
        Err(if e.contains("error: 404") { "nothing was found at the update address".into() } else if e.contains("resolve host") { "you seem to be offline".into() } else { e })
    }
}

/// The newest release, if it's newer than this one.
pub fn check() -> Result<Option<UpdateInfo>, String> {
    let url = manifest_url();
    let body = curl(&["--max-time", "20", &url]).map_err(|e| format!("Couldn't check for updates: {e}"))?;
    let mut info: UpdateInfo = serde_json::from_slice(&body).map_err(|_| "The update information didn't make sense.".to_string())?;
    if !info.url.contains("://") {
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        info.url = format!("{base}/{}", info.url);
    }
    Ok(newer(&info.version, current()).then_some(info))
}

/// The AppImage this copy runs from, when Hearth can replace it (its folder is writable).
pub fn replaceable_appimage() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("APPIMAGE")?);
    let dir = p.parent()?;
    let probe = dir.join(".hearth-write-test");
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    (ok && p.is_file()).then_some(p)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Download, check and put the new version in place of `target`. `got` counts downloaded bytes.
pub fn install(info: &UpdateInfo, target: &Path, got: Arc<AtomicU64>) -> Result<(), String> {
    let dir = target.parent().ok_or("No folder")?;
    let part = dir.join(format!(".{}.update", target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    let _ = std::fs::remove_file(&part);
    let mut child = Command::new("curl")
        .args(["-fsSL", "--proto", "=https,http", "--retry", "2", "--max-time", "900", "-o"])
        .arg(&part)
        .arg(&info.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl isn't available ({e})"))?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        got.store(std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0), Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(150));
    };
    let fail = |e: String| {
        let _ = std::fs::remove_file(&part);
        Err(e)
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            use std::io::Read;
            let _ = e.read_to_string(&mut err);
        }
        return fail(format!("The download failed: {}", err.trim().trim_start_matches("curl: ")));
    }
    got.store(info.size, Ordering::Relaxed);
    match sha256_file(&part) {
        Ok(h) if h.eq_ignore_ascii_case(info.sha256.trim()) => {}
        Ok(_) => return fail("The download was damaged (its checksum doesn't match), so it wasn't used.".into()),
        Err(e) => return fail(format!("Couldn't check the download: {e}")),
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755));
    // It must start and say it's the version expected.
    let said = Command::new(&part)
        .arg("--version")
        .env_remove("APPIMAGE")
        .stdin(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    if !said.contains(&info.version) {
        return fail(format!("The new version didn't start properly (it said \"{}\"), so it wasn't used.", said.trim()));
    }
    std::fs::rename(&part, target).map_err(|e| format!("Couldn't put the new version in place: {e}"))?;
    crate::settings::log_line(&format!("updated {} from {} to {}", target.display(), current(), info.version));
    Ok(())
}

/// Start the (new) AppImage once this copy has quit.
pub fn relaunch(target: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(target);
    if let Ok(a) = std::env::var("HEARTH_RELAUNCH_ARGS") {
        cmd.args(a.split_whitespace()); // tests only
    }
    cmd.env("HEARTH_WAIT_FOR_PID", std::process::id().to_string())
        .env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("Couldn't start the new version: {e}"))
}

/// Started by [`relaunch`]: wait (up to 15 s) for the old copy to finish quitting first, so this
/// one doesn't just hand over to it.
pub fn wait_for_old_copy() {
    let Some(pid) = std::env::var("HEARTH_WAIT_FOR_PID").ok().and_then(|p| p.parse::<i32>().ok()) else { return };
    // Called first thing in main, before any other thread exists.
    std::env::remove_var("HEARTH_WAIT_FOR_PID");
    for _ in 0..150 {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
