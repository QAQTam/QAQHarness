---
name: qaqh-mcp
description: Discover and invoke external MCP server tools via mcp_list and mcp_call.
metadata:
  short-description: MCP tool discovery and execution
---

# MCP

MCP tools are exposed through `mcp_list` and `mcp_call` (deferred tools; invoke via `tool_call` after checking `tool_search` if needed):

1. Call `tool_call(name="mcp_list", arguments={})` (optional `server` or `query`) to list authorized servers, tool names, and compact parameter rules.
2. Call `tool_call(name="mcp_call", arguments={"server": "...", "tool": "...", "args": {...}})`.

- Inspect the server/tool schema before calling.
- A missing server or tool is not a reason to invent a name; report it and use a local fallback.
- Do not expose secrets, tokens, or session-internal paths in tool arguments.
