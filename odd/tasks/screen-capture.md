# Screen capture on demand (Wayland + monitor DP-1)

Nova's screen sharing is a dead UI toggle and the agent's screenshot tool is
X11-only; on the user's Hyprland/Wayland session neither works. Make capture
work on Wayland with explicit monitor selection, strictly on demand (no
stream, token-efficient).

## Specs

- S1 — "la transmision de pantalla no funcioan cosa que falta implementar y mejorar para que no sea un malgasto de tokens" → on a Wayland (Hyprland) session the `screen` tool's `screenshot` op returns a real PNG of the screen; there is no continuous frame stream anywhere in the tree (on demand only: one image per request).
- S2 — "hay que hacer que pueda tomar una screnshot al monitor DP-1 para que me pueda ayudar" → `screenshot` accepts an explicit monitor/output name (e.g. `DP-1`) and captures only that monitor at its native size (DP-1 = LG ULTRAWIDE 2560×1080); without a name, behavior stays as today (X11 root / whole desktop). Verified on this machine: `grim -o DP-1 /tmp/x.png` succeeds; monitors are DP-1, DP-2, HDMI-A-1.
- S3 — "Captura bajo demanda" (user's chosen option, verbatim: "Arreglar la tool screenshot para Wayland con selección de monitor (grim -o DP-1) y que el botón Share adjunte capturas al chat cuando lo actives. Sin stream: el agente pide screenshot cuando lo necesita = mínimo en tokens.") → the "Share screen" button (currently a dead bool toggle at `character_main.rs:226-274`) takes ONE capture of the primary monitor (on this machine DP-1; a `screenOutput` key in `settings.json` overrides) and attaches it to the conversation input as an image ready to send with the next message; the sensitive-data banner stays; nothing repeats until clicked again.
- S4 — X11 sessions keep the existing x11rb path unchanged; Wayland uses `grim` (present at `/usr/bin/grim`); if grim is missing on Wayland, fail with a clear error naming the tool to install.
- S5 — every new user-facing string ships in `crates/core/locales/en.json` AND `es.json` (neutral Spanish, tú, no voseo); `node scripts/check-locales.mjs` passes.

## Tasks

| ID | S# | route | commit |
| --- | --- | --- | --- |
| T1 | S1,S2,S4 | worker | d2269e41 |
| T2 | S1,S3 | worker | d2269e41 |
| T3 | S5 | worker | d2269e41 |
| T4 | S1-S5 | parent (fmt/clippy/test/check-locales + live Hyprland test) | d2269e41 |

- T1 — Core + tool path: optional `output` field on `Op::Screenshot` and its parser (`crates/core/src/screen.rs`), Wayland grim capture + monitor listing via `hyprctl` in `crates/app/src/features/screen/linux.rs`, dispatch in `screen/cli.rs`, and the `screenshot` op schema/param in `screen/gentle-screen.ts`. X11 path unchanged.
- T2 — Share button: replace the dead toggle in `crates/app/src/features/session/view/character_main.rs` with capture-primary-monitor → attach image to the composer (follow the existing attachment path in the session feature); read `screenOutput` from `settings.json` (`themes::read_key`), default = first `hyprctl monitors -j` output; banner kept.
- T3 — Locales en+es for T2's strings; run `node scripts/check-locales.mjs`.
- T4 — `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test`, `node scripts/check-locales.mjs`; then live test on Hyprland: tool screenshot (whole + `-o DP-1`), Share button attaches one image, no stream.

## Log

- L1 (user, verbatim): "Solo que la transmision de pantalla no funcioan cosa que falta implementar y mejorar para que no sea un malgasto de tokens, ademas hay que hacer que pueda tomar una screnshot al monitor DP-1 para que me pueda ayudar."
- L2 (user choice, verbatim): "Captura bajo demanda" — option text quoted in S3.
- L3 (evidence, explorer): the share button is a local bool with no consumer (`character_main.rs:32-40,226-274`); the `screen` tool is one-shot only and X11-only (`screen/linux.rs:29-34,106-118`; tool schema `gentle-screen.ts:12,35-38`); no monitor field exists anywhere (`core/screen.rs:36-48`); no grim/PipeWire/portal capture in `crates/`; machine is Hyprland/Wayland with grim+slurp+hyprctl installed and 3 monitors (DP-1 LG 2560×1080, DP-2, HDMI-A-1); `grim -o DP-1` verified working 2026-12-22.
- L4 (decision): capture under demanda, never a stream (token cost was the user's explicit concern).
- L5 (user, verbatim): "las screenshots tengo que hacerlo manual por mensaje" → field-used and accepted: one capture per explicit Share click IS the token-efficient design (L4) — no auto-capture added. Known gap parked for later: the Share button lives only in `CharacterMainView` (empty state, `character_main.rs:392`); an active session has no Share control, so mid-conversation captures rely on OS screenshot + paste. Future options (not scheduled): Share inside the session composer/island, a global hotkey, or an explicit per-message auto-capture mode (costs one image per message).

- L6 (evidence): shipped as commit `d2269e41` (feat(screen): wayland screenshot with monitor selection and share-to-first-message); all four tasks complete — fmt/clippy/test/check-locales green and field-verified by the user (L5).
- L7 (user, verbatim): "Todavia falta mejorar la tool de la screen-capture para que lo haga al pedirselo verbalmente" → root cause (task evidence): the `screen` tool WAS defined in the agent's session (45 tools, transcript verified) but its description led with "launch and drive apps", burying the screenshot op — the model claimed it lacked the capability without auditing its tool list. Fix: description now leads with the screenshot-on-request trigger (spoken or typed), shows `screenshot {}` / `{output}` / `{window}` forms first, notes the X11/XWayland window caveat on Wayland, and `screenshot` is first in the OPS enum. Ships in the same commit as this entry; requires a release rebuild (the .ts is embedded via include_str!) and an app restart to reinstall the extension.
