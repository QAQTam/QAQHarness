---
name: qaqh-ask
description: Ask the user focused clarification questions using the strict ASK v1 format.
metadata:
  short-description: Ask the user safely
---

# Ask the User

Use `ask` only when a missing user preference or decision blocks useful progress.
Never for permission approval, plan review, or facts already in context.
Malformed documents are never shown to the user: the model receives a retryable
`ASK_FORMAT_ERROR` and must resubmit the complete corrected document.

## ASK v1 grammar

```text
ASK v1
Question: Which environment should we deploy to?
Options:
- Staging
- Production
Allow custom: no

Question: Are there any constraints I should consider?
```

Rules: start with the exact header `ASK v1`; one `Question: ` line per block,
separated by a blank line; optional `Options:` followed by unique `- option`
lines; optional `Multiple: yes|no` (omission = `no`, `yes` requires options);
optional `Allow custom: yes|no` (omission = `yes`, `no` requires options).
No fences, JSON, or commentary — the entire `input` field is the document.
The outer tool call JSON accepts an optional `description` summary alongside `input`;
do not pass any other fields.
Limits: 16 KiB total, ≤ 10 questions, ≤ 10 options per question, ≤ 1,000
characters per question, ≤ 200 per option.

## Asking well

- Ask the fewest independent, decision-relevant questions; make each
  answerable on its own.
- Put comparison tables, code snippets, or long background in a regular Markdown
  reply *before* calling `ask`, and keep each `Question:` line concise.
- `Allow custom: no` only when the options cover every valid answer.
- Never expose secrets or ask the user to repair tool syntax.
