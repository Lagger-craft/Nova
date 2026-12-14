# Assistant tools and better voice

The SUPER+Z assistant (see odd/tasks/voice-talk-toggle.md) answers only from the model's
memory. The user wants it usable around the house: know the time, the weather and things
happening now, and to stop sounding robotic.

## Specs

S5 — (user verbatim, 2026-12-13) "Tambien que por defecto el volumen de la musica sea de 55%
de volumen" + playlist change request ("cambia la playlist a esta: ...list=RD6JpUu7ttpdI&
start_radio=1 ... Pasa a... antes solo una cancion"). Two obligations: (a) a freshly spawned
music mpv starts at 55% (env `NOVA_MUSIC_VOLUME`, default 55, clamped 0-130, applied as
`--volume=` in player_argv; the music_volume tool keeps overriding it at runtime); (b) the
RD-radio playlist must ACTUALLY queue as a playlist: mpv's ytdl hook needs
`--ytdl-raw-options=yes-playlist=` for start_radio URLs — live-verify playlist-count > 1 and
that music_next advances through entries.

S4 — (user verbatim, 2026-12-13) "Falta configurar para que pueda manipular el volumen de la
musica." Voice gains music volume control over the SAME shared mpv IPC socket: `music_volume`
(percent 0-130 → set_property volume; bare "sube/baja" handled by the model against the
current value, which the tool reports back) and mute/unmute (`set_property mute`). Answers
only this music instance — never PulseAudio/Portal system volume. No player running →
honest "no hay música sonando" sentence.

S3 — (user verbatim, 2026-12-13) "Se puede integrar de que busque musica o coloque una
playlist que yo tenga fija con una url?" The voice assistant gains music: (a) `play_music`
— search query → mpv plays the top YouTube result (yt-dlp, already installed + configured
with `--js-runtimes node`); (b) `play_playlist` — the user's fixed playlist URL from
`NOVA_MUSIC_PLAYLIST` (api.env→wrapper, same key as the others); (c) `music_stop` /
`music_next` via the mpv IPC socket. One shared detached mpv instance (`--no-video
--force-window=no --no-terminal --input-ipc-server=$XDG_RUNTIME_DIR/nova-mpv.sock`), tool
results return what started (title) so the model can speak it; missing binaries or spawn
failures degrade to a sentence for the model, never a broken round. The in-app gentle-stream
synth is NOT this feature (and not installed here).

S1 — User verbatim: "faltaria es que pueda usar internet para buscar informacion y pueda
acceder al reloj y clima, cosas basicas del sistema para poder preguntarle al rededor de
eso." The voice round must support tool calls, executed locally, with answers spoken:
(a) clock/date is injected into the system prompt every round (system local time + zone,
no tool needed); (b) `get_weather` via Open-Meteo (NO API key), fixed city chosen by the
user (geocoded once via Open-Meteo's geocoding host, cached lat/lon in config), fallback to
IP-less "no location configured" notice; (c) `web_search` via DuckDuckGo (no key), top
titles+snippets returned to the model. The round loops tool_calls→results→model until a text
reply or a bounded number of iterations (≤4), keeping the existing voice.notice.* errors.

S2 — User verbatim: "evenlabs es gratis para el uso que le vamos a dar. Si no lo hacemos de
manera local con XTTS y que se encargue la grafica de darle voz no la cpu, si no se pone muy
lento el ordenador." Reply speech gains a remote TTS provider: ElevenLabs (flash v2.1 or
turbo, Spanish-stable female voice) used when `ELEVENLABS_API_KEY` is set (read via the same
api.env→wrapper path as OPENCODE_API_KEY), falling back to Kokoro when unset or when the
HTTP call fails (loud log, speech never dies silently). Latency budget: the elevenlabs call
replaces local synthesis; the rest of the chain is unchanged. XTTS-v2 on GPU stays a future
alternative, NOT this unit.

## Tasks

T2b — Parent decision on the writer's flagged nuance: keep `eleven_multilingual_v2` as the
default (live-proven Spanish quality; flash/turbo selectable via NOVA_ELV_MODEL without code).
Done in 62fc7f21.

T1 — Clock injection + `get_weather` + `web_search` tools with the bounded tool loop across
`crates/core` (new pure modules: open-meteo URL builders + JSON→text parsers, duckduckgo
result parser) and the round in `crates/app/src/features/voice/turn.rs` (+ provider tool
schemas through the existing llm.rs ToolCall seam, which already exists and is tested).
Unit tests for every parser pure-logic; live curl evidence for both APIs. Route: writer,
Risk: item 2 (new outbound network calls from the assistant) + item 6 (tool-loop behaviour
without a live model in CI). Commit: 1.

T2 — ElevenLabs TTS provider behind the existing speak path (crates/app/src/features/voice:
player/kokoro callers; core env resolution like the kokoro dir), key from environment, voice
+ model ids configurable via NOVA_* env with sane defaults, Kokoro fallback. Unit tests for
request construction; live evidence needs the user's key (parent coordinates). Route:
writer, Risk: item 6. Commit: 1.

T3 — Rebuild, install, user live test (weather question, "qué hora es", "buscá X", voice
quality). Route: parent. Commit: —

T4 — Music tools per S3 (core: ipc socket command builders + mpv argv + result parsers pure
in `gentle_core::assistant::music`; app: detached spawn + ipc one-liners over
$XDG_RUNTIME_DIR; tool specs extended in turn.rs dispatch). Live proof: play lofi, verify
running via playerctl, stop via ipc, playlist env unset → honest sentence. Route: writer,
Risk: items 4 (detached process lifecycle) + 6. Commit: 1.
T5 — Music volume/mute tool over the shared mpv IPC (S4). Route: writer. Commit: 1.
T6 — S5: default music volume 55 via player_argv (+NOVA_MUSIC_VOLUME env), plus live-proof
that the RD radio playlist queues (playlist-count>1, next advances); add --ytdl-raw-options=
yes-playlist= to player_argv if the proof shows mpv only loaded the single video. Route:
writer. Commit: 1.

## Log

L1 — Original request verbatim (2026-12-13): the S1 quote. Context: voice toggle feature
just landed (odd/tasks/voice-talk-toggle.md, commits c0436f74..f84eaaf1), Kokoro ef_dora
(GPU voxtype, mimo-v2.6-flash answers via x-opencode-session fix).
L2 — User decisions (assistant questions): TTS → ElevenLabs acceptable as free tier ("gratis
para el uso que le vamos a dar"), XTTS-local-GPU is the stated alternative if CPU is the
concern — never XTTS on CPU; weather → "Ciudad fija" (city value still pending from user);
search → "DDG sin key".
L3 — User: "la ciudad tiene que ser Santiago de Chile. Sobre la cuenta ahora la creo" →
NOVA_WEATHER_CITY="Santiago, Chile" appended to ~/.config/nova/api.env by the parent
(600, key lines untouched); ElevenLabs key pending from the user.
L4 — T2 committed (61d12c3c core + 62fc7f21 app/docs; parent spot-check 8/8 unit):
ElevenLabs speaks replies when ELEVENLABS_API_KEY is set; pcm_22050 locked (44100=403 Pro,
probed live); envelope built from EL samples (23ms frames) so the mouth lip-syncs; fallback
to Kokoro loud on any failure; key never logged (echo-proof test). Writer disclosed one
unrelated stt flake (did not reproduce in three later full runs). Audible playback = T3 with
the user.
L5 — User adds S3 (music search + fixed playlist URL). Environment prepared by the parent:
yt-dlp 2026.12.12 via uv into ~/.local/bin, ~/.config/yt-dlp/config with `--js-runtimes node`
(node v26 present; warning gone, live search verified twice), mpv 0.42 + playerctl already
installed. The playlist URL itself still pending from the user (NOVA_MUSIC_PLAYLIST).
L10 — User reported 100% volume while T6 was still running — expected: the installed binary
predated the default; explained and the workaround ("ponelo al 55") is the T5 tool. T6 then
landed (1c8512e1; parent spot 42 assistant tests): NOVA_MUSIC_VOLUME default 55 injected as
--volume= (live get_property volume=55.0/80.0), and --ytdl-raw-options=yes-playlist= makes
the RD radio queue (playlist-count 1 BEFORE with next refusing, 679-2131 AFTER with
playlist-pos advancing 0→1, path+title change, honest "pasé a la siguiente pista"). Writer
flagged (fixed as micro-unit mxmji78v, ADR-0003 separate commit): during the 20-40 s radio
expansion mpv reports media-title `watch?v=...` which resolved_title treated as a real
title. Expansion delay means play_playlist may reply started_unconfirmed first — accepted.
L11 — Micro-fix committed 0f7a3f06 (parent spot 44 assistant tests, RED→GREEN behavioral):
resolved_title also rejects URL-shaped media-titles (markers `?v=`, `%3Fv=`, `youtu.be/`,
`list=RD`; NOT the word "watch" — regression-guard-tested), so during radio expansion the
assistant says its pending text instead of reading the raw identifier. Final release
rebuilding+installing (job-10).
L6 — T4 committed (9b7b0b4b core music + bddfa1e7 app tools; writer's live sequence with
real mpv IPC captures; parent spot re-used the report's 34 assistant + 29 turn results).
Parent then live-proved the REAL playlist path with the user's URL (NOVA_MUSIC_PLAYLIST set
in api.env to https://youtu.be/6JpUu7ttpdI — a single 2:32 video the user calls their main
playlist): exact argv → socket → media-title "ella no me da problemas | Paris Boy -
Problemas(Letra/Lyrics)", clean stop. Known: playerctl sees nothing (mpv-mpris not
installed — installable later for desktop media keys); a single-entry playlist answers
honest "no hay otra pista" to next.
L7 — User adds S4 (voice music volume). Dispatched as T5: one new tool (+mute semantics
inside it) on the existing socket layer; final build+install by the parent afterwards.
L8 — T5 committed (ea240304 core + f719db0a app; parent spot: 37 assistant tests green,
/tmp/nova-vol removed). Deviations accepted: mpv REFUSES out-of-range volume ("unsupported
format", no clamp) → client-side clamp 0-130 load-bearing; step=15 (MAX_VOLUME=130.0,
VOLUME_STEP=15.0); status reads volume+mute+title in one 2s budget; ONE tool music_volume
with action enum. Live ignored test proved set(40)/mute/status/up(40→55) on a real instance.
Pre-existing unrelated zombie [mpv] pid 1004654 (not ours). Release rebuild running (job-8);
after it, user audible test T3 + music.
L9 — User swapped the playlist to the RD radio mix (parent set NOVA_MUSIC_PLAYLIST in
api.env; yt-dlp flat-list reports 2767 entries) and asked default volume 55% → S5/T6.
