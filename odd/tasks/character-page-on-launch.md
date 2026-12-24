# Character page on launch

Nova opens the character page directly at launch behind a Settings toggle that is
enabled by default, and once that works a skill records what must work on every
start of the program.

## Specs

- S1 — L1, verbatim: «Pueds ver porque al abrir nova no se abrio direcetamente la pagina con el personaje?»
- S2 — L2, verbatim as delivered (harness-truncated): «Si porfa implementalo y un vez funcione correctamente hay que crear una skill de lo que debe de func…»
- S3 — Design decision chosen by the user (option label verbatim: "Ajuste activado"), whose option description verbatim is: «Mismo comportamiento, pero con un interruptor en Settings (activado por defecto) para apagarlo cuando quieras.» — "mismo comportamiento" refers to the option it extends, verbatim: «Al arrancar se muestra la página del personaje aunque haya pestañas restauradas; los tabs quedan en la sidebar y al elegir uno volvés a la conversación.»
- S4 — The skill is created only «un vez funcione correctamente» (the user's condition in L2): it documents what must work sí o sí al abrir el programa de Nova.

## Tasks

- T1 · S1 · explore (gentle-ai-explore) · — · trace startup screen, entry points, prior specs, settings plumbing
- T2 · S3 · inline · 6f53a246 · Settings toggle (default on) + launch shows the character page; tabs stay in the sidebar
- T3 · S3 · inline · 6f53a246 · parse/encode tests plus `choosing_a_tab_leaves_the_launch_home` (RED then GREEN)
- T4 · S3 · inline · 6f53a246 · `cargo fmt`, `clippy -D warnings`, `cargo test`, locale check — all exit 0
- T5 · S4 · inline · e6f49213 · create the Nova startup skill after the feature is verified working

## Log

- L1 · «Pueds ver porque al abrir nova no se abrio direcetamente la pagina con el personaje?» · investigation result: `CharacterMainView` is not a launch destination; it renders only when `tab()` is None (`crates/app/src/features/workspace/view.rs:1066-1084`), while `show_launch` (`features/workspace/spaces.rs:46-84`) restores the last active tab or opens Welcome/Explorer.
- L2 · «Si porfa implementalo y un vez funcione correctamente hay que crear una skill de lo que debe de func…» · authorizes the implementation plus the follow-up skill.
- L3 · user choice (ask_user_choice): "Ajuste activado" — Settings toggle, enabled by default, to open the character page at launch.
- L4 · evidence · implementation: `character_home` set after `show_launch` for a plain start when `waifu::character_open_on_start()` (default on) reads `characterOpenOnStart`; cleared in `activate`; honored by the `render_body` guard; toggle row in Configuration › Appearance › Visual effects with en/es locale keys. Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test` all exit 0, `node scripts/check-locales.mjs` green. Isolated-launch verification (single instance, `GENTLE_SHELL_GPUI_DATA_DIR`): scenario A (default) shows the character page **with** the restored "tmp" tab chip in the tab bar; scenario B (`characterOpenOnStart:false`) shows that tab's conversation instead. Screenshots: `/tmp/nova-a4/shot.png`, `/tmp/nova-b4/shot.png`. Gotcha found: a fixture tab must use `"leaf"` (snake_case `PaneTree`), else the restore drops it and the character page appears through the old zero-tab path.
- L5 · commits: `6f53a246` feat(workspace) — toggle, launch home, tests, locales, docs; `e6f49213` docs(skill) — `.pi/skills/nova-startup/SKILL.md` (the `.agents/` location is gitignored). Foreign uncommitted work in the tree (screen share, `nova-server` setsid) was left untouched.
