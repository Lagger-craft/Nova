# Music playback autonomy

The voice assistant must decide by itself where/how to play music, chain a fallback
when one method fails, and only ask the human (or hand it over) when the risk is high
or everything is broken. Branch `feat/machine-context` (or a follow-up branch);
test runner: `cargo fmt` + `cargo clippy --workspace --all-targets --locked -- -D warnings`
+ `cargo test` (+ `node scripts/check-locales.mjs` if any app string moves).

## Specs

S1: "Tambien me gustaria que fuera mas autonomo, osea que el dese en donde reproducir la musica y que si no puede hacerlo de una manera busque una alternativa, solo en caso de emergencia o cuando el riesgo es alto me pida permiso o que tengo que hacerlo yo manualmente"

S2: Strategy (ask_user_choice): "Prompt + código" — "El modelo decide y encadena según las guías del prompt, Y el código encadena las alternativas mecánicas aunque el modelo no lo pida (local → yt-dlp → navegador/gentle-stream)."

S3: Fallback order (ask_user_choice, multi): "Abrir YouTube en el navegador" then "gentle-stream de fondo" — when neither the local folder nor yt-dlp/mpv can play, open the YouTube search in the user's browser first; if that is also unavailable, gentle-stream background music last. `open_app` was explicitly not selected as a music fallback.

S4: Ask-the-human cases (ask_user_choice, multi): "Instalar software" — when something must be installed (mpv, yt-dlp, sudo/xbps) the assistant asks instead of installing; "Riesgo alto / fuera de lo conocido" — actions outside the known music paths (non-music URLs, unknown apps, system configuration changes) are asked first; "Todo roto (emergencia)" — nothing playing and every path down: tell the user and wait instead of retrying forever.

S5: Existing behavior kept: local folder first then yt-dlp inside `play_search` (`crates/app/src/features/voice/turn.rs:573-594`); every tool outcome still lands in `assistant-music-history.jsonl`; the six music tools stay voice-round-only; assistant music texts stay hardcoded Spanish (outside locale catalogs) while app-side strings keep passing `scripts/check-locales.mjs`; `MAX_TOOL_ITERATIONS = 4` unchanged.

S6: Checks: `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test` green; new pure tests cover the fallback decision (yt-dlp unavailable/unplayable → browser; browser unavailable → gentle-stream; all down → emergency text) and the prompt guidance carries the autonomy rule; docs (`docs/features.md` music paragraph, `README.md` if it describes music) updated.

## Tasks

T1 (S2, S5, S6) — route: inline — commit: pending — pure fallback decision + failure texts in `crates/core/src/assistant/music.rs` with tests.
T2 (S2, S3, S6) — route: inline — commit: pending — chain in `Music::play_search` (`turn.rs`): local → yt-dlp → browser YouTube search → gentle-stream, each step only when unavailable/failed; app-side tests.
T3 (S1, S4, S5, S6) — route: inline — commit: pending — autonomy guidance: `MUSIC_GUIDANCE` (`assistant/mod.rs:67-72`) + `play_music`/`open_url` descriptions: decide alone, chain alternatives, ask only for install / high risk / everything down.
T4 (S6) — route: inline — commit: pending — docs + full checks (`fmt`, `clippy`, `test`, `check-locales`).

## Log

L1: "Perdon, el audio ya funciona correctamente tanto en local como el de elevenlabs. El lo que falta es hacer la build nuevamentee asi que dame un momento para saber si funciona con el nuevo prompt. Tambien me gustaria que fuera mas autonomo, osea que el dese en donde reproducir la musica y que si no puede hacerlo de una manera busque una alternativa, solo en caso de emergencia o cuando el riesgo es alto me pida permiso o que tengo que hacerlo yo manualmente"

L2: Explorer map of the music subsystem: tools `music.rs:91-190`, dispatch `turn.rs:1327-1347`, strategies (local `turn.rs:578-583`, yt-dlp `584-589`, launcher `1137-1214`, gentle-stream NOT reachable from the tool loop), no permission gates today, actionable Spanish failure texts `music.rs:894-970`, insertion points `play_search`/`AssistantTools::run`, tests `core/assistant/tests.rs:457-1560` + `turn.rs:2378-4050`, docs `docs/features.md:341`, `README.md:156-172`, `docs/integrations.md:701`.

L3: Scope decided by the user (ask_user_question, three questions): strategy = prompt + código; fallbacks = navegador YouTube, luego gentle-stream (no open_app); pedir permiso en = instalar software, riesgo alto/fuera de lo conocido, todo roto (emergencia).

L4: Worker my3dmlnx-3-ro4b delivered all four tasks with per-S verdicts covered; parent re-verified (core assistant 77 passed, turn tests 67 passed, full suite 2969 passed / 0 failed, fmt+clippy+check-locales green) and committed as `369a87b0` on feat/machine-context. Real gentle-stream execution not live-tested (injected); scratch logs left in /tmp only.
