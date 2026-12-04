---
name: orch
description: Coordinate coding agents with the `orch` CLI. Use when the user asks to split work across agents, start worker agents (Claude Code, OpenCode, Pi, Codex), run tasks in parallel worktrees, have another agent review or implement something and report back, or when your prompt says you are an orch worker (it names a Task and Dispatch id). Covers task dependencies, asking and answering questions between agents, decision gates, and waiting for workers without polling.
---

# orch

`orch` keeps runs, tasks, a mailbox and decision gates in a local SQLite file, and starts worker agents
in terminal panes. Every command takes `--json`. Run `orch <command> --help` for flags.

Exit codes: 0 ok, 2 usage, 3 not found, 4 timeout, 5 conflict (not ready, already settled).

## If you are a worker

Your prompt names your Task and Dispatch. `ORCH_RUN`, `ORCH_TASK` and `ORCH_DISPATCH` are already set.

- Do the task in your current directory. Stay inside its scope.
- If you are blocked on a decision only the coordinator can make, run
  `orch ask --question "<one specific question>" [--options a,b]`, then end your turn. The answer is typed
  into your session. If you are told you have messages, run `orch check`.
- When finished, always run exactly one of:
  - `orch done --outcome succeeded --summary "<what changed, with evidence>" [--report <path>]`
  - `orch done --outcome failed --summary "<what failed and why>"`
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
   Use `--worktree new` when workers edit code in parallel. `current` is the caller's cwd.
   `dispatch:<id>` starts the worker in another worker's worktree, the standard way to chain a reviewer
   onto an implementer. Keep it to about 4 workers at once.
   For a one-off, `orch worker-start --spec "<spec>" --agent <a>` creates the task too.
4. Wait without polling: `orch check --wait [--timeout <seconds>]`. It returns when a message arrives
   or a worker's status changes. Never write sleep loops or watch scripts.
5. Handle what arrives:
   - `question`: answer with `orch reply --id <message id> --body "<answer>"`.
   - `worker_done`: read the summary, check the evidence, then start the tasks it unblocked. Its pane is
     closed once `check` has reported it. Pass `--keep-open` to `worker-start` to inspect the pane afterwards.
   - `status` (a worker ended a turn without reporting): `orch worker-read --dispatch <id>` to see why,
     then reply, or `orch send --to dispatch:<id> --type note --body "<nudge>"`.
   - `escalation` (a worker exited or errored): read its output, then fix the spec and retry with
     `orch task-update --task <id> --status pending` and `orch worker-start --task <id> ...`.
6. Use a gate when the user must decide before a task can run:
   `orch gate-create --task <id> --question "<q>" --options a,b`, then `orch gate-resolve --gate <id> --choice a`.
7. `orch worker-stop --dispatch <id>` stops a running worker, and also closes the pane of a settled one
   (its status stays). `orch run-close` closes every open pane and refuses while tasks are pending or
   dispatched or a worker is running. `--force` stops those workers and cancels unfinished tasks.

A worker's `succeeded` is a claim, not proof. Check its evidence, or start a reviewer task on another
agent, before telling the user the work is done.

## Inspecting

`orch run-show` (task, worker, gate and unread counts), `orch task-list`, `orch worker-list`, `orch worker-show --dispatch <id>`,
`orch worker-read --dispatch <id> [--lines 80] [--raw]`, `orch gate-list`.

Agent commands can be overridden with `ORCH_AGENT_<NAME>` (for example `ORCH_AGENT_PI`), using
`{prompt_file}` where the prompt file path goes.
