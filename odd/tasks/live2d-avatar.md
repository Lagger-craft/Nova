# LangCore Live2D avatar: give the assistant an animated body

Connects Nova's assistant to `~/Projects/langcore-live2d-studio` so its agent
sessions drive a Live2D character (Shuangxian, a vtuber-style avatar): the
studio runs its dev server with an Agent Driver HTTP bridge, an MCP stdio
server (`npm run mcp:agent`) exposes `avatar_*` tools to the agent, and Nova
manages the whole thing like the Maestro integration.

Phase 1 (done outside this repo, no Nova code): pack installed in the studio
(`src/characters/shuangxian/pack.json` + `public/characters/shuangxian/` with
rig part srcs rewritten to `./characters/shuangxian/parts/*.png`), dev server
pinned to `http://127.0.0.1:5173` (`--strictPort`), MCP registered with
`gentle-shell mcp add langcore-live2d --env AGENT_DRIVER_URL=http://127.0.0.1:5173
-- node <studio>/scripts/agent-mcp-server.mjs`; bridge verified via HTTP
(perform started→done) and a stdio JSON-RPC probe (tools/list + avatar_set_state
+ avatar_perform all ok).

## Specs

- **S1** (link request): "Se puede vincular con el proyecto de langcore-live2d-studio, esta en la carpeta ~/Projects/langcore-live2d-studio"
- **S2** (bridge): "La idea es ocupar el npm run mcp:agent para poder conectarlo con la asistente Nova, Asi le damos una animacion y un \"cuerpo\""
- **S3** (character): "Como personaje vtuber o pj podriamos utilizar el siguiente: https://github.com/zhangsan-feng/shuangxian-live2d"
- **S4** (phase order, user choice): "Fase 1 y luego Fase 2" — first connect and test, then plan the Nova integration (Settings section, automatic session state) as a feature document.
- **S5** (dev server lifecycle): "tiene verificar que el servidor este corriendo, para que no lo abra varias veces cuando cierre nova y lo vuelva abrir. Tambien si esta detenido el servidor lo levante y se conecte"
- **S6** (avatar window on open): "Al abrir nova no se levanta un navegador con el nuevo cuerpo de Nova y tambien se ve el overlay de la waifu." — when Nova opens, the body window (a browser showing the character) must open by itself and must not show the Studio's UI overlay (use the studio's character-only `?mode=pet&char=<id>` view).
- **S7** (voice/speech reactions, verbatim): "no hace animaciones al hablar y al yo estar hablano no muestra un indicativo de escuchar o de pensar al estar formulando la respuesta" — the avatar must move its mouth while the assistant speaks, show a listening indicator while the user speaks, and show a thinking indicator while the reply is being formulated.

## Tasks

| ID | Specs | Route | Commit |
| --- | --- | --- | --- |
| T1 | S2 | worker: pure config/arg-builder in `gentle-core` — resolve the studio folder, build the `gentle-shell mcp add langcore-live2d --env AGENT_DRIVER_URL=<url> -- node <studio>/scripts/agent-mcp-server.mjs` command and the dev-server launch args (`--port 5173 --strictPort`); tests with temp dirs | 02518aa1 |
| T2 | S2, S1 | worker: Settings › Integrations section (mirror `features/settings/maestro.rs`): install (register MCP via `gentle-shell mcp add`), `status` (bridge `GET /api/agent/status` reachable + server in Pi's mcp.json), `test_connection` (parse status JSON: clients, characterId), `disconnect` (`gentle-shell mcp remove`); both locale files + docs/integrations.md | 45b8f24d |
| T3 | S2, S1 | worker: setup/lifecycle — launch the studio dev server (pinned port, strictPort) when integrating, detect it already running, health check with the 2-minute first-run deadline if node was just provisioned; log file under the app's data dir | 1a9db9ab |
| T4 | S2 | worker: session-state mirroring (optional, gated behind the integration being enabled) — on session events (thinking while the agent works, speaking while a reply streams) call the bridge `POST /api/agent/state`; never block or fail the session on bridge errors | d5523cf3 |
| T5 | S5 | worker: independent dev server (remove stop-on-app-quit, keep manual Stop), auto-start on app open when registered + studio present + bridge offline + no live persisted pid (background, log-only, once per process), single-flight launch guard + persisted pid wait so reopening never spawns a duplicate | — |
| T6 | S6 | worker: pure `pet_url`/`pet_url_on_port`, `CHARACTER_ID`, open-window condition and toggle parse in `gentle_core::live2d`; open the system browser once per process at the pet view after the bridge answers (auto-start/attach flow), gated by registered + new Settings toggle (default on, `live2dOpenWindowOnStart`); toggle in Settings › Integrations › LangCore Live2D; locales + docs | — |
| T7 | S6 | worker: before auto-opening the avatar window, fetch the bridge status and skip the open when any connected client has role `pet` (body already visible); pet-connection check added to `should_open_avatar_window` in `gentle_core::live2d`, status fetch fail-open in `features/setup/live2d.rs` | — |
| T8 | S7 | worker: `AvatarState::Listening` in `gentle_core::live2d`; dedicated `setup::live2d::mirror_listening(bool)` hooked at the same `push_to_talk.rs` points as `waifu::set_listening(true/false)`, through the same mirror gate, fire-and-forget | — |
| T9 | S7, T4 | worker: mouth animation during TTS — `speech.rs` sends `POST /api/agent/perform` with `speech.text` and a pure duration estimate from the audio when playback starts (fire-and-forget, audio never blocked, log-only failures); thinking/speaking state bodies carry `expression: "focused"/"happy"` from a pure table in gentle-core | — |

## Log

- **L1** (verbatim request): "Se puede vincular con el proyecto de langcore-live2d-studio, esta en la carpeta ~/Projects/langcore-live2d-studio. La idea es ocupar el npm run mcp:agent para poder conectarlo con la asistente Nova, Asi le damos una animacion y un \"cuerpo\". Como personaje vtuber o pj podriamos utilizar el siguiente: https://github.com/zhangsan-feng/shuangxian-live2d"
- **L2** (user choice): "Fase 1 y luego Fase 2" — "Primero conecto y pruebo; si funciona bien, planifico la integración en Nova (Settings, estado automático) como feature document."
- **L3** (Phase 1 evidence, no Nova code): shuangxian pack installed in the studio project; dev server pinned to 5173 (5179/5180 port drift fixed by killing a leftover instance and using `--strictPort`); the remote pack's `assetBase: "."` and bare `parts/*.png` rig srcs fail locally — local convention is `assetBase: "./characters/<id>"` and rig srcs `./characters/<id>/parts/*.png` (see `src/characters/registry.ts`, `public/characters/seria/`); MCP registered globally (`gentle-shell mcp list`: connected, 5 tools) and verified with a stdio JSON-RPC probe; character switch persists via `POST /api/agent/state` with `characterId`.
- **L4** (user request): "Implementa la fase 2 y hagamos las prueas para poder compilarlo con la app de Nova y asi abrirlo desde el app lauyncher" — implement Phase 2, verify, build Nova, and launch it from the app launcher.
- **L5** (T4 surface expansion): the writer asked to add `crates/app/src/features/session/{events.rs,lifecycle.rs,mod.rs}` to the allowed edit surfaces; approved by the parent as a technical routing decision (session transitions are only observable there).
- **L6** (slice note): the branch accumulated >400 authored changed lines across work-unit commits (T1–T4, ~8.7k lines on `live2d-avatar` since `origin/nova-core`, including pre-existing stacked commits from `assistant-music-memory`); delivery shape (chained PRs) is decided at publishing time, not by this doc.
- **L7** (verification): full gate green on `live2d-avatar` — `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --locked` (0 failures), `cargo build --release -p nova --locked` ok. Isolated first run (`HOME=$(mktemp -d)`) boots and initializes its data dirs; `gentle-screen` could not drive input (no window manager available to the tool), so in-app visual checks (Settings › Integrations › LangCore Live2D, Launch/Stop, mirroring toggle) remain for the human. `~/.local/bin/nova` replaced with the new release binary (backup `nova.bak-20x47`); `~/.local/share/applications/nova.desktop` → `nova-desktop` → `~/.local/bin/nova` verified, so the desktop launcher now opens the new build.
- **L8** (T5 request, S5): "tiene verificar que el servidor este corriendo, para que no lo abra varias veces cuando cierre nova y lo vuelva abrir. Tambien si esta detenido el servidor lo levante y se conecte" — make the studio dev server independent of Nova's lifetime (no quit hook), detect it across restarts without spawning a second one, and start it in the background on app open when it is stopped.
- **L9** (T6 request, S6): "Al abrir nova no se levanta un navegador con el nuevo cuerpo de Nova y tambien se ve el overlay de la waifu." — after the dev server auto-start/attach flow confirms the bridge answers, open the system browser once per app process at `http://127.0.0.1:5173/?mode=pet&char=shuangxian` (character-only view, no Studio UI overlay), only when the integration is registered and the new Settings toggle "Open the avatar window when Nova starts" is on (default on, `live2dOpenWindowOnStart`); if the bridge never answers, nothing opens and the failure is logged only. Cross-process duplicate tabs from repeated Nova restarts are accepted for now.
- **L10** (T7, S6): user reported a leftover pet window from a previous run caused a second avatar window; added a guard that checks `GET /api/agent/status` for a connected client with role `pet` and skips the auto-open when one exists (fail-open if the status cannot be fetched).
- **L11** (T7 regression fix, S6): a stale pet socket (window closed hours earlier, WebSocket still listed by `GET /api/agent/status`) made the T7 guard skip the open on Nova start, leaving no avatar window. The guard is now time-based: skip only when a `role: "pet"` client's `connectedAt` is less than 120 s old (`PET_CLIENT_FRESH_SECS`), using the minimum pet-client age computed from the status and current Unix ms (`pet_client_age_seconds`); old connections no longer block, and a missing timestamp or failed status fetch still fails open.
- **L12** (T8/T9, S7): "no hace animaciones al hablar y al yo estar hablano no muestra un indicativo de escuchar o de pensar al estar formulando la respuesta". Added `AvatarState::Listening` and a per-state expression table (`state_expression`: thinking → `focused`, speaking → `happy`, idle/listening keep the pack default) plus `perform_url`/`perform_body`/`speech_duration_sec` in `gentle-core`. `setup::live2d::mirror_listening(bool)` mirrors push-to-talk start/stop at the existing `waifu::set_listening` call sites through the same mirror gate. `speech.rs` sends a fire-and-forget `POST /api/agent/perform` with the spoken text and duration estimated from the PCM samples when TTS playback opens the mouth (both Kokoro and ElevenLabs paths), so the avatar's visemes follow the audio without blocking it; bridge failures are logged only.
