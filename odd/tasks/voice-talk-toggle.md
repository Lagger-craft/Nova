# Voice talk toggle

Nova's push-to-talk cannot receive key-release events under niri: the session has no
GlobalShortcuts portal backend (only xdg-desktop-portal-gnome implements it, and it needs
gnome-shell) and the X11 grab fallback only sees keys while an XWayland window is focused.
The portal identity itself was fixed in the previous unit (app id `nova`, live RED/GREEN
proven). Decision: add a toggle-style trigger Nova accepts over its instance socket, so niri
can bind one key press per call.

## Specs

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

## Log

L1 — Original request verbatim (2026-12-13): "Pueds agregar el bind de SUPER+Z para utilizar el
asistente de Nova." Context: full voice pipeline was set up the same session (voxtype Vulkan
medium model, Kokoro models, api key via `~/.config/nova/api.env` + wrapper, config.toml).
L2 — Worker mxm541b7 fixed the portal identity (APP_ID `dev.nova.app` → `nova`, raw Registry
proxy, loud errors): Register + CreateSession now succeed live; BindShortcuts is unreachable on
niri (no backend). Committed separately.
L3 — User decision (assistant choice, verbatim option): "1. Toggle (presionar/presionar)".
