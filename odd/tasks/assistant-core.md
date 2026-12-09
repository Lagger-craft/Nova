# Nova — assistant core (fork de gentle-shell-gpui)

Nova es un asistente virtual personal con waifu, construido desde cero en una
carpeta nueva como fork de gentle-shell-gpui (MIT, Gentleman Programming).
Porta la lógica del proyecto Ana original (providers, voz, overlay) a Rust
dentro del fork, con navegador integrado ya presente, animaciones de la waifu
al hablar y atajo SUPER+Z para hablar directamente.

## Specs

- S1 — "empezamos de nuevo el proyecto de Ana en una carpeta vacia y hacemos como un fork con gentle-shell para utilizar su logica y asi tenerlo de base para poder empezar"
- S2 — "la version gui de gentle-shell agrego una opcion de navegador web" → el navegador integrado de la GUI se conserva sin cambios como base.
- S3 — "Se podria agregar una waifu o un personaje para que muestre y tenga animaciones mietras habla"
- S4 — "usar el atajo de teclado de SUPER + Z para poder hablar directamente"
- S5 — "tiene lo de voxtype si mal no recuerdo" → voz: STT local (voxtype/sherpa-onnx) + TTS (Kokoro), portados de Ana.
- S6 — "todos los credits a gentlemman programming ya que es su trabajo. Yo solo estaria usandolo de base para un proyecto personal." → CREDITS.md y licencia MIT conservados; sin implicar afiliación ni endorsement (aviso de marca gentle-shell™); nombre del proyecto: Nova.
- S7 — Decisión de arquitectura (usuario): "Todo a Rust en el fork" — providers, voz y waifu reescritos en Rust dentro del workspace.
- S8 — Decisión de alcance (usuario): "Carpeta nueva, empezar de cero" — el repo Ana original queda intacto como referencia.

## Tasks

| ID | Spec | Route | Commit |
|----|------|-------|--------|
| T1 | S6, S1 | inline+worker | 5f11132 |
| T2 | S1, S7 | inline | — |
| T3 | S7, S8 | worker | 716f8aa |
| T4 | S5 | worker | 13e6398 |
| T5 | S4 | inline+worker | 05f47b5, 8741543 |
| T6 | S3 | worker | — |
| T7 | S2, S3, S6 | inline | — |
| T8 | S1-S7 | inline | — |

- T1 — Rebranding a Nova: renombrar binario/identificadores, conservar CREDITS.md y LICENSE NOTICE MIT, quitar cualquier afirmación de afiliación. Verificado con grep de "gentle-shell" en strings públicos.
- T2 — Baseline: `cargo build` del workspace del fork pasa tal cual; documentar tiempos y requisitos del toolchain.
- T3 — Providers en Rust: config TOML multi-provider (api_style chat/anthropic), claves solo por env var, streaming. Espejo de la config de Ana (README original: default_provider, [providers.NAME], base_url, api_style, api_key_env, default_model).
- T4 — Voz: STT local (voxtype/sherpa-onnx) + TTS Kokoro en Rust, con opt-out. Espejo de la Phase 2 de Ana.
- T5 — SUPER+Z: hotkey global de push-to-talk registrado por la app (Wayland: portal/global shortcuts; fallback X11). Un solo disparo por pulsación.
- T6 — Waifu: overlay/panel con animaciones que reaccionan mientras habla (lip-sync por amplitud del TTS + estados idle/listening/speaking).
- T7 — Integración: flujo conversacional completo voz → LLM → TTS → animación; navegador existente usable en paralelo.
- T8 — Verificación final: build limpio, tests, y que el repo quede commiteado en unidades revisables.

## Porting reference (mapa del Ana original)

Referencia de port para T3-T6, extraída con evidencia path:line del repo Ana:

- **Providers (T3)**: TOML con validación estricta (`ana/config.py:206-354`), claves solo por env (`resolve_key`, `:194-204`), dos dialectos wire: `/chat/completions`+Bearer vs `/messages`+`x-api-key`+`anthropic-version` (`ana/client.py:162-224`), SSE normalizado a eventos `reasoning/text/tool_call/finish` (`:239-368`), rechazo de imágenes a endpoints no-loopback (`:93-160`).
- **Voz (T4)**: push-to-talk con 2 presses, graba 16 kHz mono S16 vía `pw-record`/`arecord` (`ana/voice/stt.py:233-330`); `voxtype transcribe <wav>` como subprocess tomando la última línea stdout (`:70-114`); Kokoro ONNX cacheado + Piper opcional, playback `paplay`→`aplay` (`ana/voice/tts.py:63-148`); pausa MPRIS vía dbus (`ana/voice/media.py:47-88`); flag `--no-voice` default voz ON (`ana/cli.py:803-815`).
- **Waifu (T6)**: GTK4 layer-shell overlay (namespace `ana-waifu`, TOP|RIGHT) — GPUI no tiene layer-shell, usar wlr-layer-shell vía smithay-client-toolkit; eventos JSON por FIFO → reemplazar por channels; states `idle/talk/blink` + moods `neutral/happy/curious/alert/sleepy` (`ana/overlay.py:116-197`, `ana/mood.py:15-95`); el turn engine parentea `talk/say/idle` por turno (`ana/cli.py:361-392`).
- **Turn engine (T7)**: `run_agent` con hasta 4 rounds de tool-calling y history shapes por dialecto (`ana/agent.py:20-241`), `ToolRegistry.to_spec(style)` (`:58-82`), tools por defecto: `web_search` (Tavily), `current_time`, 5× `hypr_*`, `system_info`, `screenshot`, `memory_save/search` (`ana/tools.py:19-298`).
- **Gotchas**: reemplazar `tomllib` por crate TOML; reemplazar todos los subprocess (voxtype, pw-record, paplay, hyprctl, grim, dbus-send) por crates Rust/audio-IPC; el TUI Textual necesita equivalente GPUI.

## Log

- L1 — "y si empezamos de nuevo el proyecto de Ana en una carpeta vacia y hacemos como un fork con gentle-shell para utilizar su logica y asi tenerlo de base para poder empezar. ademas la version gui de gentle-shell agrego una opcion de navegador web. Se podria agregar una waifu o un personaje para que muestre y tenga animaciones mietras habla. ademas de usar el atajo de teclado de SUPER + Z para poder hablar directamente. Ya que tambien tiene lo de voxtype si mal no recuerdo. Obviamente todos los crediots a gentlemman programming ya que es su trabajo. Yo solo estaria usandolo de base para un proyecto personal."
- L2 — Decisión: estrategia = "Fork de la GUI (gentle-shell-gpui)" (verify MIT: Cargo.toml `license = "MIT"`, README badge; sin archivo LICENSE en raíz; aviso de marca gentle-shell™ de Alan Buscaglia).
- L3 — Decisión: "Carpeta nueva, empezar de cero" — Ana actual queda como referencia en /home/lagger/Projects/IA-Local/Ana.
- L4 — Decisión: "Todo a Rust en el fork".
- L5 — Decisión: nombre del proyecto = "Nova" (propio, sin afiliación).
- L6 — Evidencia: fork clonado en /home/lagger/Projects/IA-Local/Nova @ a616fc7; workspace = crates/{core,pi-rpc,app,server}, ~314k líneas Rust.
- L7 — Toolchain: sin sudo disponible (pidió contraseña) → rustup en ~/.cargo (cargo 1.100.1, edition 2024 OK); deps del sistema verificadas con pkg-config (wayland-client/xkbcommon/webkit2gtk-4.1/gtk3/gstreamer/vulkan/fontconfig/freetype: todas OK).
- L8 — Explorer completó el mapa de Ana (providers/voz/overlay/turn engine) — ver sección Porting reference.
- L9 — T1 completo: rebrand a Nova (127 rutas) commit 5f11132 en rama `nova-core`; fmt+clippy+build+2539 tests en verde. Corte de 1108 líneas autorizadas >400: es una unidad mecánica de rebranding (una conducta), boundary registrado aquí; forma de publishing al elegirla. Follow-ups sin tocar (por contrato): wordmark pixel-art del banner, docs/**, GENTLE_SHELL_SERVER_REPO del installer (apunta upstream), launcher-v1.desktop congelado, design_tokens.rs.
- L10 — T3 completo: port de providers a `crates/core/src/llm.rs` commit 716f8aa (config TOML estricta, claves solo por env, request builders chat/anthropic, SSE parser incremental), 24 tests nuevos test-first, fmt+clippy+workspace tests en verde (860 en core). Deferred a T7: transport HTTP, tool execution/rounds, tool-schema generation; vision/keep_alive/screen/react fuera del alcance de T3.
- L11 — T4 completo: voz portada commit 13e6398. Core: `crates/core/src/voice/` (sanitize, tokenizer con vocab MIT embebido de kokoro_onnx, split 510, WAV, config NOVA_* con opt-out NOVA_VOICE). App: `crates/app/src/features/voice/` (stt pw-record/arecord + voxtype, espeak-ng FFI runtime vía libloading, kokoro ort+npz cacheado, paplay→aplay). espeak-ng 1.52.0 instalado por el usuario (sudo pacman -S espeak-ng). Decisión: ningún crate TTS sirvió (kokoro-rs sin licencia, loqui-* solo inglés) → port manual del pipeline kokoro_onnx. Workspace 2585 tests verdes; synth real español 1.173s@24kHz verificado. features/voice lleva #![allow(dead_code)] — T5/T7 hacen el wiring. Aprobación orquestador: 1 línea `pub mod voice;` en features/mod.rs fuera de superficies.
- L12 — Atajos de teclado (pedido del usuario): retirados los dos binds de Ana en `~/.config/umbriel/config.d/90-user-extra.toml` — `Mod+N` (ana-quick) y `Mod+Z` (ana-talk-hotkey); TOML validado + `umbriel msg config-reload` OK. SUPER+Z queda libre para T5. La cheat-sheet de iNiR (`scripts/inir`, filas Mod+N de paneles Today/sidebar/notif) no se tocó: es documentación de features de iNiR y no tiene bind real en esta máquina; los Meta+A/Meta+Alt+A documentados de Ana nunca estuvieron registrados acá (no hay KDE).
- L13 — T5 completo: commits 05f47b5 (core: máquina de estados push-to-talk, **7 tests** — el "8" que decían los runs era un test de `commands` que coincidía con el filtro; corrección del verificador independiente) + 8741543 (app: registro portal + fallback X11 + controller). Riesgo cerrado con `Risk: item 5, item 6`; verificador independiente PASS (item 5: cero deriva de versiones — solo 4 líneas de dependencias directas, paquetes ya resueltos en el lock; item 6: el glue portal/X11 no tiene test automatizado). Review nativo RDD aprobado y cerrado (lineage review-30412ca91ea987d0, lenses risk/resilience/reliability, 3 model runs opencode-go/hy4-flash, authority burned) con 8 hallazgos advisory no-bloqueantes. Evidencia en vivo: (1) ruta Wayland pura en umbriel tras aprobación física — `umbriel global-shortcuts --json` = `[{application: dev.nova.app, live: true, trigger: Super+Z, source: stored}]`, aprobación persistida en `~/.local/state/umbriel/global-shortcuts.json` (keysym 122 + Mod4); (2) fallback X11 verificado con transcripciones reales; (3) hold-to-talk verificado (WAV 4.8s + frase transcrita). Gotchas del portal (costosos de reconstruir): xdg-desktop-portal ≥1.21 exige app id de host vía `Registry.Register` sobre una **conexión zbus dedicada** (la compartida del proceso ya estaba auto-asociada con id vacío por otro usuario de ashpd en GPUI); `APP_ID=dev.nova.app` + archivo `~/.local/share/applications/dev.nova.app.desktop` instalado con Exec resoluble (el portal agrega `.desktop`; `nova.desktop` y `dev.gentle-shell.gpui` fallan — el último, por guion en segmento no final, lo rechaza el validador de ashpd); panel de aprobación de umbriel: **dos Enter frescos** (avanzar + aprobar), cualquier otra tecla o click cancela, un solo intento de bind por sesión; los keybinds del compositor tienen prioridad sobre los shortcuts de apps (L12 fue prerequisite). Checks: fmt + clippy -D warnings + 2591 tests en verde. Follow-ups T7/T8: comentario desactualizado en `last_transcript()` (dice "taking" pero clona — advisory R3-1/R4-3); stop/transcribe síncronos en el hilo del hotkey (R4-1/R4-2); aserciones para builds no-Linux y config NOVA_VOICE inválida (R3-3/R3-5); packaging: subir un `dev.nova.app.desktop` de release o alinear APP_ID (el instalado apunta al binario debug); el commit 05f47b5 dice "8 tests" por el mismo error de conteo — real: 7.
