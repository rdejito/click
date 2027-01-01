# Click

A lightweight desktop camera app built with [Slint](https://slint.dev) and
[nokhwa](https://github.com/l1ving/nokhwa) (Rust/V4L2): live preview, photos,
video recording with microphone audio, and a built-in gallery with in-app
playback.

## Showcase

![Camera preview](assets/showcase/preview.jpg)

![Gallery grid](assets/showcase/gallery.png)

![Gallery select mode](assets/showcase/select-mode.png)

![Settings](assets/showcase/settings.png)
<em>Sample photos via <a href="https://picsum.photos">Lorem Picsum</a> (free placeholder photography).</em>

## Features

- **Capture** — 30 fps preview, tap Space (or the shutter button) for a photo,
  `R` to start/stop video. Mirror mode (`M`) is applied per-output and locked
  in at record start.
- **Audio** — records the selected PulseAudio/PipeWire source as AAC.
  Mic gain is capped during recording to avoid clipping; the previous level
  is restored afterwards.
- **Gallery** — responsive 4:3 tile grid with video thumbnails.
  - Click a tile for the viewer popup (delete / open externally / close).
  - Videos play **inside the app** with synced audio (ffmpeg decode +
    `paplay`, paced to the probed frame rate).
  - **Select mode** (`S`): tick multiple items to delete or compress them
    (photos → JPEG q82, videos → x264 CRF 28, in place).
- **Settings** — output folder, filename prefix, shutter sound, mic muting
  and source, plus a shortcut reference. Saved to
  `~/.config/click/settings.json`.

## Requirements

- Rust (stable) and a C toolchain for building
- A V4L2 camera (`/dev/video*`)
- Runtime helpers: `ffmpeg`/`ffprobe`, `paplay`, `pactl` (PulseAudio/PipeWire)
- GTK/Wayland or X11 libraries as required by Slint/winit on your distro

## Install

Download the tarball from the [latest release](https://github.com/rdejito/click/releases/latest),
then:

```sh
tar -xzf click-*-linux-x86_64.tar.gz
cd click-*/
./install.sh
```

This installs the binary to `~/.local/bin`, the icon to
`~/.local/share/icons/hicolor/scalable/apps`, and a **Click** desktop entry
to `~/.local/share/applications` — launch it from your application menu.

## Build & run

```sh
cargo build --release
./target/release/click
```

Captures are saved to `~/Pictures/click` by default (configurable in Settings).

## Shortcuts

| Context | Keys |
|---|---|
| Camera | `Space` photo · `R` record · `F` fullscreen · `M` mirror · `G` gallery · `S` settings |
| Gallery | `S` select mode · `Ctrl+A` select all · `Del` delete selected · `C` compress selected · `Esc` back |
| Viewer | `Space`/`K` play-pause · `←`/`→` prev/next · `Del` delete · `Esc` close |
| Settings | `Ctrl+S` save · `Esc` back |

## Project layout

- `src/main.rs` — app wiring, recording (ffmpeg pipe), gallery actions, playback threads, shortcuts
- `src/camera.rs` — nokhwa capture, frame mirroring
- `src/gallery.rs` — thumbnails, viewer images, compression, selection state
- `src/audio.rs` — PipeWire/PulseAudio source enumeration and gain control
- `src/settings.rs` — persisted settings and photo saving
- `ui/main.slint` — the entire UI

## License

MIT — see [LICENSE](LICENSE).
