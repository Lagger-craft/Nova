---
name: nova-startup
description: "Trigger: abrir Nova, arranque de Nova, startup de Nova, verificar que Nova abre bien, qué debe funcionar al abrir el programa de Nova. Defines the launch contract every Nova start must satisfy and how to verify it."
license: Apache-2.0
metadata:
  author: gentleman-programming
  version: "1.0"
---

## Activation Contract

Use when changing or verifying anything that runs at Nova's launch: `Workspace::new`, `show_launch`, `render_body`, `activate`, the Welcome/Onboarding/Explorer gates, or the launch settings. Do not use for work inside an already-open window.

## Hard Rules

- A plain launch (no `folder`, `prompt` or `url` on the command line) with `characterOpenOnStart` absent or `true` (the default) shows the **character page** first, even when tabs are restored.
- Restored tabs stay in the tab bar; choosing one clears `character_home` and shows that tab's conversation. Nothing else clears it.
- `characterOpenOnStart: false` in `<app data dir>/settings.json` restores the previous behavior: the last active tab shows at launch.
- First run (`onboarding.done != true`) shows Welcome; a launch with no workspace and no folder opens the Explorer; a CLI request (`nova FOLDER`, `-p "…"`, a page URL) wins over the character home.
- With zero tabs the body is the character page, never a blank frame.

## Decision Gates

| Situation | Action |
| --- | --- |
| Diff touches `render_body`, `activate` or `Workspace::new` | Re-run both launch scenarios below |
| Only the settings row or locales changed | `node scripts/check-locales.mjs` plus the focused tests |
| A restored tab vanishes at launch | Check the saved `workspaces.json` uses `"leaf"` (snake_case `PaneTree`) before blaming restore code |

## Execution Steps

1. `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test`.
2. Isolated launch, never the user's instance: `GENTLE_SHELL_GPUI_DATA_DIR=<fresh dir>` with a `settings.json` of `{"onboarding":{"done":true},"live2dOpenWindowOnStart":false}` and a `workspaces.json` holding one workspace with a `"leaf"` tab; screenshot with `grim`, then kill **the nova pid itself** (a wrapping `&&` list backgrounds a subshell — `$!` is not nova).
3. Verify the character page draws with the tab chip visible in the tab bar.
4. Repeat with `"characterOpenOnStart":false` and verify the tab's conversation shows instead.
5. Kill orphaned `nova-server` children and delete the fixture dirs before finishing.

## Output Contract

Report: files changed, commands with exit codes, which launch scenario showed which body, leftover processes or files cleaned up, and unresolved ambiguities.

## References

- `odd/tasks/character-page-on-launch.md` — specs and log of the launch-home feature.
- `docs/features.md` — "Character page at launch".
