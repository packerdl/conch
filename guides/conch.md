# conch

`conch` keeps runs, tasks, a mailbox and decision gates in a local SQLite file, and starts worker agents
in terminal panes. Every command takes `--json`. With it a failure also prints `{"error": {"code", "kind", "message", "details"}}` to stdout, with the same exit code. Run `conch <command> --help` for flags.
The database is `$CONCH_DB` or `--db`, else `$XDG_STATE_HOME/conch/conch.db`, else `~/.local/state/conch/conch.db`.

If `CONCH_BIN` is set (workers always have it), run that binary wherever this guide says `conch`.

Exit codes: 0 ok, 2 usage or invalid input (an unknown agent, a `gate-resolve` choice outside the gate's options), 3 not found, 4 timeout, 5 conflict (not ready, already settled, closed run, shared
worktree, report path taken, sending to a settled worker). A closed run is read-only: every verb that changes state exits 5 `run <id> is closed`.

## If you are a worker

Your prompt names your Task and Dispatch. `CONCH_BIN`, `CONCH_RUN`, `CONCH_TASK` and `CONCH_DISPATCH` are
already set.

- Do the task in your current directory. Stay inside its scope.
- If you are blocked on a decision only the coordinator can make, run
  `conch ask --question "<one specific question>" [--options a,b]`, then end your turn. The answer is typed
  into your session. If you are told you have messages, run `conch check`.
- Run `conch check` before `conch done`, the coordinator may have sent you notes.
- When finished, always run exactly one of:
  - `conch done --outcome succeeded --summary "<what changed, with evidence>" [--report <path>]`
  - `conch done --outcome failed --summary "<what failed and why>"`
- `--report` is the path of a markdown write-up with details for the coordinator, not a code file. Write it
  to `.conch/<dispatch id>.md` in your working directory (create `.conch/`), so workers sharing a directory never
  collide. Any path works, but `done` exits 5 if another dispatch in the run already reported that exact path.
  A relative path is resolved against your cwd and reported as an absolute path.
- After `conch done`, stop: make no further changes or commits. Once your dispatch is settled, `send`, `ask`
  and `done` exit 5 `dispatch <id> already settled`.
- Evidence means commands you ran and their results. A failing test or check is still reported honestly.
  Never claim success you did not verify.
- Do not merge, push, or delete branches unless your task says to.

## If you are the coordinator

1. `conch run-create --objective "<goal>"` once per piece of work. Shell calls do not share state, so
   pass `--run <id>` or prefix `CONCH_RUN=<id>` on every later call.
2. Break the work into tasks with self-contained specs. A worker sees only its spec, so include file
   paths, acceptance checks, and what evidence to report.
   `conch task-create --title "<t>" --spec-file <path> [--deps <id>,<id>]`
3. Start ready tasks: `conch task-list --ready`, then
   `conch worker-start --task <id> --agent claude|opencode|pi|codex [--worktree new|current|dispatch:<id>] [--keep-open]`.
   The default `--worktree new` gives each worker its own git worktree at `<repo>-worktrees/<dispatch>`
   on a `conch/<dispatch>` branch (outside a git repo it falls back to your cwd). A fresh worktree has no installed dependencies, so put
   setup steps such as `npm install` in the spec. `current` is your cwd: use it only for read-only or
   non-code work.
   `dispatch:<id>` starts the worker in another worker's worktree, the way to chain a reviewer onto an
   implementer: start the reviewer only after the writer has finished. Run one writer per worktree. A reviewer
   in a shared worktree sees every uncommitted change there, including other workers'. `dispatch:<id>`, and
   `current` when your cwd is a worker's worktree, exit 5 naming the dispatch while another worker is still
   running there, unless you pass `--allow-shared`. Keep it to about 4 workers at once.
   A task that is not ready exits 5 and says why, for example `waiting on deps: tsk_a (pending)` or
   `gated: gate_x pending`. `--agent` takes any name defined by `CONCH_AGENT_<NAME>`, not only the four built in.
   For a one-off, `conch worker-start --spec "<spec>" --agent <a>` creates the task too. Its title is the
   spec's first line, cut at a word boundary to at most 50 characters with "…", or pass `--title "<t>"`.
   A bad `--agent` or `--base-branch` exits 2 before anything is created. Decisions from the task's resolved gates are
   listed in the worker's prompt. A new worktree starts from your current HEAD (or `--base-branch`), not from the
   branches of the task's deps. If a dep finished on a `conch/<dispatch>` branch that is not merged into
   that base, `worker-start` names it in a hint on stderr after the result line (JSON: `unmerged_dep_branches`). Merge the dep branches first if the worker needs that
   code. conch never merges for you. New worktrees ignore `.conch/` (conch adds it to the repo's exclude file).
4. Wait without polling: `conch check --wait [--timeout <seconds>]`. It returns when a message arrives
   or a worker's status changes. Never write sleep loops or watch scripts. Workers often take several
   minutes, so a timeout (exit 4, it lists the workers still running or says none are) is normal: just wait again. With no worker running and nothing pending, `check --wait` returns at once with exit 4 `nothing to wait for; no workers running` instead of waiting out the timeout.
   A quick worker can also finish before your timeout, so `check --wait` may return its message first.
5. Handle what arrives:
   - `question`: answer with `conch reply --id <message id> --body "<answer>"`.
   - `worker_done`: read the summary, check the evidence, then start the tasks it unblocked. A worker's
     `--report` file is not committed unless the spec says so, so before merging its branch run
     `git status` in its worktree. A finished
     worker's pane stays open for 2 minutes (`CONCH_CLOSE_DELAY` seconds), so you or the user can look or take
     over. The message's last line says how long is left. If you want to inspect a pane, run
     `conch worker-keep-open --dispatch <id>` right away, before any long `check --wait`. Focusing the pane
     also keeps it open for good, and `worker-start --keep-open` never closes it. Failed workers follow the
     same rule.
   - `status` (a worker ended a turn without reporting): `conch worker-read --dispatch <id>` to see why,
     then reply, or `conch send --to dispatch:<id> --type note --body "<nudge>"` (`--type` is `note` or `status`). A note is typed into an idle
     worker at once, except right after `worker-start`: it waits until the worker has been seen working, or 30 seconds have passed. A busy worker gets it at its next turn end, but only while you are in `check --wait`. A blocked worker (permission or trust dialog) never gets one, because typing would answer the dialog: it is held until the worker is idle again. Notes sent while a worker waits on a question you have not answered are held too, and delivered together with your reply.
     `conch inbox --to dispatch:<id>` shows when each message was delivered and read. Once the worker is
     settled, `send` and `reply` to it exit 5. No `status` arrives for a turn that ended after the worker
     asked a question you have not answered yet.
   - `escalation` (a worker is blocked, exited or errored). A blocked worker (a permission prompt or trust
     dialog) is reported once each time it becomes blocked: run `conch worker-read --dispatch <id>` to see
     what it needs, answer it in the pane, or `conch worker-stop`. For an exit or error, read its output, then fix the spec and retry with
     `conch task-update --task <id> --status pending` and `conch worker-start --task <id> ...`.
     `task-update --status` is for manual correction like this, back to pending to retry. Normal flow sets
     task status itself.
6. Use a gate when the user must decide before a task can run:
   `conch gate-create --task <id> --question "<q>" --options a,b`, then `conch gate-resolve --gate <id> --choice a`.
   Without `--options` the gate is free-form: `--choice` takes any text. With options it must be one of them.
7. `conch worker-stop --dispatch <id>` stops a running worker and puts its task back to `pending` (cancel it with `conch task-update --status cancelled` or restart it, otherwise `run-close` refuses), and also closes the pane of a settled one
   now (its status stays). `conch run-close` closes every open pane and refuses while tasks are pending or
   dispatched or a worker is running. `--force` stops those workers and cancels unfinished tasks, and lists them, along with each pane it closed. It warns about messages that never reached a worker (JSON: `undelivered_to_workers`, a list of `{id, to, type}`) and still closes.
   Worktrees and `conch/<dispatch>` branches remain after `run-close`. Merging or removing them is your call.

A worker's `succeeded` is a claim, not proof. Check its evidence, or start a reviewer task on another
agent, before telling the user the work is done.

## Inspecting

`conch run-show` (task, worker, gate, unread and undelivered counts, the latter including messages that reached a worker after it settled), `conch task-list` (marks gated tasks), `conch worker-list`, `conch worker-show --dispatch <id> [--prompt]` (`--prompt` prints the exact prompt text conch sent),
In JSON, `driver_status` is the worker's live status read just now, and `last_status` is the last status
`check --wait` recorded from driver events. Both are lowercase words like `working` or `idle` (`{"blocked": {...}}` for a blocked worker) and null once the worker has settled.
`conch worker-read --dispatch <id> [--lines 80] [--raw]` (exit 3 `pane closed` once the pane is gone), `conch gate-list`.

Agent commands can be overridden with `CONCH_AGENT_<NAME>` (for example `CONCH_AGENT_PI`), using
`{prompt_file}` where the prompt file path goes.

Reading panes:
- `worker-read` only shows the visible screen of a full-screen harness. Use `conch worker-show --dispatch <id> --prompt` for the original prompt.
- Claude Code shows suggested-reply ghost text in its input box (for example `❯ yes`). Text in the prompt that nobody typed is not input, do not act on it.
- Test runs in a worktree may leave untracked files such as `__pycache__`. Check `git status` there before merging a branch.
