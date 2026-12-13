# Voice talk toggle

Nova's push-to-talk cannot receive key-release events under niri: the session has no
GlobalShortcuts portal backend (only xdg-desktop-portal-gnome implements it, and it needs
gnome-shell) and the X11 grab fallback only sees keys while an XWayland window is focused.
The portal identity itself was fixed in the previous unit (app id `nova`, live RED/GREEN
proven). Decision: add a toggle-style trigger Nova accepts over its instance socket, so niri
can bind one key press per call.

## Specs

S9 — (user verbatim, 2026-12-13) "Al hablar en la interfaz me dice error 400 de que hubo un
problema entre el mensaje y el proveedor de opencode." Parent-confirmed live: OpenCode Go's
`/chat/completions` returns 400 `MissingSessionID` without an `x-opencode-session` header and
200 with it; Nova's DIRECT LLM path (`gentle_core::llm::build_request`, used by the voice
round) never sends it. Requirement: `gentle_core::llm` config gains an optional per-provider
`headers` map (ordered, default empty, appended after auth) AND the direct path sends a
process-stable `x-opencode-session` for the opencode.ai host when none is configured, so
voice works without user setup. The agent-tab path is untouched (Pi already sends the header).

S8 — (user decision, assistant choice verbatim: "2. Wayland como default del fork") The
Linux window backend defaults to Wayland-native when a Wayland session is present, so the
layer-shell waifu (S7) and the desktop overlay are the out-of-box experience. X11/XWayland
becomes the opt-out: `GENTLE_SHELL_GPUI_WAYLAND=0` restores today's X11 default (for the
in-app WebKitGTK browser embedding, which is what X11 was the default for — display.rs:
"Wayland has none"). The pure resolver `gentle_core::display_server::linux_window` is the
single source of truth; its test seam takes the env values, so RED→GREEN is the whole
behavioral change. Only the DEFAULT flips — explicit opt-in (`=1`) and WSLg native stay,
`wayland-only` and `x11-only` sessions are unaffected, and every caller (window(),
windowing(), waifu gate) keeps reading the same function.

S7 — (user verbatim, 2026-12-13) "La idea es que el overlay de la waifu no esté ligado a
gentle-shell, sino que esté fijo a nivel del escritorio. Ya que si yo cambio de workspace la
idea es que me siga." → the waifu becomes a wlr-layer-shell surface (layer `overlay`,
click-through via interactivity none, transparent, anchor TOP-LEFT with the S5 margin),
which niri maps on ALL workspaces — it follows the user across workspace switches by
construction. Evidence this is reachable here: gpui-pre 0.3.11 ships `layer_shell` support
(`src/platform/layer_shell.rs`, `examples/layer_shell.rs`) and Nova already runs as a
Wayland-native client (niri reports its app_id). The old ODD note (L14) that Nova must run
under XWayland is stale for the overlay: if creating the layer surface ever fails, log
loudly and fall back to today's PopUp so voice keeps working.
S6 — (user verbatim, 2026-12-13) "En el caso que detecte que hay un programa en fullscreen
en la workspace que yo estoy ocupando podría moverse al monitor HDMI-A-1. Cuando salga de
la ventana de fullscreen volver al monitor donde se encuentra mi cursor." → the overlay:
(a) when a fullscreen window exists on the currently focused workspace, relocates itself to
the HDMI-A-1 output (top-left anchor of THAT output; if HDMI-A-1 is absent, stay put);
(b) when no fullscreen window remains on the focused workspace, returns to the top-left
anchor of the output that currently contains the POINTER (not the last-known monitor);
(c) fullscreen state must be observed without busy-work: reuse existing overlay timers with
a ~1–2 s niri IPC poll (`niri msg -j windows` via the session socket) or niri's event stream
— the writer picks and justifies; Linux/niri-gated (`#[cfg]`), macOS/Windows behavior
unchanged; must degrade silently when the niri socket is unavailable (non-niri sessions).

S5 — (user verbatim, 2026-12-13) "El parpadeo es demasiado intenso y todavía falta que
quede el overlay en la parte superior izquierda del escritorio y siga mi cursor. Una vez
que mantengo el Super+Z empieza a parpadear y al soltarlo deja de hacerlo, pero con la
frase no pasa nada." → (a) the hold path under the X11 fallback must complete ONE round
per physical press/release: X auto-repeat pairs must never toggle listening state, and
the released round must run on the full held audio; (b) overlay anchor becomes the
TOP-LEFT of the primary output — RESOLVED (L6): fixed corner, NO cursor following.

S1 — User request verbatim: "Tambien agregar el bind de SUPER+Z para utilizar el asistente de
Nova." The user then chose the semantics verbatim: "Toggle (presionar/presionar)" — first call
starts recording (waifu shows listening), second call stops and runs the existing voice round
(voxtype → `~/.config/nova/config.toml` → Kokoro reply). The recording cap
(`NOVA_VOICE_MAX_SECONDS`) keeps auto-stopping a forgotten toggle, and the auto-stop must still
run the round (existing `Timeout` semantics).

S2 — `nova --talk` forwards a toggle to the running instance through the existing instance
socket (`crates/app/src/instance.rs`, `OpenRequest`). No instance running → Nova launches with
its normal behavior (do not require the toggle to survive a cold start; say nothing on stdout,
exit 0). A toggle arriving while a round is mid-flight (transcribing / replying) is dropped,
matching today's "a voice round is still running; dropping this press".

S3 — While toggled-on but not yet recording (start failed, e.g. missing mic), the state must
return to idle and a later press can start again. The SUPER+Z portal/X11 hold path stays
unchanged for sessions where it works.

S4 — Every user-visible string ships in `crates/core/locales/` for ALL language files in the
same commit, and `node scripts/check-locales.mjs` passes. Docs that describe the voice hotkey
(README.md voice section and/or docs/features.md) mention the niri bind
`Mod+Z { spawn "nova-desktop" "--talk"; }` in the same commit.

## Tasks

T1 — CLI verb + instance-socket message + toggle semantics across `crates/app/src/main.rs`,
the CLI parser, `crates/app/src/instance*.rs`, `crates/app/src/features/voice/push_to_talk.rs`
(+ `crates/core/src/hotkey.rs` if the state machine needs a toggle mode), with unit tests
asserting the toggle transitions (idle→recording→stop→round, busy-drop, cap auto-stop, failed
start recovery) and locale updates in every `crates/core/locales/*.json`. Route: writer,
Risk: item 4 (concurrency: socket thread → hotkey state machine → round thread). Commit: 1.

T2 — Rebuild + install release binary, add the niri bind, live round-trip check with the user.
Route: parent. Commit: —

T1b — X11 auto-repeat fix: reproduce with logs (terminal launch, focus the XWayland Nova
window, hold), then repair the release/pair filter in crates/app/src/platform/hotkey/linux.rs
(the `press.time == release.time` equality and the 5 ms peek vs ~25-33 ms repeat interval),
keeping the cap timer semantics. Route: writer. Commit: 1.
T3 — Overlay fixed at the top-left corner of the primary output (crates/app/src/features/
waifu/mod.rs origin computation). Route: writer. Commit: 1.
T4 — Fullscreen-avoidance relocation per S6 (same overlay surface, AFTER T3 lands — they
collide). Needs: pure decision logic (state machine: normal → dodging → normal; target =
HDMI-A-1 while any fullscreen on focused workspace; return = pointer's output) with unit
tests in gentle-core where it fits; niri socket query (json) behind the existing config
seams; monitor/pointer mapping reusing the RandR primary-rect code. Route: writer.
Commit: 1.
T5 — Layer-shell waifu per S7 (converts the T3 top-level anchor into a layer surface:
layer=overlay, anchor top-left, interactivity none/keep-below-cursor per the example,
namespace for niri layer-rules). T4's relocation lives ON TOP of T5 (dynamic output switch
of the layer surface, or namespace-scoped niri layer-rule — writer picks with justification).
Same surface as T3/T4 → strictly sequenced: T3 → T5 → T4. Route: writer. Commit: 1.

T6 — Flip the Linux default backend to Wayland-native per S8: change
`gentle_core::display_server::linux_window` so a Wayland session defaults to Wayland unless
the opt-out env is `0`/`false`, updating its unit tests (RED first: assert the new default
against the old function) and the module doc comments in crates/app/src/platform/display.rs
+ crates/core/src/display_server.rs; add/adjust the `GENTLE_SHELL_GPUI_WAYLAND=0` opt-out
note. Route: writer. Commit: 1.

T7 — Implement S9 (per-provider `headers` in llm config + the opencode-session rule on the
direct path), with llm.rs unit tests (empty-headers differential, ordering/override, host
match, per-process stability) and the config.toml docs update. Route: writer. Commit: 1.
T8 — Parent wires the one core call the writer cannot edit (turn.rs:135 build_request, if a
parameter is added), sets any config.toml line, rebuilds release, and re-runs the live voice
tap to confirm the round replies instead of erroring. Route: parent. Commit: — (folded into
T7's commit or a follow-up on the same unit).
T7+T8 — DONE (6bba26fd): core `headers` map + per-process `x-opencode-session` on the
opencode.ai host; parent applied the three turn.rs edits (`process_session_id()` at
build_request :135, `headers: Default::default()` at the test literal :257, `None` 7th arg
:272). Full workspace green: clippy -D 0, cargo test 2671 passed / 0 failed, fmt clean,
check-locales unchanged. Final release rebuilt for the user's voice tap.

## Log

L1 — Original request verbatim (2026-12-13): "Pueds agregar el bind de SUPER+Z para utilizar el
asistente de Nova." Context: full voice pipeline was set up the same session (voxtype Vulkan
medium model, Kokoro models, api key via `~/.config/nova/api.env` + wrapper, config.toml).
L2 — Worker mxm541b7 fixed the portal identity (APP_ID `dev.nova.app` → `nova`, raw Registry
proxy, loud errors): Register + CreateSession now succeed live; BindShortcuts is unreachable on
niri (no backend). Committed separately.
L3 — User decision (assistant choice, verbatim option): "1. Toggle (presionar/presionar)".
L4 — User live-test report verbatim: see S5 quote. Suspect code: x11::run filter (linux.rs:
~307-325) — pair-drop requires same timestamp (X core repeat releases carry the ORIGINAL
press time, repeated presses carry new times) and peeks only 5 ms while typical repeat
period is 25-33 ms; symptom match: state flips per repeat, every released round gets a
millisecond WAV → "No speech" → nothing happens. Needs reproduction with logs, not assumption.
L5 — Verifier mxm6cmln returned but its structural claims were disproven (tree clean at
bf98a2ca; instance.rs present in the commit; it measured a debug binary older than the
commit). Kept: its confirmation that the gnome portal backend cannot serve niri.
L6 — User placement decision (assistant choice, verbatim): "1. Fija arriba a la izquierda
(value: fixed)" — top-left corner, no cursor following; supersedes the "siga mi cursor"
wording in S5/L4. If blinking still feels intense after T1b, tune BLINK_PERIOD_MS in a
separate unit.
L7 — User adds S6 verbatim (fullscreen → HDMI-A-1, return → pointer's monitor). Sequenced
as T4 after T3 (same files, no parallel writers).
L8 — User adds S7 verbatim: overlay desktop-level, follows across workspaces. Feasibility
verified by the parent: gpui-pre-0.3.11 has layer_shell (`examples/layer_shell.rs`) and niri
reports Nova's app_id (native Wayland). New unit T5 (layer-shell conversion) sequenced
T3 → T5 → T4; S6's relocation applies to the layer surface. Bonus known from L8 research:
layer-shell also finally answers the "no se ve sobre el escritorio" complaint.
L9 — T1b (165f41c0) root cause with measured evidence: the live flicker/dead-round was NOT
the X11 filter — niri keybinds AUTO-REPEAT by default, so holding Super+Z spawned
`nova-desktop --talk` every ~40 ms (600 ms delay, 25/s) → Start/Stop flapping ("parpadeo
intenso") and ~40 ms recordings ("no pasa nada con la frase"). Parent fixed the session
bind (`Mod+Z repeat=false`, reloaded). Consequence: while niri owns the key, the X11/portal
hold path cannot see it in this session — tap/tap toggle IS the niri UX. The X11 filter was
still hardened (pure 100 ms seam, timestamp-agnostic, 6 tests) for sessions where it does
carry the hold. Live injected holds proved untestable in isolation (grab needs focus);
round-trip belongs to T2 with the user.
L10 — T5 (a470d1ac) live findings: layer-shell works and the waifu persists across
workspaces (niri layers entry byte-identical through a real workspace change; character
kept rendering incl. blink frames; clicks pass through; close-main-window still quits the
app). BUT Nova's default window backend is X11/XWayland (platform/display.rs prefers X11
so WebKitGTK browser children embed), where layer-shell silently degrades — so the desktop
overlay materialized only under `GENTLE_SHELL_GPUI_WAYLAND=1`, with a loud fallback log
naming it in default mode.
L11 — User decision (assistant choice, verbatim): "2. Wayland como default del fork" → S8/T6.
The browser-vs-overlay trade-off becomes the fork default; `GENTLE_SHELL_GPUI_WAYLAND=0` is
the documented opt-out. T6 is pure-resolver + tests; the browser embedding itself is NOT
touched (it degrades as it already does under `GENTLE_SHELL_GPUI_WAYLAND=1`), so no new
browser code — just the default flip + docs.
L12 — T6 committed (spot 3/3 display_server; live: default launch shows nova-waifu in
`niri msg layers` with NO fallback log; `=0` restores floating fallback + loud log). Two
text debts the T6 writer flagged outside its surfaces, folded into T4: (1) the waifu
fallback hint still says "set GENTLE_SHELL_GPUI_WAYLAND=1 for the desktop overlay" —
reaching it now means the opt-out was set, so the honest advice is unset/`=1` semantics;
(2) crates/app/src/features/browser/linux.rs gives the stale "why Wayland" explanation
(X11-default era). Side effect noted: during T6 live runs the user's focused Firefox
window disappeared; unconfirmed causation, logged for honesty.
L13 — T4 (29af158a core machine + 18dda6e9 app wiring; spot 20/20 gentle-core waifu) done
with four LIVE proofs: dodge to HDMI-A-1 at t≈2.3s behind own foot --fullscreen; return to
the pointer's output ~2.7s after close; 0.6s fullscreen flapping → zero moves; Part-0
opt-out log reworded. Live-detected IPC bug (dropped inner "Ok" variant key) fixed and
re-verified. Key facts: niri 26.04 IPC has NO fullscreen field → geometry rule (tile ==
output logical size, zero offset; false-positive only with gaps=0+borders off); pointer
output via XWayland QueryPointer (niri reports keyboard focus only); moves recreate the
layer surface (SURFACES set replaces WINDOW OnceLock; same view entity remounted).
DISCLOSED SIDE EFFECT: the quit-path probe sent close requests to ALL dev.gentle-shell.gpui
windows including the user's Gentle Shell (it did not close; writer acknowledged the missing
pid filter). Pending: final release build → parent live spot-check (dodge+toggle) → user
test (T2) → close feature.
L16 — FEATURE CLOSED: user confirmed live: "Funciona el voice" (tap/tap round answers with
Kokoro voice). All S1-S9 verified by tests + live runs; the fullscreen-dodge remains proven
by T4 writer's four live runs (parent re-runs inconclusive on CLI slips, L14). Follow-ups
moved to odd/tasks/assistant-tools-and-voice.md (voice quality → ElevenLabs; knowledge →
tools).
L15 — User report verbatim: "Al hablar en la interfaz me dice error 400 de que hubo un
problema entre el mensaje y el proveedor de opencode." Diagnosis by parent with LIVE curl
against the provider (key never printed): POST /chat/completions WITHOUT
`x-opencode-session` → 400 {"type":"error","error":{"type":"MissingSessionID",...}};
WITH the header → 200 and mimo answered. Pi adds the header for agent tabs
(pi-ai opencode-headers.js, from options.sessionId) but Nova's direct llm.rs path sends
none, and RawProvider has no way to set headers (deny_unknown_fields). Fix unit T7:
optional `headers = { "Name" = "value" }` map per provider in gentle_core::llm config +
attach on the request; parent then sets it in ~/.config/nova/config.toml.
L14 — Parent live spot-check (final release binary): DEFAULT launch shows nova-waifu as
Overlay layer with NO env var; full toggle chain works end-to-end (`nova --talk` x2 →
instance socket → record → voxtype → `voice round notice no_speech` for silence — exactly
right); the portal now fails with the loud new message; isolated instances shut down clean.
Parent's OWN dodge re-runs failed twice on CLI slips (`--window-title`, and niri 26.04 uses
`toggle-windowed-fullscreen`), so the parent does NOT personally confirm the move; T4
writer's four live proofs stand as the evidence, and the user's game test is the final
word. New fact: RandR primary on this machine is HDMI-A-1 (1080x1920 portrait) — the
surface correctly anchors there by default; dodge-target == primary here means the visible
motion is the RETURN-to-pointer direction (and dodge-from-DP-1 when the user works on DP-1).
