# Rex driver notes (observed with rex 1.0.1)

Spawn: `rex run -s <session> --focus=false --keep-open --label <label> --env K=V ... -c <cwd> --json -- <argv...>`
returns `{"block_ids":[...]}`. Use `--shell=none` only if argv[0] is an absolute path; default runs through the login shell environment.

Events: `rex events -s <session-or-block-id> --json`, one JSON object per line. Block events are nested:

```json
{"type":"session_event","payload":{"session_id":"session:...","event":{"type":"block_event","payload":{
  "block_id":"block:...","creator_name":"com.superlogical.terminal","name":"program_status_changed",
  "payload":{"id":"","record":{"state":"blocked","kind":"question","msg":"hi","updated_at":"...","owner":{"pid":1,"name":"bash"}},"reason":"report"}}}}}
```

- `program_status_changed`: `record.state` is `idle|working|blocked|done|error`; `kind` and `msg` (already base64-decoded) appear for `blocked`/`error`.
- `program_status_removed`: status cleared.
- `child_exited`: `payload` is `{"exit_code":3,"error":"exit status 3"}`.
- Session-level events (`block_closed`, `block_created`, ...) arrive as `payload.event.type` with no `name`.
- Some lines may not be JSON objects; skip lines that fail to parse.

Other: `rex send -b <block> 'text'` then `rex send-key -b <block> enter`; `rex capture -b <block> --trim --unwrap`;
`rex block call -b <block> program_status`; `rex kill <session>`. Pass `-s "$REX_BLOCK"` to commands that do
not default to the caller's session. Do not send input to the caller's own pane.

## Observed while building the driver (rex 1.0.1)

- A block id only resolves inside its session. `rex block call|send|capture|close -b <block>` without
  `-s <session>` fails with `block target ... not found` unless the block is the caller's own `$REX_BLOCK`
  session. `-s` takes a label, a session id, or a block id (the block's session). So the handle `rex:<block_id>`
  needs a session at call time: `CONCH_REX_SESSION`, else `$REX_BLOCK`. One session per process is assumed.
- Close one block with `rex block close -s <session> <block>`. `rex kill` ends a whole session, never use it on a
  session conch did not create. A closed block then reports `not found` (exit 3).
- `rex block call process` returns `last_exit: null` while the child runs and `{"exit_code":N,"error":...}` after
  it exits. With `--keep-open` the block stays and `program_status` keeps its last record (for example `done`)
  after the exit, so check `last_exit` first.
- `program_status` returns `{"records":[...]}`. A shell with no OSC 7501 report has `records: []`, which the
  driver treats as Working.
- A fresh pane has no `program_status` record until the harness reports one (about 80 ms after spawn the block
  exists, the harness takes seconds). The driver maps an empty `records` to `Starting`, not `Working`. Treating it as
  `Working` set `seen_working` before the harness booted, so Claude Code's boot-time `idle` report passed the
  delivery check and a note was typed in just before it submitted its initial prompt. Only a real `working` record
  counts. A harness that never reports stays `Starting`, so its notes wait for the 30 second grace but it never
  reports `idle` either. `program_status_removed` still maps to `Working` (removal has not been observed).
- A `state=` report with an empty state produced no `program_status_removed` event, so removal is unobserved.
- `rex events` keeps running after its reader goes away until its next event, so the driver runs it under a
  small `sh` wrapper that kills it when conch's pipe closes. `program_status_changed` for `done` is followed by
  `child_exited` when the worker exits, so a worker that ends in `done` without `conch done` escalates twice.
- `rex send` reads text from stdin when no TEXT argument is given, which the driver uses to avoid flag parsing.
- argv elements with spaces survive `rex run -- ...` intact.
- Focus: `rex session inspect <session> --json` has `active_window_id`, `windows[].focused_block_id` and `clients[]`
  (each with `info.kind`, `app` or `cli`, the inspecting CLI is listed too). `rex focus -s <session> <block>` makes the
  block focused and its window active, and `rex run --focus=false` leaves the focus alone. `rex client ls --json` lists
  the Rex app attached to every session, so it cannot say which session is on screen. The driver treats a block as
  watched when it is the focused block of the active window and an `app` client is attached.
- A 3 KB multi-line argv element (quotes, backticks, `$`, braces) passes `rex run -- argv...` byte for byte (checked
  by hashing it in `sh -c`). `claude "$prompt"` and `opencode --prompt "$prompt"` both show it whole as the first message.
