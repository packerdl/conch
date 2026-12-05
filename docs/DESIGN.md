# conch design

`conch` is a harness-agnostic orchestration CLI for coding agents (Claude Code, OpenCode, Pi, Codex).
A coordinator agent splits work into tasks, starts worker agents, exchanges messages with them and
blocks until something needs its attention. It is modeled on Orca IDE's `orca orchestration`, without
being tied to a terminal app: terminal control lives behind a swappable `Driver`.

## Layers

- `model` + `store`: runs, tasks and their dependencies, dispatches, the mailbox, gates. SQLite. Never imports `driver`.
- `driver`: the `Driver` trait plus implementations (`rex`, `mock`). Depends on `model` only.
- `cmd`, `wait`, `reap`, `delivery`: the verbs and the helpers behind them (blocking wait, delayed pane close,
  typing messages into workers). The only code that sees both the store and a driver.
- `guides/conch.md`: the full guide that teaches agents the verbs and conventions. Mentions no driver. Embedded
  in the binary and printed by `conch skill get`.
- `skills/conch/SKILL.md`: a short stub (name, description, "run `conch skill get`"), also embedded. `skill`
  verbs touch no run state, so they run before the database is opened.

## Driver contract

```rust
pub struct SpawnSpec { pub argv: Vec<String>, pub cwd: PathBuf, pub env: Vec<(String, String)>, pub label: String }
/// Serialized lowercase (`"working"`, `{"blocked": {...}}`), like the text output. `Starting` means no status has been reported yet.
pub enum WorkerStatus { Starting, Working, Idle, Blocked { kind: String, msg: String }, Done, Error { msg: String }, Exited { code: Option<i32> } }

pub trait Driver {
    fn name(&self) -> &'static str;
    fn spawn(&self, spec: &SpawnSpec) -> Result<Handle, DriverError>;
    fn send(&self, h: &Handle, text: &str) -> Result<(), DriverError>;   // types text and submits it
    fn read(&self, h: &Handle, lines: usize) -> Result<String, DriverError>;
    fn stop(&self, h: &Handle) -> Result<(), DriverError>;
    fn focused(&self, h: &Handle) -> Result<bool, DriverError>; // is a person looking at the pane; default Ok(false)
    fn status(&self, h: &Handle) -> Result<WorkerStatus, DriverError>; // current status, for polling and dedupe
    fn events(&self, handles: &[Handle], tx: Sender<(Handle, WorkerStatus)>) -> Result<(), DriverError>; // blocks; run on a thread
}
```

`Handle` is an opaque string the driver can parse. The store keeps `driver` and `handle` columns, so
a run started under one driver stays readable after switching. The core maps an agent name to `argv`;
drivers never know which harness they are running.

Driver selection: `CONCH_DRIVER` env, default `rex`. `mock` exists for tests.

## Identity and addressing

- A run's coordinator mailbox is `run:<run_id>`. A worker's mailbox is `dispatch:<dispatch_id>`.
- Workers get `CONCH_RUN`, `CONCH_DISPATCH`, `CONCH_TASK`, `CONCH_DB` and `CONCH_BIN` in their environment at spawn.
  `CONCH_BIN` is the absolute path of the running binary (`current_exe`), so a worker runs the same build as its
  coordinator even when another `conch` is first on `PATH`. The worker preamble shows its commands as
  `"${CONCH_BIN:-conch}" <verb>` for that reason.
- Run resolution for any verb: `--run` flag, else `CONCH_RUN`, else the single active run (error if zero or several).
- Sender resolution: `CONCH_DISPATCH` set means `dispatch:<id>`, else `run:<id>`.

## State

DB path: `CONCH_DB`, else `$XDG_STATE_HOME/conch/conch.db`, else `~/.local/state/conch/conch.db`. `--db --help` shows this default.
Every connection: WAL, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5000`. Every write uses an
`IMMEDIATE` transaction. Never hold a transaction across a driver call. Times are unix milliseconds.
IDs are a prefix plus a short random suffix (`run_`, `tsk_`, `dsp_`, `gate_`); message IDs are integers.

Tables: `runs`, `tasks`, `task_deps`, `dispatches`, `messages`, `gates`. Schema in `migrations/`.

Task status: `pending`, `dispatched`, `completed`, `failed`, `cancelled`. A task is ready when it is
`pending`, every dependency is `completed`, and it has no pending gate.

Dispatch status: `running`, `succeeded`, `failed`, `stopped`. Dispatches keep `last_status` (the last
driver status seen, stored as encoded JSON and emitted as a JSON value) to dedupe events, and `retry_of`.
Settling a dispatch (`done`, an `Exited` escalation, `worker-stop`, `run-close --force`) clears `last_status`
to null, so a settled dispatch never shows a stale `Working`.
They also record `worktree` (the directory the worker ran in, always set), `keep_open`, `summary` and
`report_path` (from `conch done`), `started_at`/`settled_at`, `close_at` (when the pane is due to close) and
`closed_at` (when conch closed it). A pane is open while the dispatch has a handle and no `closed_at`.
Dispatches also record `seen_working` (the harness reported `working` at least once since spawn, set by `apply_status` and by delivery, never by `Starting`). Messages record `created_at`, `delivered_at` (typed into the worker's terminal, or read by the recipient) and `read_at`.

A task only counts as ready while its run is `active`. A closed run is read-only: `task-create`, `task-update`,
`worker-start`, `send`, `reply`, `ask`, `done`, `gate-create` and `gate-resolve` exit 5 `run <id> is closed`
(checked first, inside the write transaction). Reads, `worker-stop` and pane reaping still work.

A worker whose dispatch is no longer `running` (settled, stopped or failed) cannot post: `send`, `ask`, `reply` and
`done` exit 5 `dispatch <id> already settled`. Nobody can post to it either: `send --to dispatch:<id>`, and `reply` to a question from a settled dispatch, exit 5 the same way (both checked in the write transaction). Internal messages (`worker_done`, escalations) are not affected.

## Verbs

Global flags: `--json`, `--db`, `--run`. Stdout is data, stderr is logs.
With `--json`, a failed command also prints `{"error": {"code", "kind", "message", "details"}}` to stdout (`kind` is `usage`, `not_found`, `timeout`, `conflict` or `error` by exit code, `message` is the first line, `details` the remaining lines) and still exits with the same code and prints the plain text to stderr. Errors from argument parsing, before `--json` is known, stay plain.
Exit codes: 0 ok, 2 usage or invalid input (unknown agent, bad `--base-branch`, a gate choice outside its options), 3 not found, 4 timeout, 5 conflict (e.g. not ready, already settled), 1 other.

| Verb | Does |
|---|---|
| `run-create --objective` | Creates an active run, prints its id, then a second line `export CONCH_RUN=<id>` (JSON is just the run) |
| `run-list`, `run-show` | `run-show` summarizes tasks and dispatches by status, open gates, unread coordinator messages and messages not yet delivered to workers, settled ones included (those can no longer be delivered) |
| `run-close [--force]` | Exit 5 listing blockers if a task is pending or dispatched or a worker is running. `--force` stops running workers (dispatch `stopped`) and marks unfinished tasks `cancelled`. Either way it closes every pane still open (including `--keep-open` ones), then marks the run closed. It lists the workers it stopped, the tasks it cancelled (`cancelled task <id> (was dispatched): <title>`) and every settled worker's pane it closed (`closed pane <dispatch> (succeeded)`), or prints `nothing to stop or cancel`. Messages to workers that were never delivered or read are listed in a `warning:` line, printed last (`msg <id> -> <dispatch>`) and the run still closes. JSON adds `closed_panes` and `undelivered_to_workers` (a list of `{"id": <msg id>, "to": "dispatch:<id>", "type": <kind>}`). Worktrees and `conch/<dispatch>` branches stay, merging or removing them is the coordinator's call |
| `task-create --title --spec/--spec-file [--deps a,b] [--parent]` | |
| `task-list [--ready] [--status]` | A pending task held by a gate shows as `pending (gated)`, JSON has `gated: true` |
| `task-update --task [--status] [--note]` | Text output echoes a given note as a second line `note: ...`. `--status` is manual correction (for example back to `pending` to retry), normal flow sets task status itself |
| `worker-start (--task \| --spec \| --spec-file) [--title] --agent <name> [--worktree current\|new\|dispatch:<id>] [--base-branch] [--name] [--keep-open]` | Creates the task if given a spec, titled `--title` or else the spec's first non-empty line cut at a word boundary to at most 50 characters with an ellipsis (`--title` with `--task` is a usage error), refuses if not ready (exit 5, naming the cause: `waiting on deps: tsk_a (pending), ...` and/or `gated: gate_x pending`), resolves the worktree (`new`, the default, creates a git worktree and falls back to the caller's cwd outside git; `current` is the caller's cwd; `dispatch:<id>` reuses that dispatch's recorded worktree, exit 3 if unknown or none), writes the prompt file, spawns via driver (the agent's argv carries the full prompt text), records the dispatch with its worktree, marks the task `dispatched`. Shared worktree guard: `dispatch:<id>`, and `current` when the cwd equals a recorded worktree, exit 5 naming a dispatch that is still `running` in that directory, unless `--allow-shared`. The agent, driver, base branch and worktree are resolved and guarded before any task, dispatch, worktree or branch is created, so a refusal leaves nothing behind. The prompt lists the task's resolved gates as `Decisions:` (`question -> choice`). A new worktree adds `.conch/` to the repo's `info/exclude` (once), and when the task's deps succeeded on `conch/<dispatch>` branches that the base (HEAD or `--base-branch`) does not contain, a hint names them, printed on stderr after the result line in text mode (so the first `dsp_` id is the new worker's) and as `unmerged_dep_branches` in JSON. conch never merges them. `new` is never guarded, including its outside-git fallback to the cwd. `--agent` accepts any name defined by `CONCH_AGENT_<NAME>` |
| `worker-list`, `worker-show --dispatch [--prompt]` | Include live `driver_status` for running workers (queried from the driver on each call; `last_status` is the last event `check --wait` recorded, used for dedupe). Settled workers show `closes in Ns`, `kept open` or `closed` for the pane. `worker-show` also prints task, worktree, branch, duration, summary and report path, with the full task title (only `task-list` cuts titles, to 50 characters at a word boundary with an ellipsis). `--prompt` prints the exact prompt text conch sent, read from the stored prompt file (JSON mode adds it as `prompt`), exit 3 if the file is gone |
| `worker-read --dispatch [--lines] [--raw]` | Human output trims trailing whitespace, drops lines of only whitespace and box-drawing or block characters (U+2500 to U+259F) and collapses repeated blank lines. `--raw` and `--json` keep everything. Prints `(no output)` when the cleaned output is empty (JSON `output` stays empty). Exit 3 with `<dispatch> pane closed` when the pane is closed or the driver no longer knows the block, the same plain message delivery warnings use |
| `worker-stop --dispatch` | Closes the pane through the driver now. A running dispatch becomes `stopped` (task back to `pending`) and prints `<id> stopped, pane closed`. A settled dispatch keeps its status and prints `<id> pane closed (status unchanged: succeeded)`. Exit 5 if the pane is already closed |
| `worker-keep-open --dispatch` | Sets `keep_open` and clears `close_at`, on a running or settled worker. Exit 5 if the pane is already closed |
| `worker-reap --dispatch` | Hidden. The detached reaper, see Delayed pane close |
| `send --to <addr> --type <t> [--subject] (--body \| --body-file)` | `--type` is `note` or `status` only (exit 2 otherwise). The other message types (`question`, `reply`, `worker_done`, `escalation`) are posted by `ask`, `reply`, `done` and conch itself. To `dispatch:<id>` it is delivered like a reply, see Message delivery |
| `inbox [--to <addr>]` | Lists every message to an address (default: the caller's mailbox), read or not, with created, delivered and read times |
| `done --outcome succeeded\|failed [--report <path>] [--summary]` | Worker shorthand: sends `worker_done` (its last line says `pane closes in Ns; keep it with: conch worker-keep-open --dispatch <id>`, `pane kept open` or `pane closes now`, and the `Exited` escalation ends the same way), settles the dispatch and task, storing `--summary` and `--report` on the dispatch, the report path resolved against the worker's cwd and made absolute in both the dispatch record and the `worker_done` body. `--report` is optional and takes any path (the worker preamble suggests `.conch/<dispatch_id>.md` in the worker's cwd, so concurrent workers never collide). Exit 5 if another dispatch of the run already has that absolute `report_path` |
| `ask --question [--options a,b]` | Worker shorthand: sends `question` to the coordinator |
| `reply --id <msg> --body` | Sends `reply` to the asker and delivers it to its worker like `send` |
| `check [--wait] [--timeout <s>] [--types a,b] [--peek]` | Prints unread messages for the caller's mailbox and marks them read unless `--peek`. Also closes overdue panes. On timeout (exit 4) a coordinator's message lists the running workers, `conch: timed out; still running: dsp_x (opencode, 3m12s), dsp_y (claude, 40s)`, with none running it says `conch: timed out; no workers running`. A worker's is just `conch: timed out`. A coordinator with no running worker and no pending message returns at once with `conch: nothing to wait for; no workers running` (also exit 4), see Waking the coordinator |
| `skill get`, `skill install [--dry-run] [--force]`, `skill uninstall`, `skill status` | Skill distribution, see Skill distribution |
| `gate-create --task --question [--options a,b]`, `gate-resolve --gate --choice`, `gate-list` | Without `--options` a gate is free-form and `--choice` takes any text. With options the choice must be one of them (exit 2) |

### Agents

Built-in agent table maps a name to an argv template with a `{prompt_file}` placeholder. Override with
`CONCH_AGENT_<NAME>` (a shell-split string). Initial entries: `claude`, `opencode`, `pi`, `codex`.
Templates take two placeholders: `{prompt}`, the full prompt text as one argv element, and `{prompt_file}`, the
path of the file the prompt is also written to for the record. Built-ins use `{prompt}` (`claude {prompt}`,
`opencode --prompt {prompt}`, `pi {prompt}`, `codex {prompt}`), so the prompt is the agent's first message.
The prompt contains a preamble (task id, dispatch id, the task title unless it is the whole spec, how to use `conch ask`, `conch check` before `conch done`,
what `--report` is and the suggested `.conch/<dispatch_id>.md` path, to stop after `done`, the rule that a failing check is still reported, never claim success without evidence)
and the task spec.

### Waking the coordinator

`check --wait` is the only blocking call and needs no daemon. While waiting it:

1. Polls the caller's mailbox every 250 ms.
2. For a coordinator, runs `driver.events()` on a thread for the run's `running` dispatches. Each status
   that differs from `last_status` becomes a message to `run:<id>`. `Done` becomes `status`, because
   harnesses report it at the end of every turn, and it is skipped while the dispatch has a `question` with no reply (the worker asked and ended its turn as instructed) or has undelivered messages (they are about to be typed in and the worker will continue). `Exited` without a prior `worker_done` becomes
   `escalation` ("exited with code N", or "exited") and marks the dispatch and task `failed`, with a pane close scheduled. `Blocked` becomes `escalation` with the driver's
   message and a pointer to `conch worker-read`, once per transition. `Error` becomes `escalation`. `Idle`, `Working` and `Starting` only update `last_status`.
   Before streaming, it reads `driver.status()` for each running dispatch so changes made while nobody
   was waiting are not lost.
3. Whenever a dispatch's status is `Idle` or `Done` it also delivers that worker's undelivered
   messages (see Message delivery). Overdue panes are closed on every iteration.
4. Returns as soon as at least one message exists, or exits 4 on timeout. For a coordinator, once the mailbox is empty and no dispatch of the run is `running`, nothing can arrive, so it exits 4 at once with `nothing to wait for; no workers running`. This is checked on every iteration, after the mailbox read (a just-settled worker's message is still returned), so the wait ends soon after the last worker settles without a message. A worker caller always waits out its timeout.

### Message delivery

`send` to `dispatch:<id>` and `reply` store the message, then try to deliver it: if the dispatch is running
and its driver status is `Idle` or `Done` (never `Blocked`: typing into a permission dialog presses Enter and approves it, so the note waits until the worker is idle), and the worker has been seen `Working` at least once since spawn or 30 seconds have passed since `started_at` (Claude Code briefly reports `idle` while booting, before it reads its initial prompt, so text typed then would queue behind it), the text is typed in and `delivered_at` is set. A short
single line body goes inline (`Reply to your question: <body>` for a reply, `Note from <sender>: <body>`
otherwise), anything else becomes `You have new conch messages. Run: conch check`. A `Starting`, `Working` or `Blocked` worker keeps the
message pending, and so does a worker with an unanswered `question` (a note then waits and is typed in together with the reply, as the pointer to `conch check`) (`delivered_at` NULL). The coordinator's `check --wait` retries whenever it sees such a worker
turn `Idle` or `Done`, so a note reaches a busy worker at its next turn end while a coordinator
waits. `seen_working` is set wherever a `Working` status is observed, including repeats `apply_status` otherwise ignores. `CONCH_DELIVERY_GRACE_MS` overrides the 30 second grace (tests set it to 0 or a large value). The worker reading a message with `conch check` sets `read_at` and, if still empty, `delivered_at`.

### Delayed pane close

When a dispatch settles (`conch done`, or an `Exited` escalation) `close_at = settled_at + delay`, with the
delay from `CONCH_CLOSE_DELAY` seconds (default 120, 0 closes at once). `keep_open` dispatches never get a
`close_at`. Finished panes stay up for that long so the coordinator or the user can look or take over.
Failed workers follow the same rule.

- No daemon: settling spawns a detached `conch worker-reap --dispatch <id>` (own process group, no stdio, so
  closing the worker's own pane does not kill it). It sleeps until `close_at`, then closes the pane if still due.
- Backstop: `check`, `worker-list`, `worker-show` and `run-show` close any pane whose `close_at` has passed.
- Taking control cancels the close: before closing, the driver is asked `focused`. If a person is looking at the
  pane, `keep_open` is set and the pane stays. The Rex driver says yes when the block is the focused block of
  the active window and the Rex app is attached to the session. The app attaches to every session, so a pane
  focused in a background session also counts.
- `worker-keep-open` sets `keep_open` and clears `close_at` explicitly.
- Worktrees and `conch/<dispatch>` branches are never removed by conch.

## Skill distribution

Modeled on Orca: the skill file agents load is a stub, and the real guide ships inside the binary, so the
guide always matches the installed commands and upgrading is `cargo install --force`.

- `conch skill get [--json]` prints `guides/conch.md` (`include_str!`). The stub in `skills/conch/SKILL.md`
  keeps the `name` and `description` frontmatter and tells the agent to run `"${CONCH_BIN:-conch}" skill get`.
- `conch skill install` writes the stub to `$HOME/.agents/skills/conch/SKILL.md` (a real directory holding only
  that file) and makes `$HOME/.claude/skills/conch` a relative symlink `../../.agents/skills/conch`.
- Each target is classified before anything changes. Missing is created. A symlink (including the old style
  pointing into a repo checkout) is replaced. A directory holding only a SKILL.md whose SHA-256 is in
  `SHIPPED_DIGESTS` (`src/skill.rs`) is replaced, current or older. Anything else (edited SKILL.md, extra files,
  a regular file) is refused with exit 5 and nothing is changed, unless `--force`, which first renames it to
  `<name>.bak-<unix>`. A unit test requires the current stub's digest to be in the list, so editing the stub
  forces a list update, and older digests stay so earlier installs keep upgrading cleanly.
- `--dry-run` prints `would create|replace`, `up to date` or `refuse` per path and changes nothing. A repeat
  run reports `up to date` for each path.
- `conch skill uninstall` removes the symlink only if it resolves to the canonical directory, and the canonical
  directory only if it holds a shipped stub. `conch skill status` shows installed, outdated, modified, missing
  or old-style symlink for each path.
- `make install` runs `cargo install --path . --locked` then `conch skill install`.

## Not in v1

Remote servers, chat-style workers, `--interrupt`, a circuit breaker, idempotent request replay,
a config file.
