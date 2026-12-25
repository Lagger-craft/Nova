# Waifu background menu

Right-click on the in-window character opens a menu to choose the background, applied
hot, and the chosen wallpaper shows behind the embedded Live2D pet.

## Specs

S1: "Puedes agregar la opcion de darle click derecho a la ventana donde se muestra una opcion para escoger el background. En el mismo lado donde esta la waifu una vez se abra Nova."

S2: "Debe de permitirme cambiar el background en caliente."

S3: "Ya que en en el editor [Image#2] Si se ve el wallpaper. El avatar en el editor es otro pero el fondo se aplica correctamente." — in Nova the chosen wallpaper must be visible behind the avatar, not only in the studio editor.

S4: Route chosen by the user when offered three: "Solo Nova (IPC + inyección)" — Nova injects the wallpaper into the studio pet page and the right-click reaches Nova over an IPC message. **Superseded in part by L7**: the user clarified the real target is the pet page opened in a browser (Chrome, `127.0.0.1:5173`), so the sibling repo `~/Projects/langcore-live2d-studio` **is** modified for the browser page; the Nova-embedded route (T1-T7) stays as delivered.

S6: "El wallpaper que debe de cambiarse es de la waifu que sale en chrome la que esta en el puerto 51:73" — right-click on the pet page in a plain browser opens a context menu with the studio background presets (studio, dark, transparent, chroma), the gallery wallpapers and "Elegir imagen de fondo…"; choosing one applies the wallpaper hot, behind the character, without reloading.

S7 (from the two decisions in L7): the choice persists in `localStorage` and survives reloads (same origin `127.0.0.1:5173`); a custom image is downscaled before storing so it fits the storage quota. Unchanged surfaces: the Electron pet window keeps its native menu and its transparent overlay background, and Nova's embedded page keeps Nova's own menu (the page must not open its own menu while Nova's injected script is present).

S5 (from S2, no restart): the choice goes through `customBackground` in `<data>/nova/settings.json` (`shared/backdrop/custom.rs`), the same setting the rest of the window already uses, and it is pushed to the running page without restarting Nova.

## Design decisions (verified, with evidence)

- The avatar shown is the studio `?mode=pet` page inside a native `WebSurface`
  (`crates/app/src/features/waifu/mod.rs:981-997`), chosen by `source_now()`
  (`waifu/native.rs:76-92`): with the studio installed and its bridge on 127.0.0.1:5173
  the source resolves to `Studio`. The page is deliberately transparent
  (`langcore-live2d-studio/src/index.css:443-449`, `PetApp.tsx:66-74`) and Nova paints an
  opaque `page_background()` (alpha 255) under it (`browser/mod.rs:343-347`), so no
  wallpaper can show behind it today.
- The page owns the pointer: a GPUI right-click never fires over a `WebSurface`
  (`browser/mod.rs:259-261`). The only route is a `contextmenu` listener in an injected
  script posting to `window.ipc`. wry defines `window.ipc` only when an ipc handler is set
  (wry-0.57.2 `src/webkitgtk/mod.rs:351-352`), and Nova installs that handler in
  `browser/mod.rs:203-220` `relay()`.
- The menu must be owned by `Workspace`, not by `CharacterMainView`:
  `workspace/view.rs:1040-1057` `render_body(&self, …)` calls
  `cx.new(CharacterMainView::new)` on every frame (gpui-pre `app/context.rs:758` creates the
  entity immediately), so view-local state cannot persist. `Workspace` already owns the
  pattern: `open_owned_menu` (`workspace/menu.rs:62-101`), rendered by
  `render_context_menu` (`menu.rs:612-624`), and it dismisses through `DismissEvent`.
- While the menu is open the web view must step aside: `open_owned_menu` already calls
  `browser::popover_open(key, true, …)`; `Workspace::covered()` reads `popovers_open`
  (`workspace/render.rs:70-82`) and `sync_web_views` conceals the character surface
  (`workspace/stages.rs:775-779`). Nothing extra is needed for that.
- Live apply: `custom::set_custom(Some(custom), true, cx)` persists and calls
  `cx.refresh_windows()` (`shared/backdrop/custom.rs:210-279`), so every window repaints.
- Wallpaper bytes reach the page as a `data:` URL: `shared/backdrop/model.rs:344-355`
  `file_image` already caps at `MAX_IMAGE` (25 MiB) and `base64` is a regular dependency of
  `crates/app` (`crates/app/Cargo.toml:15`). `custom::picture(path)` (`custom.rs:174`) is
  the loader to reuse; `image.bytes` holds the file bytes.
- Strings: one new key, added to **both** `crates/core/locales/en.json` and `es.json` in the
  same change (`AGENTS.md`); the file dialog reuses
  `settings.appearance.theme.background_prompt_image` ("Choose a background image" /
  "Elige una imagen de fondo"). Spanish uses neutral Spanish, tú, no voseo.

## Tasks

T1 (S1, S4) — route: worker — commit: pending
Page → Nova IPC for the character surface. Extend `browser::Relays`
(`browser/mod.rs:118-125`) with an optional message sender, install **one** ipc handler in
`relay()` when any relay is present (keep `ESCAPE_SCRIPT` only when `escapes` is present, so
Esc and `target="_blank"` behaviour for existing cards is byte-identical), dispatch by body.
Add `WebSurface::relay_messages` and pass it in `build()` (`browser/surface.rs:356-367`),
plus store the last placed bounds in `place()` (`surface.rs:316-326`) behind a getter so the
menu can be anchored at the pointer. In `waifu/native.rs:apply_source` build the surface with
an init script that (a) defines `window.__novaSetWallpaper(urlOrNull)` which sets or removes
an `!important` `background` on `document.documentElement`, (b) posts
`nova:character:menu:<clientX>,<clientY>` on `contextmenu` after `preventDefault()`, and
(c) posts `nova:character:ready` once the DOM is ready; relay those messages to a consumer
task that parses them into a `waifu::CharacterRequests` global (`ready: bool`,
`menu: Option<Point<Pixels>>`) and calls `cx.refresh_windows()`. Parsing is a pure function
with a unit test (unknown bodies ignored, coordinates parsed as f32).

T2 (S1) — route: worker — commit: pending
Menu on `Workspace`. In `Workspace::render` (`workspace/render.rs:218`), before the tree is
built, take `waifu::CharacterRequests::menu` and call the existing
`self.open_owned_menu("character-background-menu", position, build, window, cx)` with one
item: `PopupMenuItem::new(language::text(cx, "session.character.background_pick"))` with an
image icon, whose `on_click` updates a `WeakEntity<Workspace>` (pattern:
`workspace/menu.rs:130-140`) to run the picker of T3. Dismissal is already handled by
`open_owned_menu`'s `DismissEvent` subscription.

T3 (S2) — route: worker — commit: pending
Picker and hot apply, from `Workspace`. `cx.prompt_for_paths(PathPromptOptions { files: true,
directories: false, multiple: false, prompt: Some(language::text(cx,
"settings.appearance.theme.background_prompt_image")) })` awaited in `cx.spawn` (pattern:
`settings/theme.rs:985-1006`). Accept an image only: `custom::is_media(&path) &&
!crate::platform::video::is_video(&path)`; any other file is ignored (the dialog already
asks for an image). Build the value keeping the options of the background it replaces
(the `with_file` shape, `settings/theme.rs:287-295`) and apply with
`custom::set_custom(Some(next), true, cx)`.

T4 (S3) — route: worker — commit: pending
Show it behind the pet. Keep two `Workspace` fields (`character_page_ready: bool`,
`character_wallpaper: Option<Option<PathBuf>>`) and, in `Workspace::render`, when the page
is ready and the current `custom::custom(cx)` picture path differs from what was last
pushed, `evaluate` `window.__novaSetWallpaper(<data url>)` (or `null` when there is no
background) on the surface returned by a new `waifu::character_surface(cx)` accessor; mark
pushed only when `WebSurface::evaluate_with` reports a live view. `ready` clears
`character_wallpaper` so a page reload repaints.

T5 (S1) — route: worker — commit: pending
Add `session.character.background_pick` to `crates/core/locales/en.json` ("Choose
background…") and `crates/core/locales/es.json` ("Elegir fondo…"), then run
`node scripts/check-locales.mjs`.

T6 — route: parent — commit: pending
`cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test`,
plus `node scripts/check-locales.mjs`.

T7 (S2, perf) — route: worker — commit: own commit (ADR 0003)
`render_body` builds a fresh `CharacterMainView` every frame, so the wallpaper image added
in the uncommitted work is read and decoded from disk on every frame and the mic highlight
never sticks. Cache the entity once on `Workspace` (field + `render_body(&mut self)`), a
behaviour-preserving fix kept in its own commit.

T8 (S6, S7) — route: parent — commit: pending (studio repo, own commit)
`src/petBackground.ts` in `~/Projects/langcore-live2d-studio`: the choice model
(`style` | `wallpaper id` | `image dataUrl`), `localStorage` read/write with validation
(stale wallpaper id, bad JSON, non-data-URL image and oversize payload degrade to no
choice), plus `tests/petBackground.test.mjs` in the repo's `node --test` style.

T9 (S6) — route: parent — commit: pending (same commit as T8)
Browser context menu: right-click on the pet stage in a plain browser (no
`window.petAPI`) opens an HTML menu at the pointer with the four studio styles, the
gallery wallpapers and "Elegir imagen de fondo…" (hidden `<input type="file">`). Keep the
Electron branch byte-identical (`window.petAPI?.showContextMenu()`), keep
`shouldSuppressPetContextMenu` and the click-through gate, drop the pixel-opacity gate
only in the browser branch (the browser window is not click-through), and skip the page's
own menu when Nova's injected script is present (`window.__novaSetWallpaper`), so Nova's
IPC menu stays the only one.

T10 (S6, S7) — route: parent — commit: pending (same commit)
Paint the chosen background behind the canvas in browser mode only (Electron keeps the
transparent overlay, Nova keeps its own painted wallpaper); a custom image is downscaled
before it is stored. Hot apply on selection, no reload.

T11 — route: parent — commit: pending
Checks in the studio: `pnpm exec tsc --noEmit`, `pnpm test`, `pnpm build`; new strings go
through `src/i18n/translations.tsx` without disturbing its uncommitted changes if that
forces a split. Interactive GUI run (right-click → menu → wallpaper visible) stays a
gap unless the user performs it.

## Log

L1: "Lo otro que queda por ver es esto: [Image#1] Que es sobre el fondo. Ya que en en el editor [Image#2] Si se ve el wallpaper. El avatar en el editor es otro pero el fondo se aplica correctamente."

L2: "Puedes agregar la opcion de darle click derecho a la ventana donde se muestra una opcion para escoger el background. En el mismo lado donde esta la waifu una vez se abra Nova. Debe de permitirme cambiar el background en caliente."

L3: Route decision — asked "¿Por dónde resuelvo el fondo + click derecho sobre la waifu?", the user chose "Solo Nova (IPC + inyección)" over "Tocar el studio (2 repos)" and "Híbrido (los dos)".

L4: Context — the avatar is the studio pet page (bridge listening on 127.0.0.1:5173, no
`live2dNativeCharacter` key in `<data>/nova/settings.json`); `~/.local/share/nova/settings.json`
holds no `customBackground` yet, so the pane falls back to `ui::panel()`
(`character_main.rs:86-98`). Uncommitted work already in the tree adds the pane wallpaper
(`character_main.rs`, `shared/backdrop/custom.rs`).

L5: Slice boundaries, all on `nova-native-rebuild`, gate green after each (fmt, clippy
`--all-targets -D warnings`, `cargo test -p nova`, `check-locales`):
- `230006af` feat(waifu): show the custom background in the character pane — T1's dependency
  (`custom::picture`) plus the pane wallpaper.
- `bb34efa4` feat(waifu): choose the background from a right-click on the character — T1-T5
  (IPC relay, injected script, menu, picker, wallpaper push, both catalogs).
- `56cfe5b4` fix(waifu): build the character pane once instead of every frame — T7.
Unrelated work in progress was left uncommitted on purpose: `README.md`, `docs/features.md`,
`crates/app/src/features/voice/turn.rs`, `crates/core/src/assistant/music.rs`,
`crates/core/src/assistant/tests.rs`.

L6: Verification and review evidence.
- Independent verifier (clean clone of `56cfe5b4`): S1, S2, S3, S5 PASS; S4 PASS for this
  work (the sibling studio repo was only read — its dirty files are pre-existing WIP from
  2026-12-20, untouched here); claims 1-4 PASS; `fmt`, `clippy --all-targets`,
  `cargo test -p nova` and `check-locales` all exit 0; the injected `CHARACTER_SCRIPT` was
  probed in a Node VM (`SCRIPT_PROBE_OK`, `preventDefault` fired, background set/removed).
  Gap recorded: no interactive GUI run of right-click → picker → visible wallpaper.
- Native review: assess high (agent escalation, item 3, shared `browser::Relays`/`relay()`),
  lineage `review-f1d8e72d96f5c315`, lenses risk/resilience/reliability, tier medium,
  correction budget 200. Three reviewers approved on the last admitted event; four
  advisory findings, all informational, none blocking: R3-001, R3-002 (reliability),
  R4-001, R4-002 (resilience). `acknowledge-approved` burned the authority; delivery stays
  with ordinary repository policy (nothing pushed).

L7: User correction, verbatim: "Entonces me equivoque al decirte. La waifu del overlay que se gana en el monitor no me refiera a esa. El wallpaper que debe de cambiarse es de la waifu que sale en chrome la que esta en el puerto 51:73". Two decisions asked afterwards: menu content = "Presets + imagen de disco" (studio, oscuro, transparente, croma, galería + "Elegir imagen…"); persistence = "Sí, en localStorage". Authorization to write the sibling repo given in the ask: "Sí, tocar el studio". Root cause found in the studio (`src/PetApp.tsx:1088-1103`): `handleStageContextMenu` calls `preventDefault()` unconditionally and then `window.petAPI?.showContextMenu()`, a no-op in a browser, so right-click shows nothing at all; `bg=cozy` in the URL is ignored (`PetApp.tsx:95` reads only `character`) and the pet background is hardcoded transparent (`PetApp.tsx:71`). Baseline before touching anything: studio `tsc --noEmit` exit 0, `pnpm test` 483 pass / 0 fail; the studio tree carries pre-existing uncommitted WIP (`src/App.tsx`, `src/components/{OptionMenu,StudioTools,TopToolbar}.tsx`, `src/i18n/translations.tsx`, untracked `src/wallpapers/`, `tests/wallpaperStore.test.mjs`, `public/characters/shuangxian/`) that must stay uncommitted and untouched.

L8: Studio-side delivery, branch `feat/pet-background-menu` in
`~/Projects/langcore-live2d-studio` (the user chose "Rama nueva, con la galería" over main
and over committing nothing): `d5bf737` feat(wallpapers): built-in wallpaper gallery for the
stage selector (their untracked `src/wallpapers/` + `tests/wallpaperStore.test.mjs`, which
my code depends on) and `43dd22d` feat(pet): right-click menu to choose the background in a
browser (`src/petBackground.ts`, `src/components/PetBackgroundMenu.tsx`, `src/PetApp.tsx`,
`tests/petBackground.test.mjs`). Their other WIP (`App.tsx`, `OptionMenu.tsx`,
`StudioTools.tsx`, `TopToolbar.tsx`, `translations.tsx`, `public/characters/shuangxian/`)
stays uncommitted. Checks observed green after the last edit: studio `tsc --noEmit` exit 0,
`pnpm test` 496 pass / 0 fail / 2 skipped (13 new), `pnpm build` exit 0, and the Vite dev
server on 127.0.0.1:5173 already serves the new modules (HMR). The committed tree was
re-checked detached in a temp worktree without their WIP: `tsc --noEmit` exit 0, `node --test`
496 pass. An independent `gentle-ai-verify` launch was refused (no `Risk: item N` declaration
in the task; the tool ordered inline verification instead of a relaunch), so verification ran
inline: `git diff 111835d3..43dd22d --stat` touches only the 8 expected files, the Electron
branch of `handleStageContextMenu` is unchanged (the browser branch returns before the
opacity gate and `window.petAPI?.showContextMenu()`), and the Nova guard name matches
`native.rs:79` (`window.__novaSetWallpaper`) whose listener still receives the bubbled event
after the page's `preventDefault()`. Still an open gap: no interactive right-click run in
Chrome (only the human can perform it).

L9: Delivery. The user asked to commit, push and take everything to main plus update the
README if needed; asked what to ship, they chose "Todo, shuangxian incluido". Commits:
`190777d` wallpaper gallery wired into the editor dropdowns, `98f7afa` the Shuangxian pack,
`04f6c78` the background bullet added to `README.md` (zh) and `README.en.md` (en). Push to
`origin` (Misakago/langcore-live2d-studio) failed 403 — the authenticated account
`Lagger-craft` has `push: false` there and had no fork — so the user chose "Crear mi fork y
pushear": fork created at `Lagger-craft/langcore-live2d-studio`, remote `fork` added. The
fork's main was `f1aeecf`, 57 commits ahead of the stale local base `111835d`, so the five
commits were rebased onto `origin/main` (backup branch `backup/pre-rebase-04f6c78` kept);
three conflicts resolved: `src/PetApp.tsx` (dropped `lerp`, which upstream moved to
`src/hooks/renderLoopCore.ts`; kept upstream's `contextRestoreTick` beside the new background
state) and `src/App.tsx` (kept upstream's `LazyStudioTools` Suspense wrapper and added the
`selectedWallpaperId`/`onSelectWallpaper` props). `pnpm install` (banana-live2d-player 0.16),
then `tsc --noEmit` exit 0, `node --test` 720 pass / 0 fail / 2 skipped (722 tests),
`pnpm build` exit 0; pushed `main` to the fork at `9576013` (verified with `ls-remote`). No
PR opened — not requested. Open follow-ups: the old dev server on port 5173 should be
restarted (upstream now documents 5179), and `public/characters/CREDITS.md` has no entry for
Shuangxian (`pack.json` says license "Showcase only", author 流年/@zhangsan-feng).
