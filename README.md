# orch

`orch` is a CLI that lets a coordinator coding agent split work into tasks, start worker agents in terminal
panes, and exchange messages and decisions with them. It keeps all state in a local SQLite file and works with
Claude Code, OpenCode, Pi and Codex.

## Requirements

- Rust toolchain (see `rust-toolchain.toml`)
- git, for per worker worktrees
- [rex](https://github.com/packerdl/rex) for the default terminal driver
- At least one harness CLI: `claude`, `opencode`, `pi` or `codex`

## Install

For people with access to the repo:

```sh
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo install --git ssh://git@github.com/packerdl/agent-orchestration --locked
orch skill install
```

`CARGO_NET_GIT_FETCH_WITH_CLI=true` makes cargo clone with your `git` command, which uses your SSH agent.
Cargo's built-in git client often cannot, for example with keys held in 1Password or the macOS keychain.

`orch skill install` writes a short skill stub to `~/.agents/skills/orch` and links `~/.claude/skills/orch` to
it. It refuses to overwrite anything you edited, and `--dry-run` shows the plan first.

Upgrade: run the same `cargo install` command with `--force`. The stub tells agents to run `orch skill get`, so
the guide they read always matches the installed binary. Run `orch skill install` again only if it reports the
stub is outdated (`orch skill status`).

Uninstall: `orch skill uninstall`, then `cargo uninstall agent-orchestration`.

From a checkout, `make install` and `make uninstall` do the same.

## Quick start

From inside a coordinator agent session (the skill teaches it these commands):

```sh
orch run-create --objective "add rate limiting"            # prints a run id
export ORCH_RUN=<run id>
orch task-create --title "limiter" --spec-file limiter.md
orch worker-start --task <task id> --agent claude          # new git worktree, new pane
orch check --wait                                          # blocks until a worker reports or asks
orch reply --id <message id> --body "use the token bucket" # answer a question
orch worker-show --dispatch <dispatch id>                  # summary, branch, worktree
orch run-close                                             # closes panes, keeps worktrees
```

Workers use `orch ask`, `orch check` and `orch done`. See `orch --help` and `orch skill get` for the full guide.

## Environment variables

| Variable | Meaning |
|---|---|
| `ORCH_DB` | SQLite path (default `~/.local/state/orch/orch.db`) |
| `ORCH_DRIVER` | Terminal driver, `rex` (default) or `mock` |
| `ORCH_REX_SESSION` | Rex session the panes are created in |
| `ORCH_CLOSE_DELAY` | Seconds a finished worker's pane stays open (default 120, 0 closes at once) |
| `ORCH_AGENT_<NAME>` | Command template for an agent, for example `ORCH_AGENT_PI`, with `{prompt}` or `{prompt_file}` |
| `ORCH_BIN` | Set by orch for workers to the absolute path of the running binary |

Design notes are in [docs/DESIGN.md](docs/DESIGN.md).
