# Assistant music memory

The Nova voice assistant (the "round" loop in `crates/app/src/features/voice/turn.rs` with music tools in `crates/core/src/assistant/music.rs`) currently forgets everything it plays between rounds and sessions, cannot act on expressed taste, and has no notion of picking music on its own. This feature gives it persistent memory of what it chose and a taste-aware self-pick for open-ended requests.

## Specs

- **S1**: "que tenga memoria sobre la musica que va escogiendo" — every track the assistant plays is recorded persistently (survives rounds and app restarts) with the search words it was asked with and the resolved track title when known.
- **S2**: "en el caso que algo no me guste lo sabra" — when the user expresses a dislike of the current or last track, the assistant records that feedback against the track, and future rounds know it (the model sees past dislikes and avoids repeating them).
- **S3**: "tambien puede colocar musica de manera \"aleatoria\" sin que le diga un genero en especifico o un artista" — when the user asks for music without naming a genre, artist or track, the assistant picks one itself: different from what played recently, favoring what was liked, avoiding what was disliked.
- **S4**: history entries record timestamp, source (the query/playlist), resolved title when known, outcome (played / replaced / stopped / advanced / failed), and explicit feedback when expressed.
- **S5**: pure logic (history file format, bounded read/append, taste-note builder) lives in `gentle-core` with unit tests; assistant-facing wording stays hardcoded Spanish per the existing convention of `assistant/music.rs` texts; docs that describe the assistant's music tools are updated in the same change.

## Tasks

- **T1** (S4, S5): new `gentle-core` assistant music-history module: entry struct, JSONL read/append with a bounded recent window, taste-note builder for the model, unit tests. Route: writer A, gentle-ai-worker. Commit: `97d99c30` (verified: 9/9 module tests green, clippy clean).
- **T2** (S1, S2, S3, S5): voice-turn integration: record played/replaced/stopped/advanced/failed outcomes, new `music_feedback` tool (liked/disliked), inject the taste note into the round system prompt, model-facing guidance for open-ended picks; turn.rs tests; update the assistant music docs section. Route: writer B, gentle-ai-worker (after T1). Commits: `9d010a26` (T2), `11ba3aad` (Replaced-as-played fix in music_history, test-first).
- Risk line: item 3 — `system_prompt_with_clock` (shared round-prompt helper) gained an optional taste section; guarded by empty-history byte-identity test and the full suite. Independent verifier dispatched (gentle-ai-verify).

## Log

- **L1** (user request, verbatim): "Buenas amigo, se puede agregar al asistente Nova que tenga memoria sobre la musica que va escogiendo. Asi es mas conciente de lo que escoge en el caso que algo no me guste lo sabra, tambien puede colocar musica de manera "aleatoria" sin que le diga un genero en especifico o un artista."
- **L2**: Exploration evidence (2026-07, explorer handoff): round loop `crates/app/src/features/voice/turn.rs:166` (`round`/`round_with`), tool dispatch `turn.rs:1093`, pure music logic `crates/core/src/assistant/music.rs` (tool specs :79, `resolved_title` :417, texts :478-629, all hardcoded Spanish), no assistant persistence exists today (only the detached mpv socket in `$XDG_RUNTIME_DIR`), system prompt assembled at `turn.rs:195` via `assistant::system_prompt_with_clock`, `play_search` at `turn.rs:465`, title resolution via mpv `media-title` polling `turn.rs:534`, env vars `NOVA_MUSIC_PLAYLIST`/`NOVA_MUSIC_VOLUME` in `music.rs`.
- **L3**: Design decisions (parent): local JSONL history in Nova's data dir (not Engram — taste is user-level, not project-level); model chooses on open-ended requests guided by the injected taste note; new `music_feedback` tool; texts stay hardcoded Spanish; branch `assistant-music-memory` created from `nova-core`.
- **L4**: T1 done by writer A: `crates/core/src/assistant/music_history.rs` (MusicEntry, Outcome, Feedback, MAX_ENTRIES=200, load/append/record_feedback/taste_note, atomic temp+rename writes, artist-key heuristic from " - " splits, 9 tests on temp dirs). RED observed (9 failed) before GREEN (9 passed). Timestamp is i64 Unix seconds; T2 supplies the instant.
- **L5**: T2 done by writer B (task mxqmypi8-4-9ixu) after a surface correction approved by the parent: `crates/core/src/assistant/tests.rs` added to allowed surfaces (prompt arity and tool catalog 9→10 required it). History path: `music_history_path()` in turn.rs via `crate::shared::data_dir::app()` → `assistant-music-history.jsonl`. RED observed (compile failures of old assertions), GREEN (gentle-core 1027, nova 1408), PRESERVE asserted.
- **L6**: Replaced-semantics fix by the same writer (task mxqn9jsa-5-39lv): taste_note and record_feedback now treat `Played | Replaced` as played-equivalent (RED: 2 failing tests; GREEN: 11 passed). Parent ran repo-wide `cargo fmt` and committed the reformat with the fix (`11ba3aad`).
- **L7**: Final verification by parent: `cargo fmt --check` clean, `cargo clippy --workspace --all-targets --locked -- -D warnings` clean, `cargo test --locked` 2850 passed / 0 failed. Independent verifier for Risk item 3: gentle-ai-verify (task mxqng9jh-6-7k51).
