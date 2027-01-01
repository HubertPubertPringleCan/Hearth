//! Hearth: host your own chat server on this computer, talk, share files and stream screens.
//!
//! `hearth`                      opens the app
//! `hearth --server [options]`   runs only the lightweight host (no window)
//! `hearth --screenshot out.png` opens the app, draws ~120 frames, saves a picture and exits

mod anim;
mod audio;
mod client;
mod clip;
mod cues;
mod camera;
mod denoise;
mod effects;
mod net;
mod dm;
mod door;
mod grab;
mod guests;
mod hosting;
mod keeper;
mod media;
mod mesh;
mod music;
mod natpmp;
mod netcheck;
mod opus;
mod overlay;
mod pictures;
mod proto;
mod server;
#[cfg(test)]
mod server_door;
mod settings;
mod signed;
mod tailnet;
mod testbot;
mod dnd;
mod tray;
mod update;
mod ui;
mod web;

use std::path::PathBuf;

fn usage() {
    println!(
        "Hearth {}\n\n\
         hearth                         open the app\n\
         hearth --server [options]      run only the host, without a window (also --no-gui)\n\
         \x20   --data DIR                 where messages and files are kept\n\
         \x20   --port N                   port to listen on (default {})\n\
         \x20   --name NAME                server name\n\
         \x20   --password TEXT            password people need to join\n\
         \x20   --max-upload MB            largest file people may send\n\
         \x20   --upnp                     ask the router to forward the port\n\
         \x20   --access WHERE             who can reach it: private (default), home or internet\n\
         hearth --invite [--data DIR] [--admin] [--hours N] [--label NAME]\n\
         \x20                              make a code at a running server\n\
         hearth --update-servers        update the servers here that start with the computer\n\
         hearth --check-join CODE       find out why a server can't be reached (or an address)\n\
         hearth --check-host [--port N] [--data DIR] [--outside] [--address IP]\n\
         \x20                              can friends reach this computer without Tailscale?\n\
         \x20                              --outside: also test it with a phone on mobile data\n\
         hearth --connect HOST:PORT     open the app and join that server\n\
         hearth --screenshot FILE.png   save a picture of the window and exit",
        env!("CARGO_PKG_VERSION"),
        proto::DEFAULT_PORT
    );
}

/// Checks the microphone and speakers without playing anything audible.
fn sound_check() {
    use std::io::{Read, Write};
    println!("sound through the host system: {}", media::sound_needs_host());
    match media::spawn_mic() {
        Ok(mut c) => {
            let mut out = c.stdout.take().unwrap();
            let mut buf = vec![0u8; 1920 * 25];
            match out.read_exact(&mut buf) {
                Ok(()) => {
                    let pcm: Vec<i16> = buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                    println!("microphone: OK, half a second recorded, level {:.1} dB", audio::rms_db(&pcm));
                }
                Err(e) => println!("microphone: FAILED ({e}) {:?}", media::sound_error("microphone")),
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        Err(e) => println!("microphone: FAILED to start ({e})"),
    }
    match media::spawn_speaker() {
        Ok(mut c) => {
            let mut input = c.stdin.take().unwrap();
            let silence = vec![0u8; 1920];
            let mut ok = true;
            for _ in 0..50 {
                if input.write_all(&silence).is_err() {
                    ok = false;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            let alive = matches!(c.try_wait(), Ok(None));
            if ok && alive {
                println!("speakers: OK, accepted one second of silence");
            } else {
                println!("speakers: FAILED {:?}", media::sound_error("speakers"));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
        Err(e) => println!("speakers: FAILED to start ({e})"),
    }
}

fn run_server_cli(args: &[String]) -> std::io::Result<()> {
    let mut data = server::default_data_dir();
    if let Some(i) = args.iter().position(|a| a == "--data") {
        if let Some(d) = args.get(i + 1) {
            data = PathBuf::from(d);
        }
    }
    let mut cfg: server::ServerConfig = std::fs::read_to_string(data.join("server.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    cfg.data_dir = data;
    let mut i = 0;
    while i < args.len() {
        let next = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--port" => {
                cfg.port = next.parse().unwrap_or(cfg.port);
                i += 1;
            }
            "--name" => {
                cfg.name = next;
                i += 1;
            }
            "--password" => {
                cfg.password = next;
                i += 1;
            }
            "--max-upload" => {
                cfg.max_upload_mb = next.parse().unwrap_or(cfg.max_upload_mb);
                i += 1;
            }
            "--upnp" => cfg.upnp = true,
            "--access" => {
                cfg.access = match next.as_str() {
                    "internet" => server::Access::Internet,
                    "home" => server::Access::HomeNetwork,
                    _ => server::Access::PrivateNetwork,
                };
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    server::run_server(cfg)
}

fn main() {
    // Started by an update: let the old copy finish quitting first.
    update::wait_for_old_copy();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
        return;
    }
    if args.iter().any(|a| a == "--mesh-install") {
        let p = std::sync::Arc::new(std::sync::Mutex::new(None));
        println!("install: {:?}", mesh::install(&p));
        return;
    }
    if args.iter().any(|a| a == "--mesh-check") {
        println!("folder: {}", mesh::dir().display());
        println!("installed: {}", mesh::installed());
        match mesh::ensure_running() {
            Ok(()) => {
                let s = mesh::status();
                println!("running: {} state: {} ip: {:?} proxy: {}", s.running, s.state, s.ip, mesh::proxy_up());
                println!("dial through network: {:?}", mesh::dial("100.100.1.1:7777", std::time::Duration::from_secs(3)).map(|_| ()));
            }
            Err(e) => println!("start failed: {e}"),
        }
        let inv = mesh::Invite { n: "Movie night".into(), a: "100.64.0.5:7777".into(), k: Some("tskey-auth-example".into()), p: None, ..Default::default() };
        let code = mesh::encode_invite(&inv);
        println!("invite: {code}");
        println!("decoded from pasted text: {:?}", mesh::decode_invite(&format!("Join me! {code} see you")));
        return;
    }
    // Check starting a server with the computer, with a throwaway server (port 7796).
    if args.iter().any(|a| a == "--autostart-selftest") {
        let dir = dirs::cache_dir().unwrap().join("hearth-dev").join("autostart-srv");
        let cfg = server::ServerConfig { name: "Autostart Test".into(), port: 7796, data_dir: dir, ..Default::default() };
        let sh = |c: &str| {
            let o = std::process::Command::new("sh").args(["-c", c]).output().unwrap();
            String::from_utf8_lossy(&o.stdout).trim().to_string() + &String::from_utf8_lossy(&o.stderr).trim().to_string()
        };
        println!("1. turn on: {:?}", hosting::set_autostart(true, &cfg));
        println!("   enabled here: {}", hosting::autostart_enabled(&cfg));
        println!("   systemd says: {}", sh("systemctl --user is-enabled hearth-server-autostart-srv.service"));
        println!("   unit: {}", sh("grep ExecStart ~/.config/systemd/user/hearth-server-autostart-srv.service"));
        println!("2. start: {:?}", hosting::start(&cfg));
        println!("   running: {} / systemd: {}", hosting::status(&cfg).is_some(), sh("systemctl --user is-active hearth-server-autostart-srv.service"));
        let pid = hosting::status(&cfg).map(|s| s.pid).unwrap_or(0);
        println!("3. crash it (kill -9 {pid})");
        sh(&format!("kill -9 {pid}"));
        std::thread::sleep(std::time::Duration::from_secs(7));
        let pid2 = hosting::status(&cfg).map(|s| s.pid).unwrap_or(0);
        println!("   back by itself: {} (new pid {pid2})", hosting::status(&cfg).is_some() && pid2 != pid);
        println!("4. stop from Hearth");
        hosting::stop(&cfg);
        std::thread::sleep(std::time::Duration::from_secs(7));
        println!("   stays stopped: {} / systemd: {}", hosting::status(&cfg).is_none(), sh("systemctl --user is-active hearth-server-autostart-srv.service"));
        println!("5. turn off: {:?}", hosting::set_autostart(false, &cfg));
        println!("   unit file gone: {}", !std::path::Path::new(&format!("{}/.config/systemd/user/hearth-server-autostart-srv.service", std::env::var("HOME").unwrap())).exists());
        println!("   systemd says: {}", sh("systemctl --user is-enabled hearth-server-autostart-srv.service 2>&1"));
        return;
    }
    if args.iter().any(|a| a == "--list-hosts") {
        for h in hosting::running_hosts() {
            println!("{} pid {} port {:?} data {:?}", h.name, h.pid, h.port, h.data_dir);
        }
        return;
    }
    if let Some(p) = args.iter().position(|a| a == "--stop-port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse::<u16>().ok()) {
        println!("port {p} free: {}", hosting::stop_port(p, None));
        return;
    }
    if args.iter().any(|a| a == "--network-check") {
        let d = tailnet::diagnose(true);
        println!("home-network address: {}", server::lan_ip());
        println!("{d:?}");
        for p in d.problems() {
            println!("problem: {p}");
        }
        if let Some(addr) = args.iter().position(|a| a == "--network-check").and_then(|i| args.get(i + 1)) {
            println!("why {addr} may fail: {:?}", tailnet::explain_failure(addr));
        }
        return;
    }
    if args.iter().any(|a| a == "--sound-check") {
        sound_check();
        return;
    }
    if let Some(addr) = args.iter().position(|a| a == "--test-person").and_then(|i| args.get(i + 1)) {
        let bot = testbot::TestPerson::start(addr, "", None, testbot::TestVideo::from_env(), egui::Context::default());
        let secs: u64 = args.iter().position(|a| a == "--for").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(30);
        std::thread::sleep(std::time::Duration::from_secs(secs));
        println!("test person: {}", bot.status.lock().unwrap());
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--picture-check") {
        let a = |n: usize| args.get(i + n).cloned().unwrap_or_default();
        let (file, size, out) = (a(1), (a(2).parse().unwrap_or(1920), a(3).parse().unwrap_or(1080)), a(4));
        let _ = eframe::run_native(
            "Hearth picture check",
            eframe::NativeOptions::default(),
            Box::new(move |cc| {
                let gl = cc.gl.as_ref().ok_or("no OpenGL")?;
                let version = eframe::egui_glow::ShaderVersion::get(gl);
                match ui::video::check(gl, version.version_declaration(), &file, size, &out) {
                    Ok(t) => println!("{t}"),
                    Err(e) => println!("failed: {e}"),
                }
                std::process::exit(0)
            }),
        );
        return;
    }
    if args.iter().any(|a| a == "--media-check") {
        media::media_check();
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--capture-lab") {
        let file = args.get(i + 1).cloned().unwrap_or_default();
        let secs = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(6);
        media::capture_lab(&file, secs);
        return;
    }
    if args.iter().any(|a| a == "--capture-check") {
        media::capture_check();
        return;
    }
    if args.iter().any(|a| a == "--stream-bench") {
        media::stream_bench();
        return;
    }
    if args.iter().any(|a| a == "--portal-check") {
        media::portal_check();
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("Hearth {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // `--no-gui` is what the original launcher (0x1503a) passes when started from a terminal;
    // here it means the same thing: run only the host, without a window.
    if args.iter().any(|a| a == "--server" || a == "--no-gui") {
        if let Err(e) = run_server_cli(&args) {
            let msg = format!("The host could not start: {e}");
            eprintln!("{msg}");
            settings::log_line(&msg);
            // The launcher exits with code 2 when its start-up fails or is cancelled.
            std::process::exit(2);
        }
        return;
    }
    // The plain program out of an AppImage, for servers.
    if let Some(i) = args.iter().position(|a| a == "--unpack-program") {
        let Some(to) = args.get(i + 1) else { return usage() };
        if let Err(e) = std::env::current_exe().and_then(|me| std::fs::copy(me, to)) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    // Run by a timer on computers that host servers.
    if args.iter().any(|a| a == "--update-servers") {
        keeper::run();
        return;
    }
    // Used by tools/publish.sh before a release goes out.
    if let Some(i) = args.iter().position(|a| a == "--check-release") {
        let (Some(manifest), Some(app)) = (args.get(i + 1), args.get(i + 2)) else { return usage() };
        match update::check_release(manifest.as_ref(), app.as_ref()) {
            Ok(m) => println!("{m}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let after = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if let Some(text) = after("--check-join") {
        netcheck::join_in_terminal(&text);
        return;
    }
    if args.iter().any(|a| a == "--check-host") {
        let dir = after("--data").map(PathBuf::from).unwrap_or_else(server::default_data_dir);
        let cfg: Option<server::ServerConfig> = std::fs::read(dir.join("server.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let port = after("--port").and_then(|p| p.parse().ok()).or(cfg.map(|c| c.port)).unwrap_or(proto::DEFAULT_PORT);
        let ok = netcheck::host_in_terminal(port, &dir, args.iter().any(|a| a == "--outside"), after("--address"));
        std::process::exit(if ok { 0 } else { 1 });
    }
    // For hosts without a screen: a code for someone new, from the server running here.
    if args.iter().any(|a| a == "--invite") {
        let data = after("--data").map(PathBuf::from).unwrap_or_else(server::default_data_dir);
        let hours = after("--hours").and_then(|h| h.parse().ok()).unwrap_or(24);
        match hosting::code_for(&data, args.iter().any(|a| a == "--admin"), hours, &after("--label").unwrap_or_default()) {
            Ok(code) => println!("{code}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // Already open (perhaps hidden in the tray)? Bring that window forward instead.
    if screenshot.is_none() && tray::hand_over_to_running() {
        return;
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Hearth")
        .with_app_id("hearth")
        .with_inner_size(
            std::env::var("HEARTH_SHOT_SIZE")
                .ok()
                .and_then(|v| v.split_once('x').and_then(|(w, h)| Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])))
                .filter(|_| screenshot.is_some())
                .unwrap_or([1280.0, 800.0]),
        )
        .with_min_inner_size(ui::SMALLEST)
        // The game bar can be seen through (the rest of the time the window says it can't).
        .with_transparent(true);
    if screenshot.is_some() {
        // Don't steal focus from whatever the person is doing.
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let connect = args
        .iter()
        .position(|a| a == "--connect")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let shot = screenshot.clone();
    if let Err(e) = eframe::run_native(
        "Hearth",
        options,
        Box::new(move |cc| Ok(Box::new(ui::HearthApp::new(cc, shot, connect)))),
    ) {
        let msg = format!("Hearth could not open its window: {e}");
        eprintln!("{msg}");
        settings::log_line(&msg);
        std::process::exit(2);
    }
}
