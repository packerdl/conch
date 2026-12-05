# orch

`orch` keeps runs, tasks, a mailbox and decision gates in a local SQLite file, and starts worker agents
in terminal panes. Every command takes `--json`. Run `orch <command> --help` for flags.

If `ORCH_BIN` is set (workers always have it), run that binary wherever this guide says `orch`.

Exit codes: 0 ok, 2 usage, 3 not found, 4 timeout, 5 conflict (not ready, already settled).

## If you are a worker

Your prompt names your Task and Dispatch. `ORCH_BIN`, `ORCH_RUN`, `ORCH_TASK` and `ORCH_DISPATCH` are
already set.

- Do the task in your current directory. Stay inside its scope.
- If you are blocked on a decision only the coordinator can make, run
  `orch ask --question "<one specific question>" [--options a,b]`, then end your turn. The answer is typed
  into your session. If you are told you have messages, run `orch check`.
- Run `orch check` before `orch done`, the coordinator may have sent you notes.
- When finished, always run exactly one of:
  - `orch done --outcome succeeded --summary "<what changed, with evidence>" [--report <path>]`
  - `orch done --outcome failed --summary "<what failed and why>"`
- `--report` is the path of a markdown write-up with details for the coordinator, not a code file.
  A relative path is resolved against your cwd and reported as an absolute path.
- Evidence means commands you ran and their results. A failing test or check is still reported honestly.
  Never claim success you did not verify.
- Do not merge, push, or delete branches unless your task says to.

## If you are the coordinator

1. `orch run-create --objective "<goal>"` once per piece of work. Shell calls do not share state, so
   pass `--run <id>` or prefix `ORCH_RUN=<id>` on every later call.
2. Break the work into tasks with self-contained specs. A worker sees only its spec, so include file
   paths, acceptance checks, and what evidence to report.
   `orch task-create --title "<t>" --spec-file <path> [--deps <id>,<id>]`
3. Start ready tasks: `orch task-list --ready`, then
   `orch worker-start --task <id> --agent claude|opencode|pi|codex [--worktree new|current|dispatch:<id>] [--keep-open]`.
   The default `--worktree new` gives each worker its own git worktree at `<repo>-worktrees/<dispatch>`
   on an `orch/<dispatch>` branch (outside a git repo it falls back to your cwd). A fresh worktree has no installed dependencies, so put
   setup steps such as `npm install` in the spec. `current` is your cwd: use it only for read-only or
   non-code work.
   `dispatch:<id>` starts the worker in another worker's worktree, the standard way to chain a reviewer
   onto an implementer. Keep it to about 4 workers at once.
   For a one-off, `orch worker-start --spec "<spec>" --agent <a>` creates the task too. Its title is the
   spec's first line, cut at a word boundary to at most 80 characters with "…", or pass `--title "<t>"`.
4. Wait without polling: `orch check --wait [--timeout <seconds>]`. It returns when a message arrives
   or a worker's status changes. Never write sleep loops or watch scripts. Workers often take several
   minutes, so a timeout (exit 4, it lists the workers still running) is normal: just wait again.
   A quick worker can also finish before your timeout, so `check --wait` may return its message first.
5. Handle what arrives:
   - `question`: answer with `orch reply --id <message id> --body "<answer>"`.
   - `worker_done`: read the summary, check the evidence, then start the tasks it unblocked. A worker's
     `--report` file is not committed unless the spec says so, so before merging its branch run
     `git status` in its worktree. A finished
     worker's pane stays open for 2 minutes (`ORCH_CLOSE_DELAY` seconds), so you or the user can look or take
     over. The message's last line says how long is left. If you want to inspect a pane, run
     `orch worker-keep-open --dispatch <id>` right away, before any long `check --wait`. Focusing the pane
     also keeps it open for good, and `worker-start --keep-open` never closes it. Failed workers follow the
     same rule.
   - `status` (a worker ended a turn without reporting): `orch worker-read --dispatch <id>` to see why,
     then reply, or `orch send --to dispatch:<id> --type note --body "<nudge>"`. A note is typed into an idle
     worker at once. A busy worker gets it at its next turn end, but only while you are in `check --wait`.
     `orch inbox --to dispatch:<id>` shows when each message was delivered and read.
   - `escalation` (a worker exited or errored): read its output, then fix the spec and retry with
     `orch task-update --task <id> --status pending` and `orch worker-start --task <id> ...`.
6. Use a gate when the user must decide before a task can run:
   `orch gate-create --task <id> --question "<q>" --options a,b`, then `orch gate-resolve --gate <id> --choice a`.
7. `orch worker-stop --dispatch <id>` stops a running worker, and also closes the pane of a settled one
   now (its status stays). `orch run-close` closes every open pane and refuses while tasks are pending or
   dispatched or a worker is running. `--force` stops those workers and cancels unfinished tasks, and lists them, along with each pane it closed.
   Worktrees and `orch/<dispatch>` branches remain after `run-close`. Merging or removing them is your call.

A worker's `succeeded` is a claim, not proof. Check its evidence, or start a reviewer task on another
agent, before telling the user the work is done.

## Inspecting

`orch run-show` (task, worker, gate, unread and undelivered counts), `orch task-list` (marks gated tasks), `orch worker-list`, `orch worker-show --dispatch <id> [--prompt]` (`--prompt` prints the exact prompt text orch sent),
In JSON, `driver_status` is the worker's live status read just now, and `last_status` is the last status
`check --wait` recorded from driver events. Both are null once the worker has settled.
`orch worker-read --dispatch <id> [--lines 80] [--raw]` (exit 3 `pane closed` once the pane is gone), `orch gate-list`.

Agent commands can be overridden with `ORCH_AGENT_<NAME>` (for example `ORCH_AGENT_PI`), using
`{prompt_file}` where the prompt file path goes.
