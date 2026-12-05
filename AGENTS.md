# AGENTS.md

This file provides guidance to coding agents (Claude Code, OpenCode, Pi, Codex) when working with code in this repository.

`conch` is a Rust CLI that lets a coordinator agent start worker agents, exchange messages with them and wait on
them, independent of harness and terminal tool. `docs/DESIGN.md` is the spec; keep it in sync with behavior changes.

## Commands

```sh
make check                                  # cargo fmt --check, clippy -D warnings, cargo test
cargo test --test cli <name>                # one CLI test (files: cli, store, skill, contract, concurrency)
CONCH_TEST_REX=1 cargo test -- --ignored     # live Rex contract test; needs a running Rex server
make install                                # cargo install --path . --locked, then `conch skill install`
```

The ignored Rex test creates its own throwaway session (`conch-test-<pid>`) and kills only that one.
Before a release, or after changing delivery, waiting, pane lifecycle or the Rex driver, run the live smoke test in
`docs/smoke-test.md` (a Claude tester drives real workers through Rex).

## Architecture

- `store/` + `model.rs`: SQLite state (runs, tasks and deps, dispatches, mailbox, gates). Must never import
  `driver`. Writes use `IMMEDIATE` transactions; never hold one across a driver call, because many `conch`
  processes (coordinator and workers) share one DB file.
- `driver/`: the `Driver` trait (spawn, send, read, stop, status, events, focused) with `rex` and `mock`
  implementations. Depends on `model` only. Handles are opaque `driver:...` strings stored with a `driver`
  column, so drivers can be swapped. `CONCH_DRIVER` selects one (default `rex`).
- `cmd/`: one file per verb group; the only layer that sees both store and driver. Closed-run, settled-dispatch
  and report-collision checks live in `store/` inside the write transaction, so racing processes cannot slip past them.
- `wait.rs`: `check --wait`, the only blocking call. No daemon: it polls the mailbox and, for a coordinator,
  folds driver status events into mailbox rows via `store.apply_status`.
- `delivery.rs`: typing messages into worker panes when they are idle (`send`, `reply`, and during `check --wait`).
- `reap.rs`: delayed pane close. `done` spawns a detached `conch worker-reap` in its own process group; verbs
  like `check` and `worker-list` reap overdue panes as a backstop. Closes are claimed in the DB first so the
  two never race.
- `agents.rs`: agent name to argv templates (`{prompt}`, `{prompt_file}`), overridable with `CONCH_AGENT_<NAME>`.
- `skill.rs`: the agent skill ships inside the binary. `guides/conch.md` is the full guide (`conch skill get`);
  `skills/conch/SKILL.md` is a stub that points agents to it.

## Rules that are easy to break

- Never edit an existing file in `migrations/`; add the next numbered one.
- Changing `skills/conch/SKILL.md` changes its digest: append the new SHA-256 to `SHIPPED_DIGESTS` in
  `src/skill.rs` (a unit test fails until you do). Agent-facing behavior changes go in `guides/conch.md`.
- CLI tests run the real binary with `CONCH_DRIVER=mock`, a temp `CONCH_DB` and `CONCH_MOCK_DIR`; the mock driver
  persists to a JSON file because each `conch` call is a separate process. Tests default `CONCH_CLOSE_DELAY=3600`.
- Exit codes are part of the agent contract: 2 usage, 3 not found, 4 timeout, 5 conflict.
- Real Rex behavior differs from what its docs suggest in several places (block ids only resolve with `-s`,
  `rex events` outlives its reader, `program_status` persists after exit). Read `docs/rex-driver-notes.md`
  before changing `driver/rex.rs`, and add new findings there.
- In live tests, never send input to or kill Rex sessions or panes you did not create.
