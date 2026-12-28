---
name: qaqh-mcp
description: Discover and invoke external MCP server tools via mcp_list and mcp_call.
metadata:
  short-description: MCP tool discovery and execution
---

# MCP

MCP tools are exposed through `mcp_list` and `mcp_call` (deferred tools; discover via `tool_search` then call directly):

1. Call `mcp_list` with `{}` (optional `server` or `query`) to list authorized servers, tool names, and compact parameter rules.
2. Call `mcp_call` with `{"server": "...", "tool": "...", "args": {...}}`.

- Inspect the server/tool schema before calling.
- A missing server or tool is not a reason to invent a name; report it and use a local fallback.
- Do not expose secrets, tokens, or session-internal paths in tool arguments.
