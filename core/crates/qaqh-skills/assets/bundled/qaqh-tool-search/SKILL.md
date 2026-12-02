---
name: qaqh-tool-search
description: Discover deferred tools and parameter schemas with tool_search, then invoke them with tool_call.
metadata:
  short-description: Lazy tool discovery and execution
---

# Deferred Tools (`tool_search` + `tool_call`)

Extra capabilities are kept deferred so initial context stays small:
- Git worktrees: `worktree_list`, `worktree_create`, `worktree_bind`, `worktree_unbind`, `worktree_remove`
- Subagents & tasks/goals: `spawn_subagent`, `send_message`, `wait_agent`, `list_agents`, `interrupt_agent`, `create_goal`, `update_goal`, `get_goal`, `task_*`
- User prompt & UI: `ask` (load `qaqh-ask` first), `visualize` (load `qaqh-visualize` first)
- MCP & Web: `mcp_list`, `mcp_call` (see `qaqh-mcp`), `web_fetch`, `search`
- Extra file ops: `read_image`, `copy_range`, `delete`, `confirm_apply`

## Workflow

1. Call `tool_search` with a keyword (`"git"`, `"subagent"`, `"ask"`, `"mcp"`, `"web"`, `"image"`, `"chart"`) or `"*"` to inspect names, descriptions, and JSON parameter schemas.
2. Call `tool_call` with `{"name": "<tool_name>", "arguments": { ... }}` using the exact schema returned by `tool_search`.
