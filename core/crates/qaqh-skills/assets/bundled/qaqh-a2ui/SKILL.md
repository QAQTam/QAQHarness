---
name: qaqh-a2ui
description: Render and update native A2UI v1.0 interactive surfaces via the a2ui tool.
metadata:
  short-description: Native A2UI v1.0 grammar and catalog
---

# Native A2UI v1.0 (`a2ui`)

Call `a2ui` directly with `{"op": ...}` when presenting structured
dashboards, multi-tab comparisons, status/progress views, tables, or interactive native controls.
Never paste raw A2UI JSON into Markdown prose, and keep your prose reply brief instead of
repeating card contents verbatim. Invalid ops are rejected with a retryable hint and never shown
to the user.

## Progressive Streaming & Inline Placement

- **Top-down order for live streaming**: Place `rootId` and layout containers (`Card`, `Column`, `Row`, `Tabs`) FIRST in `components`, followed by child/leaf components in visual order. The renderer streams each closed component live as you generate it.
- **Inline prose anchor (optional)**: To place a surface card right inside a specific spot of your reply, put a standalone line `[[surface:<surfaceId>]]` in your final Markdown text (no JSON, only the `surfaceId`). If omitted, the surface falls back to its default slot right above the final reply.

## Operations (`op.type`)

1. `CreateSurface`: `{ "type": "CreateSurface", "surfaceId": "...", "catalogId": "qaqh.a2ui.v1", "rootId": "root", "components": [...], "dataModel": { ... }, "functions": [...] }` (`dataModel` and `functions` optional).
2. `UpdateComponents`: `{ "type": "UpdateComponents", "surfaceId": "...", "components": [...] }` (patches/adds components by `id`).
3. `UpdateDataModel`: `{ "type": "UpdateDataModel", "surfaceId": "...", "path": "/a/b", "value": ... }` (`value: null` or omitted deletes the key).
4. `DeleteSurface`: `{ "type": "DeleteSurface", "surfaceId": "..." }`.

## 14 Catalog Components (`{ "id": "...", "type": "...", ... }`)

- **Layout**:
  - `Column` / `Row`: `children: [id, ...]`, optional `gap: u16`, `align: "start"|"center"|"end"|"stretch"`
  - `Card`: `child: id`, optional `title`, `subtitle`
  - `List`: `children: [id, ...]`, optional `direction: "vertical"|"horizontal"`, `gap: u16`
  - `Tabs`: `tabs: [{ "id", "label", "child" }]`, optional `selectedIndex: "/path"`
  - `Divider`: optional `orientation: "horizontal"|"vertical"`
- **Display**:
  - `Text`: `text`, optional `variant: "body"|"heading"|"caption"|"code"`
  - `Badge`: `text`, optional `tone: "neutral"|"accent"|"ok"|"warn"|"bad"`
  - `Progress`: `value` (number or binding), optional `max`, `label`, `indeterminate: bool`
  - `Table`: `columns: [{ "key", "header", "weight"?: u16 }]`, plus `rowsPath: "/rows"` and/or static `rows: [{ ... }]`
- **Interactive**:
  - `Button`: `label`, optional `variant: "primary"|"secondary"|"danger"|"ghost"`, `disabled`, `action`
  - `TextField`: optional `value`, `label`, `placeholder`, `multiline: bool`, `disabled`, `onSubmit`
  - `CheckBox`: `label`, optional `checked`, `disabled`, `onChange`
  - `ChoicePicker`: `options: [{ "value", "label", "description"? }]`, optional `selected` (`[str]` or binding), `multiple: bool`, `label`, `disabled`, `onChange`

## Bindings, Actions & Hard Rules

- **Bindings**: String/bool/number/string-list props accept either a literal or `{ "path": "/rfc6901/pointer" }` (must start with `/`; escape `~` as `~0`, `/` as `~1`).
- **Actions**: `{ "name": "refresh", "context": { "id": { "path": "/selected" }, "mode": "fast" } }`. Optional `functions`: `[{ "name", "description", "allowedCallers": "agent"|"renderer"|"both" }]`.
- **Forbidden keys**: Never pass `theme`, `brand`, `branding`, `palette`, `css`, or `html` — the native renderer owns all styling.
- **Graph & budget**: Component graph must be acyclic and rooted at `rootId`; DataModel ≤ 256 KiB; keep text concise.

## Minimal Valid Example

```json
{
  "op": {
    "type": "CreateSurface",
    "surfaceId": "build-summary",
    "catalogId": "qaqh.a2ui.v1",
    "rootId": "root",
    "components": [
      { "id": "root", "type": "Card", "title": "Build Summary", "child": "body" },
      { "id": "body", "type": "Column", "gap": 8, "children": ["status", "tbl"] },
      { "id": "status", "type": "Badge", "text": { "path": "/status" }, "tone": "ok" },
      {
        "id": "tbl",
        "type": "Table",
        "columns": [
          { "key": "crate", "header": "Crate" },
          { "key": "passed", "header": "Passed" }
        ],
        "rowsPath": "/rows"
      }
    ],
    "dataModel": {
      "status": "All green",
      "rows": [{ "crate": "qaqh-gpui-session", "passed": 53 }]
    }
  }
}
```
