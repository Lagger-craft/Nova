# Container browser profile for agent pages

The user's pages opened in their everyday Helium session. They want a
dedicated, clean browser (a container) that belongs to Nova and never touches
their everyday browser tabs. Strategy: inline; test runner: `cargo fmt`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test`.

## Specs

S1: "En helium se abrio en el navegador directamente en vez de abrirse un navegador nuevo (limpio) para que este solo para el personaje de nova" — agent pages open in a dedicated clean browser profile, apart from the user's default browser.

## Tasks

T1 (S1) — route: inline — commit: pending — `WebBrowser.container` (Chromium-family `--user-data-dir` container, Linux/Windows; macOS `open -a` cannot forward arguments, documented); `launch` gains `profile: Option<&Path>`; Helium added to the catalog (normal + "Helium (Nova profile)" container entry); `platform/browsers.rs` computes the profile dir (`XDG_DATA_HOME` or `dirs::data_dir` → `nova/browser-profile`); RED test `container_launch_starts_its_own_profile` (E0061 x8 → GREEN); full suite 48 binaries green; clippy green; locales check green (no new literals); architecture.md catalog row updated.

## Log

L1: "En helium se abrio en el navegador directamente en vez de abrirse un navegador nuevo (limpio) para que este solo para el personaje de nova" (after confirming with the user that the complaint is links opening in their everyday browser session, not the in-app card).
L2: Commit `00c80ff7` on `chain/19-screen-desc-fix-docs`. After the release rebuild lands, the user's `settings.json` gets `agentPages: "browser"` + `externalBrowser: "helium-nova"`; first run creates `~/.local/share/nova/browser-profile`.
