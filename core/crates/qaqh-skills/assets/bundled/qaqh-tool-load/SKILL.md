---
name: qaqh-tool-load
description: Browse or activate deferred tools with tool_load, then call the loaded tool directly.
metadata:
  short-description: Lazy tool discovery and loading
---

# Deferred Tools (`tool_load`)

Extra capabilities are kept deferred so initial context stays small:
- Git worktrees: `worktree_list`, `worktree_create`, `worktree_bind`, `worktree_unbind`, `worktree_remove`
- Subagents & tasks/goals: `spawn_subagent`, `send_message`, `wait_agent`, `list_agents`, `interrupt_agent`, `create_goal`, `update_goal`, `get_goal`, `task_*`
- User prompt: `ask` (load `qaqh-ask` first)
- MCP & Web: `mcp_list`, `mcp_call` (see `qaqh-mcp`), `web_fetch`, `search`
- Extra file ops: `copy_range`, `delete`

## Workflow

1. Call `tool_load` with `query: "*"` to browse deferred tool names and short descriptions without activating them all.
2. Call `tool_load` with `names: ["..."]` (exact) or a keyword `query` (`"git"`, `"subagent"`, `"ask"`, `"mcp"`, `"web"`, `"copy"`) to activate matching tools into subsequent requests.
3. Call each loaded tool directly by its exact name on the next turn using its declared schema.
