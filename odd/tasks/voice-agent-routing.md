# Voice prompts reach the session agent

When the person speaks in Assistant mode the transcript must go to the session's agent
(which has the `screen` tool and vision) instead of the local parallel assistant, and the
agent's answer must be spoken. Branch `chain/19-screen-desc-fix-docs`; strategy: inline
(single dependent unit); test runner: `cargo fmt` + `cargo clippy --workspace --all-targets
--locked -- -D warnings` + `cargo test` (pure logic in `gentle-core`).

## Specs

S1: "Amigo, funciona el boton para tomar screenshot, el problema esque si le dijo por voz que tome una captura de pantall o me diga que se ve en mi monitor principal no es capaz de tomar una captura y "ver"" — route chosen by the user when offered three: "Enrutar Assistant al agente", described as "Cambio de código: en modo Assistant, la consulta de voz se envía al agente de la sesión (que tiene la tool screen y visión), y su respuesta se lee en voz alta." Acceptance: with voice mode Assistant and a live session target, the transcript is submitted to that session's agent through the same delivery Dictate uses (`VoiceOutcome::Prompt` → `submit_voice_prompt`), so the agent runs with its tools (including `screen`) and vision; the reply lands in the transcript through the normal event stream and is spoken.

S2: The agent's reply to a voice prompt is spoken even in Assistant mode: `plan_reply_speech` gains the voice-prompt signal and a finished reply owed to voice speaks. A typed (non-voice) reply in Assistant mode is not spoken — today only Dictate speaks session replies (`crates/core/src/voice/mod.rs:494-497`) and that behavior is preserved.

S3: Without a live session, Assistant keeps today's local round exactly: `turn::round` + `inject_turn` + the round speaking its own reply (`crates/app/src/features/voice/push_to_talk.rs:410-419`); the injected turn stays suppressed for `speak_answer` so nothing is spoken twice.

S4: Dictate is unchanged: same routing (live session → agent), every finished session reply spoken. Existing voice tests keep passing with only the added parameter.

S5: (Derived from AGENTS.md's interface-text rule, a requirement the user did not state) The composer mode strings must stop calling Assistant the "parallel assistant" when it now talks to the agent: update `session.voice.mode.assistant` and the mode tooltips in both `crates/core/locales/en.json` and `es.json` in the same change; Spanish is neutral, tú, no voseo.

S6: Checks: `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test` green; new pure tests cover the routing decision (Assistant + live session → the session) and the speech gate (Assistant + voice prompt → Speak; Assistant + typed reply → skip).

## Tasks

T1 (S2, S6) — route: inline — commit: pending — evidence: RED (E0061, firma de 4→5 argumentos) → GREEN `cargo test -p gentle-core voice`: 34 passed, incl. `reply_speech_speaks_the_reply_owed_to_a_spoken_prompt_in_assistant_mode`.
T2 (S1, S3, S4, S6) — route: inline — commit: pending — evidence: RED (E0425/E0599) → GREEN `cargo test -p nova`: 1457 passed / 0 failed (`a_session_outcome_carries_the_recorded_session`, `voice_target_snapshot_tracks_session_identity`); final suite re-run in T4 after the mode-field cleanup.
T3 (S5) — route: inline — commit: pending — evidence: `node scripts/check-locales.mjs` green (3785 keys en/es, no new literals); labels, tooltips and `voice.notice.session_gone` updated in both languages.
T4 (S6) — route: inline — commit: pending — evidence: `cargo fmt` clean; `cargo clippy --workspace --all-targets --locked -- -D warnings` green (fixed the dead code the change left: `VoiceMode` import, `voice_mode()` getter, unused `cx`); `cargo test` full workspace green (nova 1459 passed / 0 failed, gentle-core 34 voice tests) incl. `voice_prompt_owes_its_reply_only_for_a_real_turn` y `voice_prompt_that_reaches_the_agent_arms_the_spoken_reply`; `node scripts/check-locales.mjs` green. RDD: assess → review nativo tier high (lineage `review-3e0d41f3a88b36ee`, lentes risk/resilience/readability/reliability) → hallazgo R3-1 CRITICAL → corrección en commit `5de0bc03` → validador aprobado → ack completado, autoridad quemada (estado `approved`).

## Log

L1: "Amigo, funciona el boton para tomar screenshot, el problema esque si le dijo por voz que tome una captura de pantall o me diga que se ve en mi monitor principal no es capaz de tomar una captura y "ver""

L2: Root cause (explorer evidence): the default `VoiceMode::Assistant` runs a separate local loop (`crates/app/src/features/voice/push_to_talk.rs:387-421` → `turn::round`) whose tool list (`crates/core/src/assistant/mod.rs:73-110`) has no `screen` and whose reply is only injected as text (`session/events.rs:34-50`); only Dictate submits to the session agent (`session/submit.rs:274-288`). The button works because it uses the session path.

L3: Route chosen by the user (ask_user_question): "Enrutar Assistant al agente" — "Cambio de código: en modo Assistant, la consulta de voz se envía al agente de la sesión (que tiene la tool screen y visión), y su respuesta se lee en voz alta."

L4 (design): routing depends only on the live session snapshot, so `VoiceTarget` lost its `mode` field (the mode no longer decides delivery). The mode now decides only what is spoken: Assistant speaks the reply owed to the microphone (`voice_reply_due`, set by `submit_voice_prompt`, consumed when the prompt's turn ends in `speak_answer`), Dictate keeps speaking every reply. Typed replies in Assistant stay unspoken (S2). Locale labels/tooltips and `voice.notice.session_gone` updated in en+es (S5).

L5: El árbol mezclaba este feature con el del botón de compartir sin commitear y había transacciones de review nativas activas; el assess nativo exigió declarar los untracked. Decisión del usuario (ask_user_question): "Commitear lo mío y revisar solo eso" — commit selectivo (solo mis hunk en submit.rs/composer.rs) y review sobre el rango commiteado.

L6: Review nativo sobre el commit c2ba5e90 (tier high por `process_boundary` en voice/mod.rs; lentes risk+resilience+readability+reliability, 4 corridas de modelo + 1 refuter). Hallazgo R3-1 (CRITICAL, reliability): `voice_reply_due` se armaba antes de saber si el envío inicia un turno — un `/model` por voz dejaba la bandera puesta y el siguiente reply escrito se hablaba, violando S2. Corrección acotada planificada en 55 líneas, aplicada en 53: `submit` toma la deuda al entrar y `send` la re-arma solo en `send_prompt_with` (el único punto que inicia un turno), `check_files_then_send` la lleva por el camino asíncrono; tests: `voice_prompt_owes_its_reply_only_for_a_real_turn` (multiplataforma) + `voice_prompt_that_reaches_the_agent_arms_the_spoken_reply` (unix, con backend falso). Commit `5de0bc03`.

L7: Validador dirigido aprobó la corrección (1 corrida de modelo); review cerrado en `approved` con ack completado y autoridad quemada. 5 hallazgos advisory no bloqueantes (R1-001, R2-001/002/003, R4-001) — varios describen el estado pre-corrección y quedan como trabajo futuro si se quiere (p. ej. renombrar `SpeechSkip::ParallelMode`). Commits del feature en `chain/19-screen-desc-fix-docs`: `c2ba5e90` + `5de0bc03`; la cadena pasa del slice de ~400 líneas, la forma de publicación (PR encadenado) la decide el usuario.
