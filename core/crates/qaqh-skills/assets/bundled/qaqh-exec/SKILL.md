---
name: qaqh-exec
description: Run commands and continue, provide input to, or stop execution sessions.
metadata:
  short-description: Shell and execution session rules
allowed-tools: exec_command write_stdin
---

# Execution Sessions

`cmd` is wrapped by the selected shell; `workdir` defaults to the workspace
root. The child environment is minimal — pass required variables explicitly.

- A command that outlives its initial wait returns an `exec_session_id`; use
  `write_stdin` to read output or send terminal input.
- Wait out long builds with one long poll: `write_stdin` with empty `chars`
  and a large `yield_time_ms` (≤ 300000); it returns as soon as the process
  exits. Repeat only if the window expires.
- `timeout_ms` is a hard deadline: reaching it stops the process tree.
- Ordinary commands keep stdout/stderr as separate streams; `tty: true` only
  for interactive terminal semantics.
- Never use `exec_command` to bypass a typed file tool's permission or
  stale-file checks.
