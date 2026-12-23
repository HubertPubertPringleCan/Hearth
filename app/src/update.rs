//! Updates. Each release publishes `latest.json` (version, size, SHA-256 of the AppImage) next to
//! the AppImage on GitHub. Hearth reads it now and then; when there's a newer version and Hearth
//! runs as an AppImage it can replace, it downloads the new one beside the old, checks its
//! SHA-256 and that it starts and reports the expected version, swaps it into place (the running
//! copy keeps working from the old file) and offers to restart. Other installs only get told.
//! Nothing in `latest.json` counts unless it's signed with a key built into Hearth (`signed`).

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
    /// The maker's signature over all of the above.
    #[serde(default)]
    pub signature: String,
}

impl UpdateInfo {
    /// Exactly what gets signed (`tools/publish.sh` writes the same).
    fn signed_text(&self) -> String {
        format!("hearth update\nversion {}\nurl {}\nsha256 {}\nsize {}\n", self.version, self.url, self.sha256, self.size)
    }

    fn check_signature(&self, keys: &[[u8; 32]]) -> Result<(), String> {
        // No line breaks, or the text could be read in two ways.
        let plain = |s: &str| !s.is_empty() && s.len() < 300 && s.chars().all(|c| c.is_ascii_graphic());
        if plain(&self.version) && plain(&self.url) && plain(&self.sha256) && crate::signed::good(self.signed_text().as_bytes(), &self.signature, keys) {
            return Ok(());
        }
        let name = if parse(&self.version).is_some() && plain(&self.version) { format!("Hearth {}", self.version) } else { "An update".into() };
        Err(format!("{name} was offered, but it isn't signed by Hearth's maker, so it was ignored. Don't install it by hand either until you've asked them."))
    }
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

pub fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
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
    check_at(&manifest_url(), &crate::signed::keys())
}

fn check_at(url: &str, keys: &[[u8; 32]]) -> Result<Option<UpdateInfo>, String> {
    let body = curl(&["--max-time", "20", "--max-filesize", "100000", url]).map_err(|e| format!("Couldn't check for updates: {e}"))?;
    let mut info: UpdateInfo = serde_json::from_slice(&body).map_err(|_| "The update information didn't make sense.".to_string())?;
    if !newer(&info.version, current()) {
        return Ok(None);
    }
    info.check_signature(keys)?;
    if !info.url.contains("://") {
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(url);
        info.url = format!("{base}/{}", info.url);
    }
    Ok(Some(info))
}

/// For whoever publishes: this copy would accept `manifest` for the file `appimage`.
pub fn check_release(manifest: &Path, appimage: &Path) -> Result<String, String> {
    let info: UpdateInfo = serde_json::from_slice(&std::fs::read(manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    info.check_signature(&crate::signed::keys())?;
    let size = std::fs::metadata(appimage).map_err(|e| e.to_string())?.len();
    if info.version != current() || info.size != size || info.sha256 != sha256_file(appimage)? {
        return Err("The signature is good, but it's for another file or version.".into());
    }
    Ok(format!("Hearth {} is signed and complete.", info.version))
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

pub fn sha256_file(path: &Path) -> Result<String, String> {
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
        .args(["-fsSL", "--proto", "=https,http", "--retry", "2", "--max-time", "900", "--max-filesize", &info.size.to_string(), "-o"])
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    const KEY: &str = include_str!("testdata/test-key.pub");
    const OTHER: &str = include_str!("testdata/other-key.pub");
    /// A pretend Hearth 99.0.0 and its `latest.json`, signed with KEY.
    const APP: &str = include_str!("testdata/app.sh");
    const MANIFEST: &str = include_str!("testdata/latest.json");

    /// Serves the two files, at an address of its own.
    fn site(manifest: String, app: String) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/latest.json", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut b = [0; 2000];
                let n = c.read(&mut b).unwrap();
                let body = if b[..n].starts_with(b"GET /latest.json") { &manifest } else { &app };
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        at
    }

    fn look(manifest: &str, key: &str) -> Result<Option<UpdateInfo>, String> {
        check_at(&site(manifest.into(), String::new()), &crate::signed::read_keys(key))
    }

    #[test]
    fn only_signed_updates_count() {
        assert_eq!(look(MANIFEST, KEY).unwrap().unwrap().version, "99.0.0");
        assert!(look(MANIFEST, &format!("# note\n{OTHER}{KEY}")).unwrap().is_some());
        // Another key's owner, no keys at all, or no signature.
        let no = |m: &str, k: &str| assert!(look(m, k).unwrap_err().contains("isn't signed"), "{m}");
        no(MANIFEST, OTHER);
        no(MANIFEST, "");
        let mut j: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        let sig = j["signature"].as_str().unwrap().to_string();
        for (field, bad) in [
            ("version", serde_json::json!("99.0.1")),
            ("url", serde_json::json!("https://example.org/app")),
            ("sha256", serde_json::json!("00".repeat(32))),
            ("size", serde_json::json!(1)),
            ("signature", serde_json::json!("")),
            // Signed with the right key, but not as a Hearth update.
            ("signature", serde_json::json!(include_str!("testdata/other-purpose.sig"))),
            ("signature", serde_json::json!(include_str!("testdata/other-signer.sig"))),
        ] {
            let was = std::mem::replace(&mut j[field], bad);
            no(&j.to_string(), KEY);
            j[field] = was;
        }
        // Every way of damaging the signature by one letter, or cutting it short.
        let keys = crate::signed::read_keys(KEY);
        let info: UpdateInfo = serde_json::from_str(MANIFEST).unwrap();
        for i in 0..sig.trim_end().len() {
            let mut s = sig.clone().into_bytes();
            if s[i] == b'\n' {
                continue;
            }
            s[i] = if s[i] == b'A' { b'B' } else { b'A' };
            let changed = UpdateInfo { signature: String::from_utf8(s).unwrap(), ..info.clone() };
            assert!(changed.check_signature(&keys).is_err(), "letter {i}");
            assert!(UpdateInfo { signature: sig[..i].into(), ..info.clone() }.check_signature(&keys).is_err());
        }
        // Older versions stay uninteresting, signed or not.
        assert!(look(r#"{"version":"1.0.0","url":"x","sha256":"x","size":1}"#, KEY).unwrap().is_none());
    }

    #[test]
    fn installs_the_signed_file_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("hearth-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("Hearth.AppImage");
        let ran = dir.join("ran");
        let keys = crate::signed::read_keys(KEY);
        // Someone swaps the file: same length, and longer.
        let evil = format!("#!/bin/sh\ntouch '{}'\necho Hearth 99.0.0\n", ran.display());
        for app in [APP.replace("99.0.0", "99.0.1"), evil.clone(), format!("{evil}{}", "#".repeat(5000))] {
            std::fs::write(&target, "old").unwrap();
            let info = check_at(&site(MANIFEST.into(), app), &keys).unwrap().unwrap();
            assert!(install(&info, &target, Default::default()).is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
            assert!(!ran.exists(), "it was started before it was checked");
        }
        let info = check_at(&site(MANIFEST.into(), APP.into()), &keys).unwrap().unwrap();
        install(&info, &target, Default::default()).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), APP);
        assert!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o111 != 0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
