# MusicalWallpapers

Native Linux dynamic wallpapers, drawn in a rendering style called asciiLarp, for Hyprland and i3.

asciiLarp rebuilds each picture as a grid of solid full-block cells. The glyph is U+2588 FULL BLOCK (`█`) in 24-bit color. There is no brightness alphabet (` .:-=+*#@`) and no dithering. Block size and column count are configurable. The grid keeps the source aspect ratio. A cell keeps its previous color until a channel moves by more than `temporal_threshold`, so compression noise does not flicker.

Animation is fixed at **24 frames per second**. That rate is not a setting.

The program is a small Rust daemon, `mwp`. It is not a browser and it does not collect telemetry. Video is decoded locally with ffmpeg, with audio decoding turned off (`-an`). Pass `mwp play --audio` to play that file's soundtrack. Without the flag, a video mpv or the browser is already playing is not heard twice.

![asciiLarp color bars](docs/examples/frame-000.png)

![asciiLarp of a still image](docs/examples/album-ascii.png)

Eight frames of the same pattern, one after another. The moving bars are the 24 FPS sampling, not a brightness ramp.

![asciiLarp frame sheet](docs/examples/sheet.png)

## What is verified

These were run in this tree with `cargo test` and by rendering a local file:

- asciiLarp grid math, 24-bit output, aspect ratio, temporal hysteresis, and the rule that a music-mode brightness pulse is not written back into the grid.
- ANSI output uses truecolor `ESC[38;2;R;G;Bm` and the full-block character only.
- `mwp render` turns a local video into PNG frames with ffmpeg. Consecutive frames of a moving test pattern differ. A contact sheet is `sheet.png`.
- A headless daemon (`display.backend = "headless"`) plays `media.local_video`, writes PPM frames, and spaces them out. The integration test checks that frames are not dumped as fast as ffmpeg can write them.
- The X11 backend paints the root window. Under Xvfb, a red/blue split was read back with `GetImage` and the channels were not swapped. That is the same root-pixmap path i3 leaves visible. i3 itself was not started.
- An MPRIS client was pointed at a private `dbus-daemon` and a fake VLC player. Playback status, title, position, and a YouTube page URL were read. No frames were pulled from the bus.
- An mpv JSON IPC client was exercised against a mock socket.
- URL policy tests: `blob:` and `mediasource:` are refused, DRM hosts (Netflix, Spotify, Disney+, and the others listed in the code) are refused, a direct `https://…/file.mp4` is allowed, and a YouTube page is classified as YouTube rather than opened through the browser.
- Hyprland's `j/clients` JSON is parsed in a unit test. Fullscreen is integer `1`. Maximized (`2`) does not pause rendering. No Hyprland process was running.
- `mwp doctor` reports ffmpeg, the config, and which optional tools are missing.

## Implemented, not run on a compositor

The Wayland backend is a real `zwlr_layer_shell_v1` client: one background layer per output, anchored to all four edges, drawn into an XRGB8888 shared-memory buffer, with keyboard interactivity off. Fullscreen state is read from `zwlr_foreign_toplevel_manager_v1` when the compositor offers it, and from Hyprland's `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock` when that socket exists. This code was not connected to Hyprland, Sway, or any other compositor here. `WAYLAND_DISPLAY` was unset, and the only Wayland test checks that connect fails with a Wayland error in that case.

i3 was not installed. The X11 test covers the root pixmap i3 displays, including RandR monitor rectangles when the server provides them, and `_NET_WM_STATE_FULLSCREEN` for the pause check. It does not cover i3's own window placement.

These paths are in the tree and were not exercised against the real services:

- YouTube playback. A page URL can be resolved with `yt-dlp` (`-f` prefers a single stream at or below 480p) and then decoded with ffmpeg. `yt-dlp` was not installed here, and no request was sent to YouTube.
- The browser extension. It reads `HTMLVideoElement` state (`paused`, `currentTime`, `videoWidth`, `currentSrc`, `poster`) and forwards JSON through native messaging. It was not loaded in Firefox or Chromium. The native-message length prefix is unit-tested. The script does not call canvas, capture, or EME APIs; a test fails the build if those names appear.
- PipeWire music-mode reaction. When `audio.reactive` is true, the daemon runs `pw-cat --record` on `@DEFAULT_AUDIO_SINK@.monitor` and scales artwork brightness from the RMS. The RMS function is tested. `pw-cat` was not present and no PipeWire daemon was running. The monitor tap does not open a playback stream.
- VLC and Spotify through a real player. Both are MPRIS clients in the same code that passed the fake-bus test. Spotify is always treated as audio plus artwork. VLC local files are probed with ffprobe and, when they contain motion video, decoded with ffmpeg.
- Multiple monitors. The pixel placement (one letterboxed copy per rectangle) is unit-tested. Only a single Xvfb screen was painted.

## Unsupported

- DRM storefronts (Netflix, Disney+, Prime Video, Hulu, Max, Apple TV, Spotify's web player, and the same hosts with a subdomain). MusicalWallpapers does not bypass DRM or browser media buffers.
- Frames from MPRIS. The bus has metadata and a position, not pictures.
- Page capture, `blob:` URLs, and Media Source Extensions. If the only address is a blob, the daemon says so and does not read pixels.
- GPU rendering. A frame is a few thousand solid rectangles. They are filled on the CPU into a shared-memory or X image buffer. There is no Vulkan or EGL path.
- Changing the animation rate. It is 24 FPS.
- Playing or duplicating the media's audio.
- Telemetry.
- A hard dependency on systemd. The binary does not link libsystemd. If `NOTIFY_SOCKET` is set it sends `READY=1` itself, which is optional. runit and a plain shell are enough.

Idle mode shows `idle.wallpaper` as a normal image, or runs `idle.restore_command` and stops drawing so another wallpaper tool can take the screen. If both are empty, the daemon logs that and leaves the last picture in place on X11. On Wayland, stopping the layer surface reveals whatever is behind it.

## Install

Rust 1.85 or newer, ffmpeg, and ffprobe. A Wayland build also needs `libwayland` development files (`pkg-config` name `wayland-client`) so the layer-shell client can link. X11 uses the pure-Rust `x11rb` client and does not need `libX11` at build time.

```sh
cargo build --release
install -Dm755 target/release/mwp ~/.local/bin/mwp
mkdir -p ~/.config/musicalwallpapers
cp config/config.toml ~/.config/musicalwallpapers/config.toml
```

Void Linux: `xbps-install rust ffmpeg wayland-devel` (the devel package name is the one that ships `wayland-client.pc` in your release). Gentoo: `media-video/ffmpeg` and `dev-libs/wayland`. Bedrock Linux: build and run `mwp` in the stratum that owns the graphical session. The binary does not care which supervisor that stratum uses.

`mwp doctor` prints which of those pieces are visible.

## Run

```sh
mwp start              # detach; service managers should use --foreground
mwp status
mwp status --json
mwp mode auto          # also: video, music, static
mwp reload             # re-read the config file; SIGHUP does the same
mwp play /path/to/video.mp4
mwp render --input clip.mp4 --output /tmp/ascii --frames 16
mwp stop
mwp doctor
```

`auto` uses accessible video frames when it has them, otherwise album art, otherwise the idle wallpaper. It does not ask you to switch modes. `video`, `music`, and `static` force one of those and do not invent a picture the source cannot provide.

A video from mpv, VLC, the browser, or `mwp play` with a page URL is downloaded with yt-dlp first, preferring a file of 10MB or less. While that download runs, MusicalWallpapers pauses the player (mpv, MPRIS, or the browser tab if the extension is installed) and the wallpaper. When the file is ready it resumes the player and starts the file at that position so they stay together. Playback loops unless you pass `--no-loop`. If yt-dlp cannot save the file, playback falls back to streaming. The decoder restarts only when the player jumps by more than two seconds. The grid widens to the monitor: 8px blocks on a 1920-wide screen are 240 columns, and the picture is scaled to the largest rectangle that fits, on 1080p, 1440p, and 4K.

Priority when several players are active: an explicit `mwp play` or `media.local_video`, then mpv's IPC socket, then VLC over MPRIS, then the browser extension, then Spotify and other MPRIS players. A playing source outranks a paused one.

Point mpv at the daemon with `--input-ipc-server=$XDG_RUNTIME_DIR/mpv/socket` or set `media.mpv_socket`. VLC's MPRIS interface is the one this project uses; on many Linux builds it is already enabled. Spotify is identified by its MPRIS identity and desktop entry. Artwork may be a `file://` URL or an `https://` JPEG/PNG (8 MiB cap, 5 second timeout).

For a YouTube page, install `yt-dlp` and let the browser extension or MPRIS report the page URL. Direct media URLs (including `googlevideo.com` stream URLs) are handed to ffmpeg. That path was not verified against YouTube's servers.

## Services

systemd user unit, `contrib/systemd/musicalwallpapers.service`:

```sh
install -Dm644 contrib/systemd/musicalwallpapers.service \
  ~/.config/systemd/user/musicalwallpapers.service
systemctl --user daemon-reload
systemctl --user enable --now musicalwallpapers.service
```

The unit is `Type=simple` and runs `mwp start --foreground`. It does not use socket activation or `Requires=` on a systemd library.

runit, for Void's per-user `runsvdir` (and the same layout elsewhere):

```sh
mkdir -p ~/.local/service
cp -a contrib/runit/musicalwallpapers ~/.local/service/
chmod +x ~/.local/service/musicalwallpapers/run
# from the graphical session, if runsvdir is not already supervised:
# runsvdir -P ~/.local/service &
```

The `run` script stays in the foreground and execs `mwp`. Link that service directory from wherever your user `runsvdir` looks (`~/.local/service`, `~/service`, or a runtime directory).

## Browser extension

Optional. Load `extensions/browser/chromium` or `extensions/browser/firefox` as an unpacked extension. Install the native host:

```sh
install -Dm755 contrib/native-messaging/mwp-browser-host ~/.local/bin/mwp-browser-host
# edit "path" and the Chromium extension id in the manifest, then:
mkdir -p ~/.config/chromium/NativeMessagingHosts ~/.mozilla/native-messaging-hosts
cp contrib/native-messaging/com.commitium.musicalwallpapers.json \
  ~/.config/chromium/NativeMessagingHosts/
cp contrib/native-messaging/com.commitium.musicalwallpapers.json \
  ~/.mozilla/native-messaging-hosts/
```

The host only forwards the JSON the content script already built. It is not a frame grabber.

## Configuration

`config/config.toml` is the example. The animation rate is documented there and is not accepted as a knob. Unknown keys are rejected so a typo fails at load instead of being ignored.

`display.backend` is `auto`, `wayland`, `x11`, or `headless`. `auto` prefers Wayland when `WAYLAND_DISPLAY` is set, otherwise X11. `headless` writes PPM frames and is how the daemon is tested without a display.

`display.pause_on_fullscreen` stops decoding while a window is fullscreen. On X11 that is `_NET_WM_STATE_FULLSCREEN`. On Wayland it is the foreign-toplevel fullscreen state, or Hyprland's client list. The pause is global, not per monitor.

## Layout

| Path | Role |
| --- | --- |
| `crates/asciilarp` | asciiLarp renderer |
| `crates/mwp-core` | config, 24 FPS clock, IPC types |
| `crates/mwp-media` | ffprobe, ffmpeg, MPRIS, mpv IPC, artwork, PipeWire tap |
| `crates/mwp-display` | X11 root pixmap, Wayland layer shell, headless PPM |
| `crates/mwp` | `mwp` daemon and CLI |
| `extensions/browser` | optional Firefox and Chromium extension |
| `contrib/systemd` | user unit |
| `contrib/runit` | per-user runsvdir service |

```sh
cargo test --workspace
```

The X11 test starts its own Xvfb. It does not paint the display in `DISPLAY`.

## License

MIT. See [LICENSE](LICENSE).
