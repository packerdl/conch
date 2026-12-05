---
name: orch
description: Coordinate coding agents with the `orch` CLI. Use when the user asks to split work across agents, start worker agents (Claude Code, OpenCode, Pi, Codex), run tasks in parallel worktrees, have another agent review or implement something and report back, or when your prompt says you are an orch worker (it names a Task and Dispatch id). Covers task dependencies, asking and answering questions between agents, decision gates, and waiting for workers without polling.
---

# orch

Run `"${ORCH_BIN:-orch}" skill get` and follow the guide it prints. The guide is embedded in the installed
`orch` binary, so it always matches the commands that binary supports.
