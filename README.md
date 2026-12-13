# Nova

Nova is a personal assistant app built on top of
[Gentle Shell GPUI](https://github.com/Gentleman-Programming/gentle-shell-gpui):
a native Rust (GPUI + gpui-kit) desktop app that keeps the base workspace
(workspaces, panes, Git, in-app browser) and adds a persistent assistant on top
of it — a waifu overlay that reacts while it speaks, local voice (speech to
text and text to speech) and a push-to-talk global hotkey.

> **Credits**: Nova is a fork of Gentle Shell GPUI by
> [Gentleman Programming](https://github.com/Gentleman-Programming), MIT
> licensed; see [CREDITS.md](CREDITS.md) for the original authors. This is a
> personal project with no affiliation with or endorsement by Gentleman
> Programming. Gentle Shell™ is their trademark.

## Status

Work in progress. The base fork, providers, local voice, the SUPER+Z
push-to-talk hotkey and the waifu overlay are in; the conversational round
(voice → LLM → speech → lip-sync) is wired and under live testing.

## Features

- **Native desktop base** — the Gentle Shell GPUI workspace: agent tabs
  talking to a `gentle-shell --mode rpc` process, tiling panes, files, Git,
  terminals and an in-app browser.
- **Waifu overlay** — a floating, always-on-top, click-through window with
  idle / listening / speaking states and periodic blinking; the mouth moves
  with the speech envelope of the synthesized audio.
- **Push-to-talk (`SUPER+Z`)** — a global hotkey registered through the
  freedesktop GlobalShortcuts portal (Wayland) with an X11 grab fallback;
  hold to record, release to transcribe.
- **Local voice** — speech to text through `voxtype` (sherpa-onnx) and text to
  speech through Kokoro ONNX with espeak-ng phonemes; opt-out with
  `NOVA_VOICE=0`.
- **Multi-provider LLM** — a strict TOML config
  (`~/.config/nova/config.toml`) mirroring the original Ana layout
  (`default_provider`, `[providers.NAME]`, `api_style` chat/anthropic, keys
  only from environment variables), streamed with SSE.
- **Shared conversation** — voice turns share the session history and are
  injected into the transcript of the Nova window.

## Runtime requirements

- A Rust toolchain (edition 2024) and the usual GPUI/Linux system libraries
  (wayland, xkbcommon, WebKitGTK 4.1, fontconfig, Vulkan).
- `espeak-ng` for Kokoro phonemes; `voxtype` (sherpa-onnx) for transcription.
- Waifu art lives outside the repository at `~/.local/share/nova/waifu/`
  (the bundle's license forbids redistributing the original files).

## Building and running

```bash
cargo run -p nova -- [FOLDER]     # -p "!cmd" runs a shell command at startup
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
