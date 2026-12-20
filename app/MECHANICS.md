# Hearth — mechanics sheet

## What the original package contained

The target `Discord.deb` (v1.0.172) holds only an **updater bootstrap** (a Rust program,
`updater_bootstrap`, ~9.6 MB), a small launcher (`discord`), an icon, a desktop file and an
install script. The bootstrap downloads the real chat client from an update server at run time
(`launcher.conf`: `repository = "https://updates.discord.com/"`, `channel = "stable"`).

Decompilation evidence:
- `native_rust_binary_show` on `updater_bootstrap` (evidence ev_952404c4…): Rust, rustc 1.99 nightly,
  144 crates (h2, tokio, png, winit/softbuffer for its progress window, zbus).
- `native_strings_find` for `stream|screen|bitrate|framerate|resolution|quality|1080|720`
  (evidence ev_fc3fb315…): 88 matches, all HTTP/2 stream internals, X11/Wayland window code and
  update metrics (`download_duration_ms`, `install_duration_ms`, …). **No chat, voice or
  screen-share code is in the package.**

So every chat/stream value below was looked for in the code, not found, and is marked
**estimated** (chosen for this rebuild), except measurements taken on this computer.

## Rules decompiled from the package and used by Hearth

### Launcher `discord`, main routine `0x1503a` (Ghidra `FUN_00153caf`, 3622 lines; evidence ev_34353e78…)
| Rule found in the code | How Hearth uses it |
|---|---|
| Reads `launcher.conf` beside the program; keys `channel`, `executable`, `repository`, `version`; fails with "missing launcher repository" | The host reads `server.json` in its data folder; command-line options override it |
| Per-user overrides in `<config>/<name>/launcher_settings.toml` (same keys + `distribution`) | Per-user `settings.json` in `<config>/hearth/` |
| `<config>` = `$XDG_CONFIG_HOME`, else `$HOME/.config`; error "neither HOME nor XDG_CONFIG_HOME is set" | `settings::config_base()` follows exactly this order and message |
| Looks for `updater_bootstrap` under `/usr/share/...`, then beside itself | — (single program) |
| `isatty(1)` → adds `--no-gui` to the updater's arguments | `hearth --no-gui` runs only the host, no window (same as `--server`) |
| Log file `updater_launcher.log` in the config folder, created with mode `0x1b6` (0666) | `hearth_launcher.log`, mode 0666, one line per start-up failure or lost connection |
| "Bootstrap failed or was canceled" → exit code **2** | Host or window start-up failure exits with code 2 |

### Updater `updater_bootstrap`
| Function | Rule found in the code | How Hearth uses it |
|---|---|---|
| `0x294fae` (progress, `src/progress.rs`) | Overall progress = Σ(task share) / max(task count, **1.0**) (constant at `0x6f5e0` = 1.0); a task with no known size counts as done; each stored value is `max(previous, new)`, so progress never goes backwards; label "Downloading" while any download is unfinished, then "Installing" | One combined upload bar: Σ(sent/size)/max(n,1), never decreasing while a batch is in flight, labelled "Uploading …" (`client::overall_progress`) |
| `0x287dc5` | First status text "Checking for updates…" before any work | First screen while joining says "Connecting…" |
| `0x282772` (error screen) | Window "Discord Setup"; heading "Installation paused"; text "We couldn’t install Discord. Check your connection and disk space, then try again."; buttons **Retry** and **Cancel**; progress maximum 100.0 (`0x4059000000000000`) | Lost or refused connection shows "Connection paused", "…Check your connection and that the host is running, then try again.", buttons Retry and Cancel |
| `0x27f21f` | "Installation canceled" on cancel | Cancel returns to the home screen |
| strings `retry-after`, `user-agent` (`0x43200c`, `0x43d20d`) | HTTP client honours server `Retry-After` | — (Hearth uses its own TCP protocol) |

## Hosting
| Rule | Value | Source |
|---|---|---|
| Default port | 7777 (TCP) | estimated |
| Server runs as | separate background process (`hearth --server`), survives closing the window | estimated |
| Password | optional; connections from this computer skip it and are the admin ("HOST") | estimated |
| Router forwarding | optional UPnP lease of 3600 s, renewed every 30 min | estimated |
| Start with the computer | On by default (existing servers switched on once, in 1.0.1). A systemd user service `hearth-server-<folder>.service` (WantedBy=default.target, Restart=on-failure after 5 s) running a copy of Hearth at `~/.local/share/hearth/bin/hearth`, refreshed by each newer Hearth; "linger" is turned on so it starts at boot before anyone logs in, and keeps running after Hearth closes or you log out. Without systemd, or in a sandbox: a log-in autostart entry | person's request |
| Anyone can host | every copy of the app has "Host a server" | person's request |

## Chat, pictures, files
| Rule | Value | Source |
|---|---|---|
| Default channels | general, clips-and-pics, files (host can add more) | estimated |
| Longest message | 4000 characters | estimated |
| History kept in memory / sent on join | 500 / 150 per channel (everything stays on disk) | estimated |
| Largest file (host setting) | 500 MB default | estimated |
| File transfer slice | 256 KB, lowest priority lane | estimated |
| Pictures shown automatically up to | 25 MB; thumbnails fit 480 px | estimated |
| Picture formats | png, jpg/jpeg, gif, webp, bmp | estimated |
| Message box attachments | Dropped, pasted or picked files wait above the message box as 84 px previews (pictures) or file cards, each with an ✕; sent with the message, the text going with the first file | person's request |
| Dropping files | X11 through the window; Wayland through Hearth's own drag-and-drop listener on the window's connection (`text/uri-list`), since winit 0.30 reports drops on X11 only | rule |
| Pasting | A copied picture becomes "Pasted image <date time>.png" (kept 24 h in the cache folder); copied files (a list of file addresses) are attached instead of pasted as text | person's request |

## Screen sharing
| Rule | Value | Source |
|---|---|---|
| Resolutions | 480p, 720p, 1080p, 1440p, 2160p (4K), Source | estimated (common stream tiers) |
| Frame rates | 15, 30, 60, 120, 144, 240 fps (at most the monitor's refresh rate) | estimated |
| Bitrate range | 1000–100000 kbps | estimated |
| Presets | Light 720p30 2.5 Mbps · Smooth 720p60 4.5 · Balanced 1080p60 8 · Crisp 1440p60 14 · Source 60fps 20 · Esports 1080p240 35 · 4K 2160p60 45 | estimated |
| Output size | never upscales; keeps the screen's shape; even width/height | rule |
| Key frame interval | every 2 s (fps × 2 frames) | estimated |
| Still screen refresh | at least every 250 ms | estimated |
| Encoder order (auto) | Full size: NVENC fed straight to the card (CUDA) → NVENC with GL shrinking → NVENC with processor shrinking → VA-API (AMD/Intel) → x264. Smaller than the screen: the CUDA path is skipped (it can't shrink) | measured here |
| NVENC settings | CBR, preset p1 at ≥ 250 Mpixel/s (1080p240, 4K60), p3 at ≥ 100, else p4; tune ultra-low-latency; rate buffer ¼ s; no B-frames | measured here (RTX 3080: p1 4K 142 fps, 1440→1080 448 fps; p4 79 / 280) |
| Colour | Every encoder is told BT.709 limited range; viewers convert with the same | rule |
| Screen picture memory | Ordinary memory from PipeWire for every path (the processor can't read KDE's tiled graphics memory: "videoconvert: code not implemented") | measured here |
| OpenGL check | The GL path must turn SMPTE bars into a real picture (brightness > 40), not just run; GStreamer's EGL gives black on NVIDIA driver 620, so GLX is used when it works | measured here |
| Picture-rate limit | The desktop is asked for at most the chosen rate (`max-framerate` on the capture) instead of GStreamer's videorate, which held a 240 Hz screen to 60–80/s whatever it was set to; dropped if a desktop refuses it | measured here: exactly 60 / 120 / capture limit as asked |
| Encoder thread | The queue that gives the encoder its own thread sits right after the copy into the encoder's memory, so the desktop gets its capture buffers back at once; a queue before the upload halved the rate (156 → 78/s) | measured here |
| Real-screen limits | KDE on NVIDIA copies a 2560×1440 screen to ordinary memory at most ~156/s; NVENC straight from that keeps up (156–163/s). NVENC with GL shrinking to 1080p reaches 155/s or exactly half (78) from run to run; VA-API on the Radeon 610M manages 87/s | measured here (240 Hz screen, moving picture) |
| Filler data | Padding units a CBR encoder adds (AMD: after about half its pictures) are dropped, not sent; they used to go out as extra empty pictures and inflated the picture rate by ~46 % | rule (unit-tested) |
| Rate control | constant bitrate, no B-frames, zero-latency | estimated |
| Sender backlog limit | about 1 s of video, at least 4 MB, then skip to next key frame | estimated |
| Host per-viewer backlog | 16 MB, then skip that viewer to next key frame | estimated |
| New-viewer start | host keeps the current group of pictures (≤ 32 MB) and sends it at once | estimated |
| Watching | Decoded to NV12 (no colour conversion on the processor), drawn by a GPU shader: 12 MB per 4K picture instead of 33 MB | measured here: 1080p240 shown at 240/s, 4K60 at 60/s |
| Screen picker | Opened on top of Hearth's window (Wayland parent handle); a remembered screen is tried for 6 s, then the picker is shown; remembered tokens are used once | rule (portal tokens work once) |
| Video only goes to | people who pressed Watch | rule |

Encoder speed measured on this computer (2560×1440 → 1080p, 600 test frames):
NVENC 181 fps (~2 s CPU), VA-API 54 fps (~1.2 s CPU, lightest on the processor), x264 133 fps
(~14 s CPU). All three decode on each other's streams once forced to H.264 High / NV12.

## Voice
| Rule | Value | Source |
|---|---|---|
| Sample rate / channels | 48 kHz mono | estimated |
| Frame | 20 ms (960 samples) | estimated |
| Codec | Opus at 64 kbps (raw PCM if Opus is missing) | estimated |
| Noise gate | −50 dBFS default, adjustable −80…−10; stays open 400 ms after speech | estimated |
| Jitter buffer | start after 2 frames, keep at most 8 (160 ms) | estimated |
| "Speaking" ring | lit for 300 ms after the last voice packet | estimated |
| Output volume | 0–200 % | estimated |
| Voice priority | same top lane as chat; dropped past 1 MB backlog | estimated |
| Muted | the client sends no microphone sound; the server forwards what a muted person still sends (soundboard), since 1.0.1 | rule |

## Soundboard
| Rule | Value | Source |
|---|---|---|
| Sounds | Added in Settings → Soundboard, copied to `<settings>/sounds/`; MP3, WAV, OGG, Opus, FLAC, M4A (anything GStreamer decodes); up to 20 MB, cut to 30 s; unplayable files are removed again with a message | person's request |
| Playing | 🎵 button next to mute and "🎵 Soundboard" in the call screen; a 3-column menu of sounds; a new sound replaces one still playing; Stop | person's request |
| Mixing | decoded once to 48 kHz mono, mixed into the microphone frames (volume 0–200 %, default 80 %), sent as voice; heard locally too; plays while muted, not while deafened | rule |

## Version 2 additions (estimated: the package has no such code)
| Rule | Value |
|---|---|
| Accounts | 16-digit account number, no email or password; servers keep only a SHA-256 fingerprint; each device has a name |
| Admin | Connections from the host computer, and any account that once connected from there |
| Channels | Text and voice channels; each voice channel has its own chat; defaults Lounge and Gaming |
| Stream sound | The computer's playback (default monitor), Opus, sent only to that stream's viewers |
| Volumes | Per-person voice and stream volume, 0–200 %, remembered by account |
| Web app | Same port; HTTP page + WebSocket; streams as 720p JPEG at 12/s (quality 70); voice as 16 kHz PCM |
| Hosting | Several servers, each with its own folder and port; started outside the sandbox; stopped by a shutdown message |
| Screen picker | Remembering the chosen screen is off by default; the next encoder is tried if one fails within 3 s |

## Window and network
| Rule | Value | Source |
|---|---|---|
| System tray | Flame icon (StatusNotifierItem); click shows or hides; menu Show / Hide to tray / Quit | person's request |
| Close button | Hides to the tray (on KDE Wayland via KWin: minimized and off the taskbar; X11 hidden; other Wayland minimized); setting "Closing the window keeps Hearth running in the system tray", on by default | person's request |
| One copy | Opening Hearth again brings the running window forward (local socket `$XDG_RUNTIME_DIR/hearth-window.sock`, message `show <version>`). Opening a newer version makes an older running copy quit and the new one start (copies up to 1.0.2 don't understand that and get SIGTERM, then SIGKILL after 5 s) | rule |
| Offline check | A TCP connection to 1.1.1.1, 8.8.8.8 or 9.9.9.9 port 443 within 2 s (nothing sent); every 15 s, every 4 s while offline | estimated |
| Offline screen | Red warning sign and "You're offline"; the rest of the home screen greyed out until back online or "Use Hearth offline anyway" | person's request |
| File picker | Opened on top of Hearth's window; failures shown instead of ignored; a new press always opens a new picker | rule |
| Channel list | Drag its edge: 180–480 px (260 default), remembered; the chat keeps at least 340 px, so in a small window the list gives way first and grows back when the window does; smallest window 640×480 | person's request |
| Version | Shown on the home screen and in Settings; every published update raises it (1.0.0 first, then 1.0.1, …) | person's request |
| Updates | Each release carries `latest.json` (version, size, SHA-256). Hearth reads it 15 s after starting and every 6 hours (Settings → Updates: on by default; "Check for updates" under the title on the home screen, in Settings and in the tray menu). A newer AppImage is downloaded beside the running one, must match the SHA-256 and answer `--version` with the expected version, then replaces it; a bar offers "Restart now" (otherwise it starts next time). Copies that aren't a writable AppImage only point to the download page | person's request |

## Wire format
`[u32 length][u8 kind][body]`; kind 0 JSON, 1 video, 2 voice, 3 file data. Three priority lanes
per connection: control+voice, video, files.
