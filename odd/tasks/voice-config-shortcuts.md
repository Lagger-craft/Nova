# Voice config, credentials, example config.toml and shortcuts

User's machine setup for the assistant: durable credentials for the voice round,
a default `~/.config/nova/config.toml`, an example config in the repo docs,
voxtype installed, Super+Z to talk, and a mute shortcut for vesktop.
Strategy: inline (machine setup + one small docs change in the repo);
test runner: docs-only change → `node scripts/check-locales.mjs` not needed,
no code; machine config verified by running the app voice round.

## Specs

S1: "osea no hacer un respaldo, pero si ver una manera mejor de evitar perder las credenciales" — a durable way to keep the credentials, not a one-off backup copy.
S2: "En el readme no hay nada que indique el formato de example de config.toml, lo que si seria bueno es agregar uno por defecto de ejemplo" — add a default example config.toml to the repo docs.
S3: "Tambien hay que crear el mio en ~/.config/nova/config.toml que tenga para colocar la variable del opencode-go y que defina que quiero que por defecto se use mimo-v2.6-flash" — user's config.toml with an `opencode-go` provider, its `api_key_env` variable, and `default_provider` + `default_model = "mimo-v2.6-flash"`.
S4: "ademas de colocar la apikey de elevenlabs" — the `[tts]` section with the ElevenLabs key (docs/features.md: the key may also come from `ELEVENLABS_API_KEY` in the environment, which takes precedence).
S5: "si mal no recuerdo tambien iba que colocar las api que sirven para poder agregar el generador de voz localmente que habiamos implementado" — the local voice generator (kokoro TTS fallback, voxtype STT) needs no keys; document what it needs so the user knows what to place where.
S6: "Sobre voxtype creo que no era necesario pero me falta instalarlo" — install voxtype (sherpa-onnx STT; README says AUR package, Void Linux has none).
S7: "agregar el atajo de teclado para presionar Super+Z y que me permita dialogar con mi asistente" — Hyprland/DMS bind: Super+Z runs `nova --talk`.
S8: "preparar un atajo de teclado que me permita mutearme de discord, mas especifico en este caso seria de vesktop" — a keyboard shortcut that mutes the user in vesktop.

## Tasks

T1 (S3, S4, S5, S1) — route: inline — created `~/.config/nova/config.toml` (opencode-go, `api_key_env = "OPENCODE_GO_API_KEY"`, default model `mimo-v2.6-flash`; [tts] commented with ElevenLabs defaults) + `~/.config/nova/keys.env` mode 600 with `OPENCODE_GO_API_KEY`/`ELEVENLABS_API_KEY` placeholders, sourced from `~/.profile` and `~/.bashrc`; TOML parse verified with python tomllib; keys still placeholders (user pastes values).
T2 (S2) — route: inline — full-accepting-field example config.toml added to docs/features.md before the ElevenLabs paragraph; `node scripts/check-locales.mjs` green (3787 keys, no new literals).
T3 (S6) — route: inline — voxtype 1.4.0 linux-x86_64-avx2 installed at `~/.local/bin/voxtype`; `voxtype setup --download --model base.en` ok (ggml-base.en.bin present); `voxtype doctor`: model ✓, transcribe ✓, CPU ✓; remaining doctor warning: no config.toml (defaults used) and wtype missing (affects voxtype's own paste + our mute script).
T4 (S7) — route: inline — `hl.bind("SUPER + Z", hl.dsp.exec_cmd("nova --talk"))` appended to `~/.config/hypr/dms/binds-user.lua`; end-to-end pending a `nova` binary on PATH (release rebuild running, wrapper to come).
T5 (S8) — route: inline — approach chosen by the user: send Discord's own mute to vesktop. `~/.config/hypr/scripts/vesktop-mute.sh` written (focus vesktop, wtype Ctrl+Shift+M, refocus previous window; no jq) and `hl.bind("SUPER + ALT + M", …)` appended to binds-user.lua; end-to-end pending `wtype` (needs user's sudo: `xbps-install -S wtype jq`).

## Log

L3: wtype + jq installed by the user (sudo xbps-install); release build rebuilt with the local toolchain (old release binary demanded glibc 2.43, this Void has 2.41); `nova` linked into `~/.local/bin`; `nova --talk` verified to exit 0 by finding the running instance and sending it the toggle (its headless `nova-server`); `--diagnostics` revealed the portal needs `nova.desktop`, installed to `~/.local/share/applications` and the data dir's applications folder. Work-unit commits on `chain/19-screen-desc-fix-docs`: `9de60cb3` (T-clippy fixes), `36f9fbfa` (T2). Slice note: branch is already 15k lines past its base; delivery shape decided when publishing. Live test of Super+Z recording and the vesktop mute relay left to the user at the keys.

L1: "osea no hacer un respaldo, pero si ver una manera mejor de evitar perder las credenciales. En el readme no hay nada que indique el formato de example de config.toml, lo que si seria bueno es agregar uno por defecto de ejemplo. Tambien hay que crear el mio en ~/.config/nova/config.toml que tenga para colocar la variable del opencode-go y que defina que quiero que por defecto se use mimo-v2.6-flash, ademas de colocar la apikey de elevenlabs, si mal no recuerdo tambien iba que colocar las api que sirven para poder agregar el generador de voz localmente que habiamos implementado. Sobre voxtype creo que no era necesario pero me falta instalarlo y agregar el atajo de teclado para persionar Super+Z y que me permita dialogar con mi asistente. Tambien preparar un atajo de teclado que me permita mutearme de discord, mas especifico en este caso seria de vesktop"

L2: Context found: `nova --talk` toggles the running app's voice recording (crates/app/src/cli.rs:17-19) — Super+Z maps to it directly. The voice round reads `~/.config/nova/config.toml` via `gentle_core::llm::Config::load` (docs/integrations.md:646,709); ElevenLabs speech reads `[tts]` (api_key/voice/model) with env `ELEVENLABS_API_KEY` winning field by field (docs/features.md:343). Kokoro TTS needs no key (fallback). STT: local `voxtype` binary in PATH, or remote `NOVA_STT_API_URL`. No `~/.config/nova/` exists yet; no API keys in shell profiles. OS is Void Linux (no AUR): voxtype must come from source or its GitHub release. DMS binds live in `~/.config/hypr/dms/binds-user.lua` (`hl.bind` format, never overwritten by dms setup).
