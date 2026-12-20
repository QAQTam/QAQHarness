---
name: qaqh-hooks
description: Configure or troubleshoot QAQHarness lifecycle hooks (config.toml [[hooks.<Event>]], global <data_dir>/hooks/*.json, and project <workspace>/.qaqh/hooks/*.json), including event names, matcher regexes, handler stdin/stdout decision JSON, exit codes, and workspace trust rules. Use when the user asks to add, edit, audit, or debug a hook.
metadata:
  short-description: Lifecycle hooks config, schemas, and trust rules
---

# QAQHarness Lifecycle Hooks

Hooks run external `command` or `http` handlers at session/turn/tool boundaries.

## 1. Three Sources & Trust Model

1. **`config.toml` (`[[hooks.<Event>]]`)** — trusted by default; editable from the desktop **工具 → Hooks** tab.
2. **Global JSON (`<data_dir>/hooks/*.json`)** — trusted by default; root shape `{ "hooks": { "<Event>": [ ... ] } }`.
3. **Project JSON (`<workspace>/.qaqh/hooks/*.json`)** — untrusted until approved in the trust store (`<data_dir>/security/workspace-hook-trust-v1.json`). Any change to project hook declarations alters the SHA-256 digest and invalidates approval until re-trusted in the UI or via `trust_folder`. If the trust store is corrupt, project hooks fail-closed (never run, writes refused).

**Reload timing:** Hooks are loaded when a session is assembled (`SessionHooks::spawn`). Changes do **not** hot-reload into an already running session — tell the user to start a new session to apply edits.

## 2. Events (12 Wired vs 5 Reserved)

- **Gate events (5, wired — can block/rewrite/continue):**
  - `UserPromptSubmit` (matcher ignored) — block rejects prompt before turn creation.
  - `PreToolUse` (matcher tested on `tool_name`) — `deny`, `ask`, `updatedInput` (must be JSON object).
  - `PermissionRequest` (matcher tested on `tool_name`) — pre-answer `allow` / `deny`.
  - `PostToolUse` (matcher tested on `tool_name`) — `updatedToolOutput` (first-wins), `additionalContext`.
  - `Stop` (matcher ignored) — `block` forces one continuation (`stopHookActive` guards loops).
- **Observe events (7, wired — read-only):**
  - `SessionStart`, `SessionEnd`, `StopFailure`, `StopCancelled`, `Interrupt` (matcher ignored)
  - `PostToolUseFailure`, `PermissionDenied` (matcher tested on `tool_name`)
- **Reserved events (5, NOT yet wired in engine):**
  - `SubagentStart`, `SubagentStop`, `PreCompact`, `PostCompact`, `Notification`

Never configure a reserved event and promise it will fire automatically. Control-plane tools (`ask`, `handoff`, `session_title`) bypass hooks.

## 3. Configuration Formats

**TOML (`config.toml`):**

```toml
[[hooks.PreToolUse]]
matcher = "exec_command"

[[hooks.PreToolUse.hooks]]
type = "command"
command = "python3 guard.py"
timeout = 10          # optional; default 60s for gates, 10s for observe
async = false         # optional
onFailure = "block"   # optional: "continue" (default) or "block"

[hooks.PreToolUse.hooks.env]
MY_MODE = "strict"
```

**JSON (`<data_dir>/hooks/*.json` or `<workspace>/.qaqh/hooks/*.json`):**

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "exec_command|apply_patch",
        "hooks": [
          { "type": "http", "url": "http://127.0.0.1:8787/hook", "timeout": 10 }
        ]
      }
    ]
  }
}
```

Rules:
- `type` supports only `"command"` (non-empty `command`) and `"http"` (`url` must start with `http://` or `https://`).
- `matcher` is a Rust regex (`None`/empty matches all). Ignored on events listed above.
- Reserved env keys are stripped from user `env`: `QQH_HOOK_EVENT`, `QQH_HOOK_NAME`, `QQH_SESSION_ID`, `QQH_WORKSPACE_ROOT`, `QQH_HOOK_TURN_ID`, `QQH_HOOK_CALL_ID`, `CLAUDE_PROJECT_DIR`.

## 4. Handler Runtime Contract

- **Stdin:** JSON envelope containing `hook_event_name`, `session_id`, `cwd`, `workspace_root`, `timestamp`, optional `turn_id`/`call_id`/`permission_mode`/`stop_hook_active`/`last_assistant_message`, plus payload fields (`prompt` for `UserPromptSubmit`; `tool_name`/`tool_input`/`tool_output` for tool events; `notification_type`/`message` for `Notification`).
- **Exit code:** `2` = unconditional gate deny (stdout ignored, stderr first line used as reason). `0` = inspect stdout JSON.
- **Decision JSON (stdout, camelCase or snake_case):**
  - `decision`: `"allow"` | `"deny"` | `"ask"` | `"block"` (event-dependent)
  - `reason`: string
  - `updatedInput` / `updated_input`: JSON object (`PreToolUse`)
  - `additionalContext` / `additional_context`: string
  - `updatedToolOutput` / `updated_tool_output`: string (`PostToolUse`)
- Payload is capped at 128 KiB and handler output at 64 KiB (marked `[qaqh-hooks: payload/output truncated]`).
