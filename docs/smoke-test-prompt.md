You are testing `conch`, a CLI for coordinating coding agents. Run a full end-to-end trial as a real coordinator
would, then write a report.

Setup
- Load the `conch` skill. It tells you to run `conch skill get`, so do that and follow the guide.
- Work in a fresh scratch git repo under $TMPDIR (for example $TMPDIR/conch-trial): `git init`, add a tiny Python
  or shell project with one commit. Do not touch any other repo.
- Use the real Rex driver (the default). Start workers with `--agent claude`. Keep worker tasks tiny so they finish
  in a minute or two.

Exercise every feature at least once:
1. Run lifecycle: run-create, run-list, run-show, and finally run-close (try it once with open work to see the
   refusal, then close properly).
2. Tasks with a dependency (task-create --deps), task-list, task-update.
3. Two workers in parallel on separate tasks, each in its default new worktree. Then a third worker on the
   dependent task once its dependency is done. Check the unmerged dep branch hint.
4. One worker must use `conch ask` (tell it in its spec to ask you a question before finishing). Answer it with
   `conch reply`. Send it a note while the question is open and check the note is held until the reply.
5. `conch send` a note to a busy worker and confirm it is delivered when the worker idles.
6. A decision gate: gate-create on a task, gate-list, gate-resolve. Check the choice appears under "Decisions:" in
   the next worker's prompt (`worker-show --prompt`).
7. Waiting: use `conch check --wait` for all waiting. Never poll in a loop or sleep.
8. worker-list, worker-show (including --prompt), worker-read, inbox.
9. worker-keep-open on one finished worker, and worker-stop on another.
10. Confirm finished worker panes close by themselves after the delay (about 2 minutes) unless kept open.
11. Look at `--json` output for a few verbs, including a failing one, and check that exit codes match the guide
    (2 usage, 3 not found, 4 timeout, 5 conflict) by triggering at least one of each.

Safety and delivery checks (report pass or fail for each):
- A note sent to a worker blocked on a harness permission prompt is NOT typed in, because typing would answer the
  dialog. Reproduce with `CONCH_AGENT_CLAUDE='claude --permission-mode default {prompt}'` and a spec that uses the
  Write tool. Confirm the note stays undelivered and the dialog is untouched, then answer the dialog yourself in
  that pane and confirm the note arrives once the worker is idle.
- A blocked worker is reported by `check --wait` as an escalation.
- A note sent right after `worker-start`, while you are already in `check --wait`, is not typed in during boot or
  the first turn. Compare `delivered_at` with the end of the worker's first turn. Repeat 3 times.
- No "worker turn ended" status arrives after a worker runs `conch ask` and ends its turn, or when a note for it
  is pending.
- `worker-start --agent nosuchagent` exits 2 and leaves no task, dispatch, worktree or branch.
- Sending to a settled worker exits 5. `run-show` and `run-close` report undelivered messages.
- With no running workers and nothing pending, `check --wait` returns at once with exit 4.
- `.conch/` does not show as untracked in new worktrees.

Rules
- Only send input to, read, or close Rex panes that conch created for this trial, or that you created yourself.
  Never touch other panes or sessions.
- Do not push anything or modify any repo other than the scratch one.
- At the end, close every pane you or conch created and close the run.

Report
Write your findings to $TMPDIR/conch-trial/REPORT.md with these sections: Verdict (one line), Bugs (with exact
repro and output), Safety and delivery checks (table with evidence), Rough edges and UX friction, What worked well.
Be concrete and quote actual command output. When the report is written, print "TRIAL DONE" as your final message.
