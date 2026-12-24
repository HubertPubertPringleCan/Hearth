//! Getting the sound of an online video for the soundboard (and the test stream's gameplay
//! clip), with yt-dlp (open source,
//! github.com/yt-dlp/yt-dlp). Hearth keeps its own copy, fetched the first time it's needed and
//! checked against the project's published SHA-256, and refreshes it now and then because video
//! sites change often. If a site refuses the quick way, Hearth also fetches QuickJS (a small
//! JavaScript engine yt-dlp can use) and tries once more.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
/// Look for a newer yt-dlp when Hearth's copy was last checked this long ago.
const CHECK_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
/// Longest video taken, in seconds (the crop editor unpacks it to disk while it's open).
pub const LONGEST: u64 = 3 * 3600;
pub const CANCELLED: &str = "Cancelled.";

#[derive(Clone, Debug, PartialEq)]
pub struct Grabbed {
    pub file: PathBuf,
    pub title: String,
    /// Where the link itself starts (`…&t=90`), in seconds.
    pub start: f64,
    /// How long it is, in seconds (0 when the site doesn't say).
    pub seconds: f64,
}

/// A download under way: what it's doing, and its result once finished.
#[derive(Clone)]
pub struct Grab {
    pub status: Arc<Mutex<String>>,
    pub result: Arc<Mutex<Option<Result<Grabbed, String>>>>,
    /// What was found, known before it's all here: its title and length in seconds.
    pub found: Arc<Mutex<Option<(String, f64)>>>,
    cancel: Arc<AtomicBool>,
    /// The running program's process group (0 = none).
    group: Arc<AtomicI32>,
}

impl Grab {
    /// Fetch `url`'s sound to `stem`.EXT in the background. `wake` runs whenever something changes.
    pub fn start(url: &str, stem: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let url = url.to_string();
        let leftovers = stem.clone();
        Self::spawn(leftovers, wake, move |g, wake| g.fetch(&clean_link(&url)?, &stem, wake))
    }

    /// Fetch a song for the music player: a YouTube video, or the first one found for some words.
    pub fn song(query: &crate::music::Query, stem: PathBuf) -> Self {
        let what = query.for_ytdlp();
        Self::spawn(stem.clone(), || {}, move |g, wake| g.fetch(&what, &stem, wake))
    }

    /// Fetch `seconds` of `url`'s picture (no sound, 4K at most) from `start` on, to `to`.
    pub fn clip(url: &str, start: f64, seconds: f64, to: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let url = url.to_string();
        Self::spawn(to.with_extension("part"), wake, move |g, wake| g.fetch_clip(&url, start, seconds, &to, wake))
    }

    /// Fetch the sound that belongs to the gameplay clip that's already here.
    pub fn clip_sound(url: &str, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let url = url.to_string();
        let to = crate::clip::sound_path();
        let stem = to.with_file_name("sound-part");
        Self::spawn(stem.clone(), wake, move |g, wake| {
            let (start, seconds) = crate::clip::Clip::open(&crate::clip::path())?.span().ok_or("The gameplay video doesn't say where it starts.")?;
            let got = g.fetch(&url, &stem, wake)?;
            g.say(wake, "Cutting out its sound…");
            let part = crate::media::unpack_sound(&got.file).and_then(|u| u.part(start, start + seconds));
            let _ = std::fs::remove_file(&got.file);
            crate::media::write_wav(&to, &part?).map_err(|e| format!("Couldn't save the sound: {e}"))?;
            Ok(Grabbed { file: to, title: String::new(), start, seconds })
        })
    }

    fn spawn(
        stem: PathBuf,
        wake: impl Fn() + Send + Sync + 'static,
        work: impl FnOnce(&Grab, &dyn Fn()) -> Result<Grabbed, String> + Send + 'static,
    ) -> Self {
        let g = Grab {
            status: Arc::new(Mutex::new("Starting…".into())),
            result: Arc::new(Mutex::new(None)),
            found: Arc::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            group: Arc::new(AtomicI32::new(0)),
        };
        let g2 = g.clone();
        std::thread::spawn(move || {
            let mut r = work(&g2, &wake);
            if g2.cancel.load(Ordering::Relaxed) {
                r = Err(CANCELLED.into());
            }
            if r.is_err() {
                remove_leftovers(&stem);
            }
            *g2.result.lock().unwrap() = Some(r);
            wake();
        });
        g
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.kill();
    }

    fn kill(&self) {
        let g = self.group.load(Ordering::Relaxed);
        if g > 1 {
            // The whole group: yt-dlp runs as a starter plus the real program.
            unsafe { libc::kill(-g, libc::SIGKILL) };
        }
    }

    fn say(&self, wake: &dyn Fn(), text: impl Into<String>) {
        *self.status.lock().unwrap() = text.into();
        wake();
    }

    fn fetch(&self, url: &str, stem: &Path, wake: &dyn Fn()) -> Result<Grabbed, String> {
        let tool = self.tool(false, wake)?.0;
        let first = match self.run(&tool, url, stem, None, wake) {
            Ok(g) => return Ok(g),
            Err(e) => e,
        };
        if self.cancel.load(Ordering::Relaxed) || !worth_retrying(&first) {
            return Err(explain(&first));
        }
        crate::settings::log_line(&format!("soundboard link, first try: {first}"));
        remove_leftovers(stem);
        // Refused: try with the newest yt-dlp and a JavaScript engine.
        let tool = self.tool(true, wake)?.0;
        let js = self.quickjs(wake)?;
        self.run(&tool, url, stem, Some(&js), wake).map_err(|e| {
            crate::settings::log_line(&format!("soundboard link, second try: {e}"));
            explain(&e)
        })
    }

    fn fetch_clip(&self, url: &str, start: f64, seconds: f64, to: &Path, wake: &dyn Fn()) -> Result<Grabbed, String> {
        let part = to.with_extension("part");
        let r = self.fetch_clip_to(url, start, seconds, &part, to, wake);
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        r
    }

    fn fetch_clip_to(&self, url: &str, start: f64, seconds: f64, part: &Path, to: &Path, wake: &dyn Fn()) -> Result<Grabbed, String> {
        std::fs::create_dir_all(to.parent().unwrap_or(Path::new("."))).map_err(|e| format!("Couldn't make the folder: {e}"))?;
        let tool = self.tool(false, wake)?.0;
        let list = match self.playlist(&tool, url, None, wake) {
            Ok(l) => l,
            Err(e) if self.cancel.load(Ordering::Relaxed) || !worth_retrying(&e) => return Err(explain(&e)),
            Err(e) => {
                crate::settings::log_line(&format!("gameplay clip, first try: {e}"));
                let tool = self.tool(true, wake)?.0;
                let js = self.quickjs(wake)?;
                self.playlist(&tool, url, Some(&js), wake).map_err(|e| {
                    crate::settings::log_line(&format!("gameplay clip, second try: {e}"));
                    explain(&e)
                })?
            }
        };
        let list = crate::update::curl(&["--proto", "=https", "--max-time", "20", &list]).map_err(|e| format!("Couldn't get the video: {e}"))?;
        let pieces = crate::clip::pick_pieces(&String::from_utf8_lossy(&list), start, seconds).ok_or("The site sent the video in a form Hearth can't use.")?;
        // All pieces after each other into one file. The addresses go through curl's input.
        let out = std::fs::File::create(part).map_err(|e| format!("Couldn't save the video: {e}"))?;
        let mut child = Command::new("curl")
            .args(["-fsSL", "--fail-early", "--proto", "=https", "--connect-timeout", "15", "--speed-limit", "1000", "--speed-time", "20", "-K", "-"])
            .stdin(Stdio::piped())
            .stdout(out)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("curl isn't available ({e})"))?;
        self.group.store(child.id() as i32, Ordering::Relaxed);
        let urls: String = pieces.iter().map(|p| format!("url = \"{p}\"\n")).collect();
        let _ = child.stdin.take().unwrap().write_all(urls.as_bytes());
        let ok = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s.success();
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.kill();
            }
            let mb = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0) as f64 / 1e6;
            self.say(wake, format!("Getting the gameplay video… {mb:.0} MB"));
            std::thread::sleep(Duration::from_millis(200));
        };
        self.group.store(0, Ordering::Relaxed);
        if !ok {
            return Err("The download didn't finish. Check your connection and try again.".into());
        }
        crate::clip::Clip::open(part)?;
        std::fs::rename(part, to).map_err(|e| e.to_string())?;
        Ok(Grabbed { file: to.to_path_buf(), title: String::new(), start, seconds })
    }

    /// Where the list of a video's pieces is (its best picture up to 4K).
    fn playlist(&self, tool: &Path, url: &str, js: Option<&Path>, wake: &dyn Fn()) -> Result<String, String> {
        self.say(wake, "Looking up the video…");
        let mut cmd = Command::new(tool);
        cmd.args(["--ignore-config", "--no-playlist", "--no-cache-dir", "--no-warnings", "--socket-timeout", "15", "--retries", "3"])
            .args(["-f", "bv[protocol=m3u8_native][height<=2160][vcodec^=vp]/bv[protocol=m3u8_native][height<=2160]"])
            .args(["--print", "HEARTH-URL %(url)s"])
            .arg("--no-js-runtimes");
        if let Some(js) = js {
            cmd.arg("--js-runtimes").arg(format!("quickjs:{}", js.display()));
        }
        let child = cmd
            .arg("--")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("yt-dlp didn't start: {e}"))?;
        self.group.store(child.id() as i32, Ordering::Relaxed);
        if self.cancel.load(Ordering::Relaxed) {
            self.kill();
        }
        let out = child.wait_with_output();
        self.group.store(0, Ordering::Relaxed);
        let out = out.map_err(|e| e.to_string())?;
        let found = String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix("HEARTH-URL ").map(str::to_string));
        found.filter(|u| u.starts_with("https://")).ok_or_else(|| {
            let e = String::from_utf8_lossy(&out.stderr).to_string();
            e.lines().rev().find(|l| l.starts_with("ERROR")).unwrap_or("ERROR: yt-dlp stopped").to_string()
        })
    }

    // ------------------------------------------------------------ the programs

    /// Hearth's yt-dlp, fetched or refreshed when needed. True when it's a different copy now.
    fn tool(&self, check_now: bool, wake: &dyn Fn()) -> Result<(PathBuf, bool), String> {
        let asset = match std::env::consts::ARCH {
            "x86_64" => "yt-dlp_linux",
            "aarch64" => "yt-dlp_linux_aarch64",
            a => return Err(format!("yt-dlp has no download for this kind of computer ({a}).")),
        };
        let bin = folder().join("yt-dlp");
        let age = std::fs::metadata(&bin).and_then(|m| m.modified()).ok().map(|t| t.elapsed().unwrap_or_default());
        if !check_now && age.is_some_and(|a| a < CHECK_AFTER) {
            return Ok((bin, false));
        }
        self.say(wake, "Checking for the newest yt-dlp…");
        let sums = crate::update::curl(&["--max-time", "20", &format!("{RELEASE}/SHA2-256SUMS")]);
        let want = match sums.map(|b| find_sum(&String::from_utf8_lossy(&b), asset)) {
            Ok(Some(w)) => w,
            // Can't check right now: the copy already here will do.
            _ if age.is_some() => return Ok((bin, false)),
            Ok(None) => return Err("yt-dlp's download list didn't make sense.".into()),
            Err(e) => return Err(format!("Couldn't get yt-dlp: {e}")),
        };
        if age.is_some() && crate::update::sha256_file(&bin).as_deref() == Ok(want.as_str()) {
            if let Ok(f) = std::fs::File::open(&bin) {
                let _ = f.set_modified(std::time::SystemTime::now());
            }
            return Ok((bin, false));
        }
        self.download(&format!("{RELEASE}/{asset}"), &want, &bin, "Getting yt-dlp (about 40 MB, once)", wake)?;
        Ok((bin, true))
    }

    /// QuickJS, a fixed version with its known fingerprint.
    fn quickjs(&self, wake: &dyn Fn()) -> Result<PathBuf, String> {
        let (asset, sum) = match std::env::consts::ARCH {
            "x86_64" => ("qjs-linux-x86_64", "85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d"),
            "aarch64" => ("qjs-linux-aarch64", "2c005c7171424a598d31c53c8dc4a0ae2e4958eb6fbb37908c885a307c78187c"),
            a => return Err(format!("QuickJS has no download for this kind of computer ({a}).")),
        };
        let bin = folder().join("qjs-0.18.0");
        if bin.exists() {
            return Ok(bin);
        }
        let url = format!("https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/{asset}");
        self.download(&url, sum, &bin, "Getting a helper for YouTube (3 MB, once)", wake)?;
        Ok(bin)
    }

    /// Download a program, check its fingerprint, and only then put it in place.
    fn download(&self, url: &str, sha256: &str, to: &Path, what: &str, wake: &dyn Fn()) -> Result<(), String> {
        std::fs::create_dir_all(folder()).map_err(|e| format!("Couldn't make {}: {e}", folder().display()))?;
        let part = to.with_extension("part");
        self.say(wake, format!("{what}…"));
        let mut child = Command::new("curl")
            .args(["-fsSL", "--proto", "=https", "--retry", "2", "--max-time", "600", "-o"])
            .arg(&part)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("curl isn't available ({e})"))?;
        self.group.store(child.id() as i32, Ordering::Relaxed);
        let ok = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s.success();
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.kill();
            }
            let mb = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0) as f64 / 1e6;
            self.say(wake, format!("{what}… {mb:.0} MB"));
            std::thread::sleep(Duration::from_millis(200));
        };
        self.group.store(0, Ordering::Relaxed);
        let fail = |e: &str| {
            let _ = std::fs::remove_file(&part);
            Err(e.to_string())
        };
        if !ok {
            return fail("The download didn't finish. Check your connection and try again.");
        }
        if crate::update::sha256_file(&part)? != sha256 {
            return fail("The download was damaged (its fingerprint didn't match), so Hearth didn't use it. Try again.");
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        std::fs::rename(&part, to).map_err(|e| e.to_string())
    }

    // ------------------------------------------------------------ running it

    fn run(&self, tool: &Path, url: &str, stem: &Path, js: Option<&Path>, wake: &dyn Fn()) -> Result<Grabbed, String> {
        self.say(wake, "Looking up the video…");
        let out = format!("{}.%(ext)s", stem.to_string_lossy().replace('%', "%%"));
        let mut cmd = Command::new(tool);
        cmd.args(["--ignore-config", "--no-playlist", "--playlist-items", "1", "--no-mtime", "--no-cache-dir", "--no-warnings"])
            .args(["--socket-timeout", "15", "--retries", "3", "--max-filesize", "1G"])
            .args(["--match-filters", &format!("!is_live & duration<=?{LONGEST}")])
            .args(["-f", "bestaudio[acodec=opus]/bestaudio/best"])
            .args(["--print", "before_dl:HEARTH-INFO [%(title)j,%(start_time|0)s,%(duration|0)s]", "--print", "after_move:HEARTH-FILE %(filepath)s"])
            .args(["--progress", "--newline", "--progress-template", "download:HEARTH-PCT %(progress._percent_str)s"])
            .arg("--no-js-runtimes");
        if let Some(js) = js {
            cmd.arg("--js-runtimes").arg(format!("quickjs:{}", js.display()));
        }
        // After "--" nothing in the link can be taken for an option.
        cmd.arg("-o").arg(out).arg("--").arg(url);
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("yt-dlp didn't start: {e}"))?;
        self.group.store(child.id() as i32, Ordering::Relaxed);
        if self.cancel.load(Ordering::Relaxed) {
            self.kill();
        }
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = stderr.read_to_end(&mut b);
            String::from_utf8_lossy(&b).to_string()
        });
        let (mut file, mut title, mut start, mut seconds) = (None, String::new(), 0.0, 0.0);
        for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
            if let Some(p) = line.strip_prefix("HEARTH-PCT ") {
                self.say(wake, format!("Downloading the sound… {}", p.trim()));
            } else if let Some(i) = line.strip_prefix("HEARTH-INFO ") {
                (title, start, seconds) = parse_info(i);
                *self.found.lock().unwrap() = Some((title.clone(), seconds));
            } else if let Some(f) = line.strip_prefix("HEARTH-FILE ") {
                file = Some(PathBuf::from(f));
            }
        }
        let ok = child.wait().is_ok_and(|s| s.success());
        self.group.store(0, Ordering::Relaxed);
        let errors = errors.join().unwrap_or_default();
        match file.filter(|f| ok && f.is_file()) {
            Some(file) => Ok(Grabbed { file, title, start, seconds }),
            None if ok => Err("skipped".into()),
            None => Err(errors.lines().rev().find(|l| l.starts_with("ERROR")).unwrap_or("ERROR: yt-dlp stopped").to_string()),
        }
    }
}

fn folder() -> PathBuf {
    if let Some(d) = std::env::var_os("HEARTH_YTDL_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("hearth").join("yt-dlp")
}

/// Remove what an unfinished download left (files named after `stem`).
fn remove_leftovers(stem: &Path) {
    let (Some(dir), Some(name)) = (stem.parent(), stem.file_name().map(|n| format!("{}.", n.to_string_lossy()))) else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A web address from what was pasted ("youtu.be/…" without https:// works too).
fn clean_link(text: &str) -> Result<String, String> {
    let t = text.trim();
    let t = if t.contains("://") { t.to_string() } else { format!("https://{t}") };
    let host = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
    if !host.contains('.') || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That doesn't look like a video link. Copy it from the browser's address bar.".into());
    }
    Ok(t)
}

fn find_sum(list: &str, asset: &str) -> Option<String> {
    list.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        let (sum, name) = (w.next()?, w.next()?);
        (name == asset && sum.len() == 64 && sum.chars().all(|c| c.is_ascii_hexdigit())).then(|| sum.to_ascii_lowercase())
    })
}

/// `["Title",90,212]`, as asked for in `run`.
fn parse_info(json: &str) -> (String, f64, f64) {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    (v[0].as_str().unwrap_or("").trim().to_string(), v[1].as_f64().unwrap_or(0.0).max(0.0), v[2].as_f64().unwrap_or(0.0).max(0.0))
}

/// Whether a newer yt-dlp and a JavaScript engine could help, or the answer would be the same.
fn worth_retrying(e: &str) -> bool {
    let e = e.to_lowercase();
    !["skipped", "private video", "video unavailable", "has been removed", "not a valid url", "unsupported url", "name resolution", "copyright"]
        .iter()
        .any(|x| e.contains(x))
}

/// yt-dlp's error in words that say what to do.
fn explain(e: &str) -> String {
    let l = e.to_lowercase();
    if l == "skipped" {
        return format!("That's a live stream, or longer than {} hours, so Hearth can't take it.", LONGEST / 3600);
    }
    if l.contains("not a bot") || l.contains("http error 429") {
        return "YouTube wants proof that you're not a robot. That's common on a VPN: try another VPN server, or try again later.".into();
    }
    if l.contains("confirm your age") || l.contains("age-restricted") {
        return "That video is age-restricted, so it can't be fetched without signing in.".into();
    }
    if l.contains("private video") {
        return "That video is private.".into();
    }
    if l.contains("name resolution") || l.contains("network is unreachable") {
        return "Couldn't reach the site. Check your internet connection.".into();
    }
    if l.contains("unsupported url") {
        return "There's no video Hearth can use at that link.".into();
    }
    // "ERROR: [youtube] abc123: Video unavailable. …" → the readable part.
    let t = e.trim_start_matches("ERROR:").trim();
    let t = if t.starts_with('[') { t.split_once(": ").map(|(_, r)| r).unwrap_or(t) } else { t };
    let t = t.split("; please report").next().unwrap_or(t);
    format!("Couldn't get that: {}", t.chars().take(200).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(clean_link(" https://youtu.be/abc?t=5 ").unwrap(), "https://youtu.be/abc?t=5");
        assert_eq!(clean_link("youtube.com/watch?v=abc").unwrap(), "https://youtube.com/watch?v=abc");
        for bad in ["", "hello", "--exec rm", "file:///etc/passwd", "ftp://example.org/x", "https://a.b/c d"] {
            assert!(clean_link(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn checksums_and_info() {
        let s = "a".repeat(64);
        let list = format!("{}  yt-dlp\n{s}  yt-dlp_linux\n", "b".repeat(64));
        assert_eq!(find_sum(&list, "yt-dlp_linux"), Some(s));
        assert_eq!(find_sum(&list, "yt-dlp_macos"), None);
        assert_eq!(parse_info(r#"["A \"title\"",90,212.5]"#), ("A \"title\"".into(), 90.0, 212.5));
        assert_eq!(parse_info(r#"["x",0]"#), ("x".into(), 0.0, 0.0));
    }

    /// Needs the internet: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn cancelling_stops_at_once_and_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("hearth-grab-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HEARTH_YTDL_DIR", dir.join("tool"));
        let g = Grab::start("https://www.youtube.com/watch?v=aqz-KE-bpKQ", dir.join("sound"), || {});
        // Stop while the program itself is coming down.
        let t = std::time::Instant::now();
        while !g.status.lock().unwrap().contains("MB") && t.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        g.cancel();
        let t = std::time::Instant::now();
        while g.result.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*g.result.lock().unwrap(), Some(Err(CANCELLED.to_string())));
        assert!(t.elapsed() < Duration::from_secs(1));
        assert_eq!(std::fs::read_dir(dir.join("tool")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs the internet, and yt-dlp in HEARTH_CLIP_TEST_TOOL.
    #[test]
    #[ignore]
    fn cancelling_a_clip_leaves_nothing() {
        let Some(tool) = std::env::var_os("HEARTH_CLIP_TEST_TOOL") else { return };
        let dir = std::env::temp_dir().join(format!("hearth-clip-cancel-{}", std::process::id()));
        let g = Grab::spawn(dir.join("clip.part"), || {}, {
            let to = dir.join("clip.mp4");
            move |g, wake| {
                let list = g.playlist(Path::new(&tool), "https://www.youtube.com/watch?v=aqz-KE-bpKQ", None, wake)?;
                assert!(list.starts_with("https://"));
                g.fetch_clip("https://www.youtube.com/watch?v=aqz-KE-bpKQ", 60.0, 60.0, &to, wake)
            }
        });
        let t = std::time::Instant::now();
        while !dir.join("clip.part").metadata().is_ok_and(|m| m.len() > 1_000_000) && t.elapsed() < Duration::from_secs(40) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(dir.join("clip.part").exists(), "{:?}", g.result.lock().unwrap());
        g.cancel();
        let t = std::time::Instant::now();
        while g.result.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*g.result.lock().unwrap(), Some(Err(CANCELLED.to_string())));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(explain("ERROR: [youtube] x: Sign in to confirm you're not a bot").contains("VPN"));
        assert_eq!(explain("ERROR: [youtube] abc: Video unavailable"), "Couldn't get that: Video unavailable");
        assert!(!worth_retrying("ERROR: [youtube] abc: Private video") && worth_retrying("ERROR: [youtube] abc: Requested format is not available"));
    }
}
