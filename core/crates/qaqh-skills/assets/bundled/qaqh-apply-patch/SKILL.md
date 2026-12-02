---
name: qaqh-apply-patch
description: Exact Codex patch grammar and atomic rules for multi-file or multi-hunk apply_patch edits.
metadata:
  short-description: Codex apply_patch format and rules
---

# apply_patch Format

Use `apply_patch` for multi-file or multi-hunk structured edits (`edit` stays better for single targeted replacements).

Wrap the entire patch in `*** Begin Patch` ... `*** End Patch`.

Headers:
- `*** Update File: <path>` (optional `*** Move to: <new_path>`)
- `*** Add File: <path>`
- `*** Delete File: <path>`

Inside `*** Update File:`:
- Use bare `@@` or `@@ <exact context line>` (never unified-diff `@@ -1,2 +1,2 @@` or `diff --git`).
- Prefix lines with ` ` (context), `+` (add), or `-` (remove).
- Add `*** End of File` only when matching EOF.

Rules:
1. Relative paths resolve from workspace root; pre-check is atomic (zero partial writes on failure).
2. `*** Add File:` refuses existing targets (use `*** Update File:` or `write`); duplicate/alias headers or Delete+Add on the same path are rejected.
3. Context-only `*** Update File:` hunks without `+`/`-` changes (unless `*** Move to:`) are rejected.
4. First matching context wins; copy leading indentation and Unicode verbatim.
5. `dry_run: true` returns `pending_id` for `confirm_apply` (callable via `tool_call`).
6. `*** Delete File:` targeting paths outside the workspace is blocked.
