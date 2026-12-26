<div align="center">

<img src="packaging/icons/icon-512.png" width="140" alt="Nova" />

# Nova

**A personal assistant that lives on your desktop** — waifu overlay, local
voice, push-to-talk and a full coding workspace, in one native Rust app.

[![Rust](https://img.shields.io/badge/Rust-GPUI%20%2B%20gpui--kit-DEA584?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-blueviolet)](docs/install.md)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](#license)
[![Status](https://img.shields.io/badge/status-WIP%20·%20nova--native--rebuild-orange)](#status)

[Features](#features) · [Quick start](#quick-start) ·
[Install](#installing-by-distribution) · [Docs](docs/README.md) ·
[Credits](CREDITS.md)

</div>

Nova is built on top of
[Gentle Shell GPUI](https://github.com/Gentleman-Programming/gentle-shell-gpui):
it keeps the base workspace (workspaces, panes, Git, in-app browser) and adds a
persistent assistant on top of it — a waifu overlay that reacts while she
speaks, local voice (speech to text and text to speech) and a push-to-talk
global hotkey.

> **Credits**: Nova is a fork of Gentle Shell GPUI by
> [Gentleman Programming](https://github.com/Gentleman-Programming), MIT
> licensed; see [CREDITS.md](CREDITS.md) for the original authors. This is a
> personal project with no affiliation with or endorsement by Gentleman
> Programming. Gentle Shell™ is their trademark.

## Status

Work in progress on the `nova-native-rebuild` branch, in development phase:
this is not stable or released behavior. The base fork, providers, local
voice, the SUPER+Z push-to-talk hotkey and the waifu overlay are in; the
conversational round (voice → LLM → speech → lip-sync) is wired and under
live testing. The repository-level changes this branch is making are listed
in the roadmap below.

## Roadmap (`nova-native-rebuild`)

What is actively changing on this branch; see
[docs/architecture.md](docs/architecture.md) for the code layout and
[ADR-0005](docs/adr/0005-bundled-runtime-staged-native-engine.md) for the
staged independence plan.

- **Native rebuild** — the character lives inside the app instead of a
  separate overlay, and music and the tower (internal games) are removed.
- **Default waifu art** — a waifu is installed automatically from the LangCore
  Live2D studio into the app's data folder so it works on open, with a
  settings page to change it (T13, commit `804f5ba8`). When no studio model is
  found, a user-configured HTTPS `.zip` URL can be used instead; Nova never
  contacts a hardcoded host.
- **Live2D character selector** — Settings › Integrations › Live2D now lets you
  pick which character the avatar shows while the studio bridge answers:
  `seria` (default) or `lop-demon-maid`. The choice is saved in the app's
  `settings.json` under `live2dCharacter` and is used both for the avatar
  window URL and the embedded studio canvas. An unknown `character=` in the
  pet URL falls back to the default character and shows a notice instead of
  switching silently.
- **Base character** — the character lives in the
  [LangCore Live2D studio fork](https://github.com/Lagger-craft/langcore-live2d-studio),
  which ships the `lop-demon-maid` pack (its software is AGPL-3.0 and its art
  assets are non-commercial only — see the pack's `ASSET-NOTICE.md`). To have
  the base character, clone that repo into your home folder and let Nova
  connect to it:

  ```sh
  git clone https://github.com/Lagger-craft/langcore-live2d-studio \
    ~/Projects/langcore-live2d-studio
  cd ~/Projects/langcore-live2d-studio && pnpm install
  ```

  Then in Nova: Settings › Integrations › Live2D → Install. Nova registers the
  `langcore-live2d` MCP server, starts the studio dev server on port 5173 and
  opens the avatar window; no manual pack placement is needed, the pack is
  already in that repo.
- **Planned** — full native Live2D character integration (T14) and the full
  voice loop: microphone VAD → STT (API or local) → agent → TTS (T15).
- **Staged independence** — bundled runtime first, then migrating
  agent-adjacent logic in Rust, and an aspirational native engine last (not
  committed or scheduled).

## Features

|  | Feature | What it does |
| --- | :--- | --- |
| 🪟 | **Native desktop base** | The Gentle Shell GPUI workspace: agent tabs talking to a `gentle-shell --mode rpc` process, tiling panes, files, Git, terminals and an in-app browser |
| 🌸 | **Waifu overlay** | A floating, always-on-top, click-through window with idle / listening / speaking states and periodic blinking; the mouth moves with the speech envelope of the synthesized audio |
| 🎙️ | **Push-to-talk (`SUPER+Z`)** | A global hotkey through the freedesktop GlobalShortcuts portal (Wayland) with an X11 grab fallback; hold to record, release to transcribe |
| 🗣️ | **Local voice** | Speech to text through `voxtype` (sherpa-onnx) and text to speech through Kokoro ONNX with espeak-ng phonemes; opt-out with `NOVA_VOICE=0` |
| ☁️ | **Remote speech (optional)** | With `ELEVENLABS_API_KEY`, replies are spoken by ElevenLabs and the mouth follows the returned audio; a failed call falls back to Kokoro |
| 🌦️ | **Voice round tools** | `get_weather` (Open-Meteo) and `web_search` (DuckDuckGo) — both keyless; the tool loop is bounded to four model calls |
| 🧩 | **Multi-provider LLM** | A strict TOML config (`~/.config/nova/config.toml`) mirroring the original Ana layout, streamed with SSE |
| 💬 | **Shared conversation** | Voice turns share the session history and are injected into the transcript of the Nova window |

### The voice hotkey

Hold `SUPER+Z` to record and release to transcribe, where the session delivers
key releases: the GlobalShortcuts portal does, and so does the X11 key grab.
Where neither does — niri has no portal backend — bind one key to
`nova --talk`, which **toggles** instead: press once to start talking, press
again to stop and send. The recording cap (`NOVA_VOICE_MAX_SECONDS`) still
stops a forgotten recording on its own and runs the round all the same.

```kdl
// ~/.config/niri/config.kdl
Mod+Z { spawn "nova-desktop" "--talk"; }
```

With no Nova running, `nova --talk` is an ordinary launch: there is nothing to
toggle. Both triggers drive the same state machine, so only one recording runs
at a time and a toggle that arrives while a round is transcribing or speaking
is dropped, exactly like a second press.

## Quick start

```bash
# 1. Get Nova
git clone https://github.com/Lagger-craft/Nova.git && cd Nova

# 2. Build (see Installing by distribution for system packages)
cargo build --release

# 3. Run
cargo run -p nova -- [FOLDER]    # -p "!cmd" runs a shell command at startup
cargo run -p nova -- --talk      # toggle the running app's voice recording
```

Requirements: a Rust toolchain (edition 2024), the GPUI/Linux system
libraries, and [Gentle Shell](docs/install.md#requirements) on your `PATH`
(Nova launches `gentle-shell --mode rpc` under the hood).

## Installing by distribution

Full build requirements are listed in [docs/install.md](docs/install.md).
Pick your distribution:

|  | Distribution | One-liner |
| --- | --- | --- |
| 🤖 | [Arch-based](#arch-based-arch-manjaro-cachyos) | `sudo pacman -S …` or the AUR |
| 🌱 | [Void Linux](#void-linux) | `sudo xbps-install -S …` |
| ❄️ | [NixOS](#nixos) | `nix run /path/to/Nova` — a `flake.nix` ships in the repo |

### Arch-based (Arch, Manjaro, CachyOS)

Build dependencies:

```bash
sudo pacman -S --needed rust pkgconf gtk3 webkit2gtk-4.1 gst-plugins-base gst-plugins-good glib2 openssl alsa-lib vulkan-icd-loader wayland libxkbcommon fontconfig
```

Then build from source:

```bash
cargo build --release
```

Or install from the AUR (`nova`) with an AUR helper. The optional voice tools
(`voxtype`, `mpv`, `yt-dlp`) are also on the AUR.

### Void Linux

Build dependencies:

```bash
sudo xbps-install -S rust pkg-config gtk3-devel webkit2gtk-devel gstreamer-devel gst-plugins-base-devel glib-devel openssl-devel alsa-lib-devel wayland-devel libxkbcommon-devel fontconfig-devel
```

Then build from source:

```bash
cargo build --release
```

The binary lands in `target/release/nova`; `packaging/linux/` has the
`.desktop` entry if you want a launcher.

### NixOS

A `flake.nix` ships in the repository. Try, install or build with:

```bash
nix run /path/to/Nova
nix profile install /path/to/Nova
nix build /path/to/Nova
```

Or add it to your system flake as an input:

```nix
inputs.nova.url = "path:/home/<you>/Projects/Nova";   # or git+https once published
# configuration.nix:
environment.systemPackages = [ inputs.nova.packages.x86_64-linux.default ];
```

For development (`nix develop` gives you Rust, Node.js and every runtime
library on `LD_LIBRARY_PATH`), the system-flake integration and the packaging
gotchas, see [docs/nixos.md](docs/nixos.md).

## Runtime requirements

To build: a Rust toolchain (edition 2024) and the usual GPUI/Linux system
libraries (wayland, xkbcommon, WebKitGTK 4.1, fontconfig, Vulkan).

The voice pipeline (Linux, Wayland/PipeWire) needs these programs on `PATH`:

| Program | Used for | Note |
| --- | --- | --- |
| `pw-record` or `arecord` | microphone capture (16 kHz mono WAV) | PipeWire preferred, ALSA fallback |
| `pactl` | detect the default microphone | absent: `NOVA_MIC_DEVICE` is required |
| `voxtype` | speech to text (sherpa-onnx) | AUR: `voxtype` |
| `paplay` / `aplay` | audio playback | PipeWire / ALSA fallback |
| `espeak-ng` | phonemes for Kokoro (library + data) | `NOVA_ESPEAK_LIBRARY` / `NOVA_ESPEAK_DATA` override the paths |
| `mpv` | music the assistant plays | absent: it says it cannot play |
| `yt-dlp` | resolves a music search for `mpv` | not needed for a fixed playlist URL |

It also needs the Kokoro ONNX model at `~/.local/share/kokoro/`
(`NOVA_KOKORO_DIR` overrides it). The whole voice pipeline is optional: set
`NOVA_VOICE=0` to run without any of the programs above.

<details>
<summary><b>☁️ Remote speech with ElevenLabs (optional)</b></summary>

Export `ELEVENLABS_API_KEY` where the app's environment is set (the same
`~/.config/nova/api.env` the wrapper sources) and it speaks every reply, with
`NOVA_ELV_VOICE` (default `EXAVITQu4vr4xnSDxMaL`) and `NOVA_ELV_MODEL`
(default `eleven_multilingual_v2`) picking the voice and model. The key only
needs the **Text to Speech** permission — Nova never lists voices, so the
voice id is configuration. Kokoro stays installed as the fallback: without a
key, or when an ElevenLabs call fails, the same reply is spoken locally and
the failure is printed (`nova: elevenlabs speech failed (…); using kokoro`).
No `ffmpeg` is needed either way: ElevenLabs answers raw 22.05 kHz PCM that
the app wraps as a WAV itself.

</details>

<details>
<summary><b>🌦️ Weather</b></summary>

Weather questions need a city: set `NOVA_WEATHER_CITY` where the app's own
environment is set, for example `NOVA_WEATHER_CITY="Santiago de Chile"`. It is
geocoded with Open-Meteo's keyless geocoding API, and without it the assistant
says it has no location instead of guessing one. Neither the weather nor the
search needs an API key.

</details>

<details>
<summary><b>🎵 Music</b></summary>

The assistant plays music with `mpv` installed and `yt-dlp` for YouTube.
Music on disk comes first — `play_music` looks in the local folder
(`NOVA_MUSIC_LOCAL_DIR`, defaulting to `/mnt/externo/music`) and plays the
file whose name covers the request best (the whole request or one strong word
of it, since a spoken title arrives mangled), while a request with no track
words at all like "pon mi música" picks a track from that folder; with no
resemblance at all the words go to YouTube and `yt-dlp` plays the top result.
`NOVA_MUSIC_PLAYLIST` (same place as the other settings) holds a fixed
playlist URL to put on, and "pará la música" / "siguiente" stop it or skip a
track. Playlist URLs are opened as whole playlists, not as the single video
they start with: a YouTube radio mix (`…&list=RD…&start_radio=1`) becomes a
queue the assistant can skip through.

Every player starts at 55 % of its own volume; `NOVA_MUSIC_VOLUME` (0–130)
changes that starting point for new players. "Subí el volumen", "ponela al
40 %" and "silenciá la música" move that player's own volume (0–130, in steps
of 15) or mute it; the app prepares and speaks the percentage that really
ended up set, and it never touches the system volume. One detached `mpv`
serves the whole session on `$XDG_RUNTIME_DIR/nova-mpv.sock`.

`play_music` decides by itself and chains its alternatives instead of
stopping at a missing tool: local or `yt-dlp` first, then the query's YouTube
search opened in the default browser, then gentle-stream background music,
and only when every path is down the emergency sentence that tells the model
to inform the user and wait rather than retrying; with nothing playing a
volume command answers that instead of starting a player of its own. Every
attempt still records one history outcome, with `failed` only for that final
emergency. The assistant's guidance keeps it autonomous and asks the user
only to install software (`mpv`, `yt-dlp`, `sudo`/`xbps`), for high-risk or
unknown actions (non-music URLs, unknown apps, system configuration changes),
or in that emergency; with a playlist nobody configured it says so instead of
pretending to play something.

</details>

Waifu art lives outside the repository at `~/.local/share/nova/waifu/`
(the bundle's license forbids redistributing the original files).

## Building and running

```bash
cargo run -p nova -- [FOLDER]     # -p "!cmd" runs a shell command at startup
cargo run -p nova -- --talk       # toggle the running app's voice recording
cargo fmt
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test
```

Before every commit `fmt`, `clippy` and `test` must pass; CI runs `clippy` and
`test` on macOS, Windows and Linux. Project rules and architecture live in
[docs/architecture.md](docs/architecture.md) and [AGENTS.md](AGENTS.md);
testing without touching a real instance is described in
[docs/development.md](docs/development.md).

## License

MIT, inherited from the upstream project; the full contributor list is in
[CREDITS.md](CREDITS.md).
