# Hearth

A lightweight self-hosted chat, voice and screen-sharing app.

## Download (Linux x86_64)

[![Download Hearth for Linux](https://img.shields.io/github/v/release/HubertPubertPringleCan/Hearth?sort=semver&label=Download%20for%20Linux&style=for-the-badge&color=e8833a)](https://github.com/HubertPubertPringleCan/Hearth/releases/latest/download/Hearth-Linux-x86_64.AppImage)

The button shows the newest version and always downloads it. Hearth updates itself after that (Settings → Updates). Older versions are on the [releases page](https://github.com/HubertPubertPringleCan/Hearth/releases). After downloading:

```bash
chmod +x Hearth-Linux-x86_64.AppImage
./Hearth-Linux-x86_64.AppImage
```

Linux only for now. There are no Windows or macOS builds.

## Servers update themselves

A server that starts with the computer also keeps itself up to date, with Hearth closed and nobody signed in. Every 15 minutes the computer looks for a new signed version and installs it, then restarts the server once nobody is in a call. Someone alone in a call doesn't hold it up between 4 and 6 in the morning. Everyone's app reconnects by itself. If the server doesn't start with the new version, the old one is put back and that version isn't tried again.

It needs systemd, which almost every Linux desktop has. To turn it off, open the server's ⚙ Settings and untick **Keep this server up to date by itself**. Servers on 1.0.9 or older need Hearth updated and opened once on their computer first. To see what it did: `journalctl --user -u hearth-update`.

## Updates are signed

From 1.0.5 on, Hearth only installs updates signed with a key that stays on its maker's computer. GitHub builds each version but doesn't have the key, so someone who breaks into the GitHub account can't push an update to you. The first download still has to be trusted, so get it from this page.

For the maker: push, then run `bash app/tools/publish.sh`. It fetches GitHub's build of that exact commit, asks for the key's passphrase, signs it and publishes it. Until then, nobody is offered the new version. The accepted keys are in `app/release-keys.pub`.

## Music in a call

Press **Music** in a call and summon the player. It joins like a person and plays songs from YouTube to everyone there. Everyone in the call can add songs (a link, or the name of one), play, pause, skip, and change the volume for all; "Just for you" changes it only for you. The player runs on the computer of whoever summoned it and leaves when they quit Hearth. Songs are fetched with [yt-dlp](https://github.com/yt-dlp/yt-dlp) and deleted after playing.

Hearth's own sounds (joining, leaving, streams, mute, deafen, messages) can be turned off or down under Settings > Notifications. Settings > Voice & audio > **Advanced** has each sound's own volume, and lets you swap it for a file, one of your soundboard sounds, or another of Hearth's.

## Looks

The 🎨 button at the bottom left changes how the whole app looks and moves:

- **Frutiger Aero:** blue sky, green hills and glossy glass. Pop the soap bubbles with a click, drag and throw them, or hold the button on empty sky to blow a new one.
- **Liquid Glass:** quiet, clear glass over soft blue.
- **Y2K Chrome:** liquid metal, gel buttons and sparkles.
- **Retro 95:** chunky grey windows over a pixel sky with flying mail. Drag and throw the letters, or click one to read it.
- **Lava Lamp:** warm wax that you can drag, throw and split with a click. Small lumps melt together again.
- **Koi Pond:** a dark pond in a hotel lobby, with a small waterfall and a path of pale stone slabs lit by candles. Click the water to drop food, and the koi come for it.
- **Classic:** plain and dark, or anything you like: every colour, the background, corners, outlines, font and sizes can be changed in Settings → Appearance. Save your looks there under a name to switch between them.

Settings → Appearance shows them all moving, and has an accent colour for each. Only you see your choice. Servers and profiles with a look of their own keep it, unless you turn that off there. Everything rests while you're in another window or watching a stream; "Moving backgrounds and effects" stops it altogether.

## Game mode

While you play, Hearth shrinks to a small bar over the game: the people in your call, their screens, and the buttons you want. It does that by itself when a game comes to the front while you're in a call, and turns back when you close the game. 🎮 at the bottom left, or the tray icon, does it by hand.

- Drag the bar anywhere, and pull its corner to make it any size or shape; everything in it fits itself to that. Each game remembers its own.
- Click someone to mute them for yourself, or scroll over them to change how loud they are. Click a shared screen to watch it right there.
- Double-click the bar to get all of Hearth back, or right-click it to arrange it.
- **Settings → Game mode** has the rest: put buttons in and take them out (also your soundboard sounds, music, ping, a clock), place every piece by hand, show names or only who is talking, make the background see-through, lock the bar, or let clicks go through to the game. If Hearth misses a game, tick its window there.

On KDE the bar stays above games that fill the screen and never takes the keyboard from them. Other desktops decide that themselves: there, run the game in a borderless window. Hearth knows games from Steam, Lutris and Heroic, and Windows games that fill the screen.

## Watching streams

Point at a stream for its buttons. The **speaker** opens its volume, only for you; it's crossed out when a stream is shared without sound. **Upscaling** (AMD's FSR 1) goes from Performance, the lightest, to Quality, the best picture. **Frame gen** makes pictures between the real ones: 2× to 6×, or as many as your screen can show. **More settings…** in either has the sliders behind them, such as sharpness and how closely motion is followed. Both run on your graphics card, only change what you see, and cost the person sharing nothing.

## Cameras

Press **Camera** in a call to show yourself. The ⚙ next to it (or Settings → Camera) opens a window where you see yourself first, with:

- the camera, its size, pictures per second and bitrate
- the background: your room, blurred, a colour or a picture of yours
- things on your face: any emoji or your own picture, on the eyes, head, nose or mouth or over the whole face; larger eyes, a thinner or rounder face, or big pixels to hide it
- brightness, contrast and colours

All of this happens on your computer: others only get the finished picture. The camera goes off when you leave the call. Only the people in the same call can see it; click a picture to make it large. The server has to run this version or newer, and the web page doesn't show cameras.

## Noise suppression

Settings → Voice & audio → **Noise suppression** takes fans, keyboards and traffic out of your microphone. **How much** goes from nothing to only your voice, and **Only send speech** also cuts sounds between your words. Press **Test microphone** to hear the difference while you move the sliders.

## What stays on your computer

Your soundboard, emojis, private chats, profile, and sound and stream settings are kept on your computer in a folder for your account number (`~/.config/hearth/accounts`), not on any server, so restarting or losing a server doesn't touch them. Another account number on the same computer has its own. They don't copy themselves to your other computers.

## Hosting without Tailscale

A server can also take people straight from the internet. Each friend gets a code from you; without one nobody gets in, and everything between their app and your server is encrypted. Tailscale keeps working next to it, and "Private network only" is still the default and what we recommend for now.

**Set it up.** In your server's ⚙ Settings, set "Who can join" to **From anywhere, with a code**. Your router has to let connections in on the server's port (7777 unless you changed it). Tick "Open the port on my router automatically" (it works with routers that offer NAT-PMP or UPnP), or forward that port to your computer yourself and type your home's internet address (or a name for it) under **Guests > Your own address**. A password isn't needed for this.

**Invite people.** Press **Invite** in the server, say who the code is for and how long it's good, and send it to that person privately. It works once. They paste it into "Server Code" under "Join a server". The code is enough to get in, also while you're away, as long as the server is running. If you'd rather say yes to each new person first, turn on "Ask me before letting new people in" under **Guests**.

On a computer without a screen, run the server and make codes from the command line:

```bash
hearth --server --data DIR --access internet --upnp
hearth --invite --data DIR --label Sam              # good for 24 hours
hearth --invite --data DIR --admin --hours 1        # may manage the server
```

**More devices.** The account number says who you are, but it doesn't get you in by itself. To add a second computer, enter the same number there (Settings > Account), then use a device code made on a device that's already in (**Devices** in the server, or **Guests** for the host). The host can make one for anybody.

**Removing people.** Under **Guests**, remove a person or a single device. They're out at once. A new code lets a removed person back in.

**When your home address changes.** Apps that are connected learn new addresses by themselves. If someone's app can't find the server any more, send them any new code for it, or an address code (**Guests > Copy address code**), which you can give to everybody: it never lets anyone new in.

**Limits.** Your internet connection has to accept incoming connections. Some providers share one address among several homes, and then this can't work; use Tailscale. Web browsers, and so phones, can't join from the internet. Once your account number has devices on a server, a browser can't use that number there either, not even over Tailscale: give the browser its own.

What an open port shows: nothing. Whoever knocks without a code or a known device gets no answer at all, and is shut out after 20 wrong tries. From 1.0.11 on, servers that start with the computer also run locked in: they can't see your home folder or other drives, apart from their own folder and Hearth's network files. Some systems don't allow that; the server's ⚙ Settings say whether it's on. If you open the web page through a name of your own, type that name in as the server's address, or the page is refused.

## Will it work on my network?

**Connection check** finds out, and says what's in the way if it doesn't.

- **Join a server:** paste the code your friend sent. It tries every way to their server, without joining or using up the code. You also get there with "Find out why" when a connection fails.
- **Host a server:** press "Can I host?" on the home screen. It looks at your firewall, VPN, router and internet address. Then "Test it from outside" shows a link to open on a phone with Wi-Fi off, or to send to a friend. That's the only sure way to know, and it needs no outside service. The port is closed again afterwards.

On a computer without a screen:

```
hearth --check-join CODE
hearth --check-host --data DIR --outside
```

## Made by others

Noise suppression is [nnnoiseless](https://github.com/jneem/nnnoiseless), a Rust version of RNNoise (BSD 3-Clause, see [its licence](app/models/nnnoiseless-licence.txt)). Finding people and faces on camera uses two small models from Google's [MediaPipe](https://ai.google.dev/edge/mediapipe) (Apache License 2.0), see [app/models](app/models/README.md).
