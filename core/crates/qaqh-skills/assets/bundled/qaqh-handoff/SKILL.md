---
name: qaqh-handoff
description: Structured self-contained handoff template and chain-fidelity rules for the `handoff` tool.
metadata:
  short-description: Session handoff template
---

# Session Handoff (`handoff`)

Calling `handoff` archives your document, **terminates this session immediately**, and starts a fresh successor session whose only context is your document plus system-measured facts (modified file ledger, archive path, inherited todos). A prose summary is not a handoff.

## Required 5 Sections (`handoff_doc`)

1. **Goal & Constraints**: Final objective, acceptance criteria, and explicit user-stated rules, limits, or prohibitions. Preserve user constraints verbatim across chain handoffs; never summarize them away.
2. **Progress & Verification**: Split into `Done` / `In Progress` / `Blocked`. For every `Done` item, cite exact evidence (command, test name, observed result). Label anything not executed as `unverified`.
3. **Decisions & Pitfalls**: Locked decisions with brief rationale, rejected alternatives (do not retry), errors encountered, and root-cause fixes.
4. **Pending & Next Steps**: Ordered checklist. Item 1 must be the exact next executable action for the successor session. Carry forward every unresolved upstream item unchanged until closed.
5. **Critical References**: Branch/worktree/commit, key file paths with line numbers or symbols, exact error snippets, or IDs.

## Omit (Handled Fresh or by Kernel)

- Do **not** copy `AGENTS.md`, system prompt rules, or environment probes — the successor loads them fresh.
- Do **not** restate the full modified-file list — the kernel attaches the measured file ledger automatically.

## Chain Fidelity

- In multi-hop handoffs (`A -> B -> C`), unresolved items and explicit user constraints from upstream handoffs must be either closed with evidence or copied forward verbatim. Anything omitted is permanently lost.
- Set `auto_continue: false` only when human confirmation is required before continuing.
