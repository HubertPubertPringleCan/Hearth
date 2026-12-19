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
| Start on login | optional autostart entry | estimated |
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

## Screen sharing
| Rule | Value | Source |
|---|---|---|
| Resolutions | 480p, 720p, 1080p, 1440p, Source | estimated (common stream tiers) |
| Frame rates | 15, 30, 60 fps | estimated |
| Bitrate range | 1000–30000 kbps | estimated |
| Presets | Light 720p30 2.5 Mbps · Smooth 720p60 4.5 · Balanced 1080p60 8 · Crisp 1440p60 14 · Source 60fps 20 | estimated |
| Output size | never upscales; keeps the screen's shape; even width/height | rule |
| Key frame interval | every 2 s (fps × 2 frames) | estimated |
| Still screen refresh | at least every 250 ms | estimated |
| Encoder order (auto) | NVIDIA NVENC → VA-API (AMD/Intel) → x264 (processor) | measured here |
| Rate control | constant bitrate, no B-frames, zero-latency | estimated |
| Sender backlog limit | 4 MB, then skip to next key frame | estimated |
| Host per-viewer backlog | 6 MB, then skip that viewer to next key frame | estimated |
| New-viewer start | host keeps the current group of pictures (≤ 12 MB) and sends it at once | estimated |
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

## Wire format
`[u32 length][u8 kind][body]`; kind 0 JSON, 1 video, 2 voice, 3 file data. Three priority lanes
per connection: control+voice, video, files.
