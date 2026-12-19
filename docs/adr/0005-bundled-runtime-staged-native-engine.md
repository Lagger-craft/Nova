# ADR-0005: Bundled runtime, then a staged native engine

- Status: accepted
- Date: 2026-12-19
- Affects: `crates/pi-rpc` (launcher resolution), `features/setup`, packaging

## Context

Nova's agent tab is a `gentle-shell --mode rpc` child spoken to over a JSONL protocol. `crates/pi-rpc` resolves the launcher (`$GENTLE_SHELL_BIN`, an install in its own folder, the PATH, gentle-ai's managed install) and starts it; that launcher is a Node program (`npm i -g gentle-pi`). Installing Nova is therefore not enough on its own: Setup & requirements also checks and installs Node.js and Gentle Shell.

The backend is a real boundary: `pi-rpc` knows nothing about GPUI, windows or features, and `crates/core` already holds the pure logic extracted from the agent's surrounding features (`docs/architecture.md`).

## Decision

Nova keeps the Pi agent backend over the `pi-rpc` protocol and removes it as a user-visible install dependency, in stages. Each stage ships on its own; Stage 3 is a direction, not a commitment.

- **Stage 1 — Bundled runtime.** Ship the agent runtime inside Nova's packaging. No global npm or Node install in setup, and the setup screen's Node.js and Gentle Shell steps disappear for end users. The JSONL protocol and launcher resolution stay as they are (`launch.rs`); a self-contained install that carries its own Node and `gentle-pi` is already the shape `bundled_launcher` prefers over a global npm copy.
- **Stage 2 — Logic migration.** Move the agent-adjacent logic already identified in `docs/architecture.md`'s core table further into `gentle-core`, one complete behavior at a time. `pi-rpc` stays the stable transport boundary and does not learn about GPUI or features.
- **Stage 3 — Native engine (aspirational).** A Rust agent runtime, once the migrated surface makes it viable. Explicitly not committed and not scheduled; a later ADR would decide it.

Non-goals: no protocol change, and no behavior change to existing features. This ADR authorizes a direction, not a specific implementation.

## Consequences

- **Good:** installing Nova is enough to use an agent; end users have no Node.js or npm step in setup.
- **Good:** the transport and its tests stay valid through all three stages, because neither the protocol nor `pi-rpc`'s role changes.
- **Good:** Stage 2 follows the existing rules instead of a new architecture: pure logic in `core`, effects at the edges.
- **Bad:** packaging carries the runtime for every user on every platform, in download size and in updates.
- **Bad:** the bundled runtime updates with the app, not through the user's own npm or Gentle Shell upgrade.
- Stage 3 is a direction, not a promise: if the migrated surface never makes it viable, Nova keeps Stages 1 and 2.
