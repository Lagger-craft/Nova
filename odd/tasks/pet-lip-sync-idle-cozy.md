# pet-lip-sync-idle-cozy

Fix the pet avatar's stuck-open mouth and late lip-sync, keep the avatar animating while the
session stays idle, and add a cozy room background for the pet window. Specs quote the user
verbatim; tasks are the delegation units; the log records evidence and decisions.

## Specs

### S1 — The mouth must not stay open after speaking

User (verbatim): "se queda con la boca abierta y no modula nuevamente"

User (verbatim): "Cuando habla por el tts queda con la boca abierta, pero una vez termina el audio recien hace la animaciond e hablar y despues vuelve a estar con la boca abierta"

Clarification (verbatim answers): the speech happens "Cuando el asistente responde", and it happens "Siempre".

Observable: while the TTS reply plays, the mouth modulates; when the reply is over, the mouth returns to the pack's neutral expression instead of staying open.

### S2 — The lip-sync animation must play during the audio

User (verbatim): "una vez termina el audio recien hace la animaciond e hablar"

Observable: the speech clip must not wait behind the idle clips; the mouth animation runs while the TTS audio is playing, not after it ends.

### S3 — The avatar keeps animating while idle

User (verbatim): "Podemos agregarle animaciones al personaje"

Observable: while the mirrored state stays idle, the idle sway clip keeps playing — the next clip follows the running one — instead of stopping after a single clip.

### S4 — Cozy room background

User (verbatim): "Ademas de agregar un fondo como de una habitacion cossy"

Observable: the pet window shows a cozy room background; the pet URL resolves `bg=cozy` to it and Nova's pet window asks for that preset.

## Tasks

- T1 | S1, S2, S4 | gentle-ai-worker | `crates/core/src/live2d.rs`: speech perform body uses `"mode": "interrupt"`; state body sends `"expression": "default"` for states with no expression of their own; `PET_BG_PRESET` = `"cozy"`; tests updated in the same file. | commits: e9c7f74c (fix), 00021fce (cozy preset)
- T2 | S3 | gentle-ai-worker | `crates/app/src/features/setup/live2d.rs`: while the mirrored state stays `AvatarState::Idle`, post the next idle clip as the running one ends (today `post_idle_clip()` runs once per idle entry); stop on state change. | commit: 0779b215
- T3 | S4 | gentle-ai-worker | `src/petBackground.ts` and `tests/petBackground.test.mjs` in /home/lagger/Projects/langcore-live2d-studio (outside the Nova root; authorized by the user in L5): add the `cozy` background preset selectable via `?bg=cozy`. | commit: none — left uncommitted in langcore-live2d-studio (commits there were not requested)

## Log

- L1 (user request, verbatim): "Podemos agregarle animaciones al personaje [Image #1]  Ya que habla, pero despeus cuando termina se queda con la boca abierta y no modula nuevamente. Ademas de agregar un fondo como de una habitacion cossy"
- L2 (user, verbatim): "Cuando habla por el tts queda con la boca abierta, pero una vez termina el audio recien hace la animaciond e hablar y despues vuelve a estar con la boca abierta"
- L3 (user answers, verbatim): speech source — "Cuando el asistente responde"; frequency — "Siempre".
- L4 (evidence): `/tmp/nova-live2d-debug.log` captured the real payloads: `STATE {"state":"speaking","expression":"happy"}` at 2026-12-17T14:39:20.948Z followed 1 ms later by `STATE {"state":"idle"}` with no expression; two idle `PERFORM`s of `durationSec: 25` with `"mode":"queue"` (14:39:12.013Z, 14:39:20.950Z); the speech `PERFORM` with `"speech":{"text":…,"durationSec":37.477}` also queue-mode at 14:39:23.602Z. The speech clip could only run after both idle clips (~14:40:02Z), i.e. after the ~37.5 s TTS audio had already ended (~14:39:58Z). `state_expression(Speaking) = Some("happy")` at `crates/core/src/live2d.rs:237` maps to `ParamMouthOpenY: 0.86` in the bridge's `EXPRESSION_PRESETS`, and `state_body` at `crates/core/src/live2d.rs:243` omits the expression for Idle, so the bridge keeps `happy` as the persistent mouth base.
- L5 (decision, verbatim): the user chose "Sí, tocar langcore-live2d-studio" — writing the `cozy` preset in /home/lagger/Projects/langcore-live2d-studio is authorized.
- L6 (decision): Nova is already on feature branch `live2d-avatar`; the work continues there.
- L7 (verification): `cargo fmt --check` OK; `cargo clippy --workspace --all-targets --locked -- -D warnings` OK; `cargo test` exit 0 (job log `/tmp/gpDmZLk8/gentle-jobs-PeFGKT/job-3.log`); spot checks `cargo test -p gentle-core live2d` 22/22, `cargo test -p nova live2d` 14/14, langcore `node --test tests/petBackground.test.mjs` 6/6 and `npm run build` exit 0. Live against the bridge: STATE speaking+happy showed the open mouth, STATE idle+default closed it; an idle perform queued then a speech perform with `mode:"interrupt"` took over immediately (`active: …-34, queue: 0, state: speaking`); `?bg=cozy` rendered the room (wood wall, night window, lamp glow).
- L8 (delivery): commits on `live2d-avatar` — e9c7f74c, 00021fce, 0779b215 (this document follows as its own slice). The branch carries 25 commits since `origin/nova-core` (5125 authored lines); push/PR shape remains the user's decision.
- L9 (langcore): README.md and README.en.md preset lists updated to include `cozy` (doc-only follow-up). The langcore working tree also holds the temporary orchestrator debug edit in `server/agentDriverCore.ts`, reverted during cleanup, and the T3 changes left uncommitted.
