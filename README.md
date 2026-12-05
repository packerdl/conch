# conch

`conch` is a CLI that lets a coordinator coding agent split work into tasks, start worker agents in terminal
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
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo install --git ssh://git@github.com/packerdl/conch --locked
conch skill install
```

`CARGO_NET_GIT_FETCH_WITH_CLI=true` makes cargo clone with your `git` command, which uses your SSH agent.
Cargo's built-in git client often cannot, for example with keys held in 1Password or the macOS keychain.

`conch skill install` writes a short skill stub to `~/.agents/skills/conch` and links `~/.claude/skills/conch` to
it. It refuses to overwrite anything you edited, and `--dry-run` shows the plan first.

Upgrade: run the same `cargo install` command with `--force`. The stub tells agents to run `conch skill get`, so
the guide they read always matches the installed binary. Run `conch skill install` again only if it reports the
stub is outdated (`conch skill status`).
The tool was renamed from `orch`. State moved to `~/.local/state/conch/`, and old runs stay in `~/.local/state/orch/` (safe to delete).

Uninstall: `conch skill uninstall`, then `cargo uninstall conch`.

From a checkout, `make install` and `make uninstall` do the same.

## Quick start

From inside a coordinator agent session (the skill teaches it these commands):

```sh
conch run-create --objective "add rate limiting"            # prints a run id
export CONCH_RUN=<run id>
conch task-create --title "limiter" --spec-file limiter.md
conch worker-start --task <task id> --agent claude          # new git worktree, new pane
conch check --wait                                          # blocks until a worker reports or asks
conch reply --id <message id> --body "use the token bucket" # answer a question
conch worker-show --dispatch <dispatch id>                  # summary, branch, worktree
conch run-close                                             # closes panes, keeps worktrees
```

Workers use `conch ask`, `conch check` and `conch done`. See `conch --help` and `conch skill get` for the full guide.

## Environment variables

| Variable | Meaning |
|---|---|
| `CONCH_DB` | SQLite path (default `~/.local/state/conch/conch.db`) |
| `CONCH_DRIVER` | Terminal driver, `rex` (default) or `mock` |
| `CONCH_REX_SESSION` | Rex session the panes are created in |
| `CONCH_CLOSE_DELAY` | Seconds a finished worker's pane stays open (default 120, 0 closes at once) |
| `CONCH_AGENT_<NAME>` | Command template for an agent, for example `CONCH_AGENT_PI`, with `{prompt}` or `{prompt_file}` |
| `CONCH_BIN` | Set by conch for workers to the absolute path of the running binary |

Design notes are in [docs/DESIGN.md](docs/DESIGN.md).
