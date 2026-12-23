# Local character voice (XTTS-v2 on the RX 7600)

Kokoro cannot sound like Rem/Zero Two (54 fixed voices, 3 in Spanish, no
cloning). The chosen route is a LOCAL XTTS-v2 model on the user's AMD RX 7600
(8 GB), whose stated priority is gaming and talking to the assistant at the
same time. Environment today: Python 3.14 (no pip), no uv/torch/ROCm, 374 GB
free, 31 GB RAM, 16 cores.

## Specs

- S1 — "Sobre el tts localemnte funciona bien, Solo que faltaria mejorar su calidad o la tonailidad para hacerlo parecer mas humano, Como una de Rem de rezero o zero two. Crees que es posible?" → reply speech can use a cloned character voice (Rem, Zero Two) through a local XTTS-v2 model; Spanish replies are spoken in that cloned voice.
- S2 — "Sigamos con la opcion local y si el modelo que dijiste que es de 3Gigas aprox, la idae principal es poder jugar y hablar con el assitente al mismo tiempo." → synthesis runs on the RX 7600 with a measured VRAM footprint of ≈3 GB or less during synthesis; while a game occupies the GPU, or whenever the local provider fails/unavailable, reply speech must fail over to the next provider (ElevenLabs → Kokoro) instead of blocking or delaying the reply.
- S3 — Character reference clips: the user supplies short reference audio (6–30 s) per character (Rem, Zero Two) stored under `<app data dir>/voice-refs/` as `<name>.wav`/`.mp3`; XTTS takes the reference per request, so several characters coexist and can be switched without reloading the model. T4 includes instructions for the user to extract clips (ffmpeg) if absent.
- S4 — Nova owns the lifecycle: it spawns the local XTTS server itself on first use (same pattern as the Live2D dev server: persist state, no manual terminal), reports a clear error if spawn/health fails, and never blocks a reply on it (S2 failover).
- S5 — A third switch "Local (XTTS)" on Settings › Integrations › Voice, persisted exactly like `ttsKokoro`/`ttsElevenlabs` (settings.json, default OFF), and `speech_plan` order when enabled: Local → ElevenLabs → Kokoro; disabled/failed Local falls through.
- S6 — Environment: uv-managed Python 3.11 venv at `~/.local/share/nova-tts/` (system 3.14 has no pip and coqui needs ≤3.12), ROCm torch wheel for the RX 7600 (gfx1102 → `HSA_OVERRIDE_GFX_VERSION=11.0.0` if needed). SPIKE FIRST (T1): prove torch sees the GPU and XTTS synthesizes before wiring anything; if ROCm cannot work, STOP and report — CPU/alternatives are a new user decision (project rule: never XTTS on CPU for the reply path).
- S7 — New user-facing strings ship in `en.json` + `es.json` (neutral Spanish, tú); `node scripts/check-locales.mjs` passes. Model/venv live outside the repo (stated paths: `~/.local/bin/uv`, `~/.local/share/nova-tts/`).

## Tasks

| ID | S# | route | commit |
| --- | --- | --- | --- |
| T1 | S6 | parent (background bash) | d1a7f69f |
| T2 | S3 | user (supplies reference clips) | — |
| T3 | S1,S4 | worker | d1a7f69f |
| T4 | S5,S1 | worker | d1a7f69f |
| T5 | S2,S7 | worker (tests + checks) | d1a7f69f |
| T6 | S1-S7 | parent (fmt/clippy/test/check-locales + live test) | — |

- T1 — Spike (background): install uv → `~/.local/bin`; `uv venv --python 3.11 ~/.local/share/nova-tts/venv`; install `torch` (ROCm wheel) + `coqui-tts`; verify `torch.backends.hip.is_available()` + device name; espeak-ng reference wav → load `tts_models/multilingual/multi-dataset/xtts_v2` → synthesize a 3 s Spanish clip; print wall time and VRAM used. Report exact numbers; STOP on failure.
- T2 — User provides Rem/Zero Two reference clips (6–30 s, clear speech) into `<app data dir>/voice-refs/`; parent gives ffmpeg extraction guidance on request.
- T3 — Server module `crates/app/src/features/voice/xtts.rs` mirroring the `elevenlabs.rs` shape, PLUS the server script `crates/app/src/features/voice/xtts_server.py` shipped with `include_str!` and written to the data dir (the `features/screen/mod.rs` `install_extension` + `write_if_changed` pattern). Spawn: `NOVA_XTTS_PYTHON` env (default `~/.local/share/nova-tts/venv/bin/python`) runs the script with `HSA_OVERRIDE_GFX_VERSION=11.0.0`, `TORCH_ROCM_AOTRITON_ENABLE_EXPERIMENTAL=1`, `COQUI_TOS_AGREED=1` (the measured best cell, RTF 3.59); reuse a live server via a persisted pid file + `GET /health` (skips the ~13 s model load), else spawn and poll `/health` up to 90 s. `POST /tts` {text, reference_path, language} on 127.0.0.1 only → raw i16le mono 24 kHz (= `gentle_core::voice::SAMPLE_RATE`, so it drops into the Kokoro playback path); the server splits text into sentences and synthesizes chunk by chunk (bounded memory, per-chunk error isolation); client timeout ≥90 s, cancellable before the request; every failure surfaces as `VoiceError` (never panic, never block).
- T4 — `voice/tts.rs` gains the `ttsXtts` switch (default OFF) and `speech_plan` gains the Local-first order (S5); Settings › Integrations › Voice gains the third switch + `voice-refs` picker hint; locales en+es.
- T5 — Tests: plan order with all switch combinations (incl. Local failed → fallthrough), prefs roundtrip for `ttsXtts`, server-response parsing with fixtures; full checks green.
- T6 — `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test`, `node scripts/check-locales.mjs`; live test: speak a reply in the character voice with the switches exercised (Local on/off, failover), measure VRAM during synthesis while a game or `vkcube`/browser video occupies the GPU if feasible.

## Log

- L1 (user, verbatim): "Sobre el tts localemnte funciona bien, Solo que faltaria mejorar su calidad o la tonailidad para hacerlo parecer mas humano, Como una de Rem de rezero o zero two. Crees que es posible?"
- L2 (user, verbatim): "Sigamos con la opcion local y si el modelo que dijiste que es de 3Gigas aprox, la idae principal es poder jugar y hablar con el assitente al mismo tiempo."
- L3 (evidence): Kokoro = 54 fixed voices (`voices-v1.0.bin`), Spanish only `ef_dora`/`em_alex`/`em_santa`, no cloning; user GPU = AMD Navi 33 RX 7600 8 GB; env = Python 3.14.10 no pip, no uv, no torch, no ROCm, 374 GB free, 31 GB RAM, 16 cores; project note `odd/tasks/assistant-tools-and-voice.md` already records "XTTS-v2 on GPU stays a future … never XTTS on CPU"; prior decision L4 of that doc: TTS → remote provider acceptable, local GPU the stated alternative.
- L4 (decision): local route chosen by the user over ElevenLabs voice library and Fish Audio; gaming + talking simultaneously is the primary constraint (S2).
- L5 (evidence): ElevenLabs stays as configured fallback; the TTS toggle menu (commit 9ebab251) is the substrate this feature extends.
- L6 (spike evidence, 2026-12-22): env built at `~/.local/share/nova-tts/venv` (uv, Python 3.11, torch 2.5.1+rocm6.2 + torchaudio + coqui-tts 0.29 + transformers 4.57.x — coqui needs >=4.57, transformers 5.x crashes on torch 2.5). `HSA_OVERRIDE_GFX_VERSION=11.0.0` is MANDATORY on that wheel (gfx1102 invisible natively). XTTS-v2 synthesizes Spanish on the RX 7600: load 12-14 s, VRAM peak 2.15 GB (S2 ✓, ~5.8 GB left for games), output valid.
- L7 (matrix evidence, 2026-12-22): every half-precision cell crashes on this stack — fp16 → `HSA_STATUS_ERROR_INVALID_ISA` (6.2+override) / `HSA_STATUS_ERROR_EXCEPTION` (2.8 native, ±AOTRITON, ±`MIOPEN_FIND_MODE=3`), bf16 → segfault (exit 139); torch 2.9 blocks on torchcodec (PyPI wheel is CUDA-only, cannot dlopen on ROCm). Only fp32 survives: **RTF 3.59** (6.2+override+AOTRITON) vs 6.53 (2.8 native). Steady-state ~21 s for 4-5 s audio. Caveat: Elden Ring was running during parts of the matrix — re-measure clean in T6.
- L8 (user decision, verbatim answer): "Modo lento, opt-in" — Local XTTS ships as opt-in slow mode (default OFF per S5); Kokoro/ElevenLabs remain the conversational path. T3 requires sentence-chunked synthesis with generous timeouts (≥90 s); true first-packet streaming playback is a later optimization, not part of T3.
- L9 (T6 live evidence, 2026-12-22, test `real_spawn_synthesis_and_reuse_via_the_rust_path`): the full Rust path works end-to-end — cold `spawn_server()` 20.6 s (script install + venv python + model load), `synthesize()` 9.8 s for 1.53 s of audio (**RTF 6.44 with Elden Ring running** vs 3.59 idle — GPU contention makes slow mode ~1.8x slower while gaming), pid-reuse second spawn 0.02 s ✓, cleanup kills the server. VRAM with game + XTTS: 7496→7711 MB of 8192 MB — works without OOM but nearly saturated; long sessions with heavier games may need XTTS off. Checks green: fmt, clippy -D warnings, 2949 tests 0 failed, locales 3785 keys.
- L10 (user, verbatim): "Sobre el tema de las voces esta mas o menos bien. Ya mas adelante se puede mejorar si esque hay manera." → accepted as-is; **T2 (character reference clips) deferred by the user**. Improvement paths parked (not scheduled): (a) newer torch/ROCm so fp16 runs on gfx1102 — the crash matrix in L7 is the speed blocker, RTF 3.59→likely <1 if fp16 works; (b) sentence-streamed playback (first sentence plays while the rest synthesizes); (c) ElevenLabs voice design/clone as fast cloud character voice (already paid); (d) re-test MIOpen/hipBLASLt gfx1102 support on a future ROCm. T6's character-voice listen test stays blocked on T2; everything else in T6 is verified (L9).

- L11 (evidence): shipped as commit `d1a7f69f` (feat(voice): opt-in local XTTS provider with failover); T3/T4/T5 complete (checks green, Rust path live-verified in L9), T1 evidence in L6-L9, T2 deferred (L10) and T6 blocked on it.
- L12 (user, verbatim): "La voz todavia falta mejorarla, pero se vera mas adelante es una mejora a cosniderar n obligatorio a realizar de manera local." → the voice improvement stays OPTIONAL (not mandatory), deferred again; when eventually done it must take the LOCAL route (no cloud), consistent with L8.
