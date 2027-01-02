---
name: maka-generative-ui
description: Render interactive inline UIs, dashboards, data charts, calculators, and forms inside Maka conversation messages using json-render spec blocks.
license: Apache-2.0
---

# Maka Generative UI

Use inline ```` ```spec ```` code fences to render interactive UIs, dashboards, native GPU/Braille charts, sortable tables, calculators, forms, and engineering cognitive primitives (`FlowDiagram`, `SequenceTrace`, `BeforeAfter`, `WaterfallSpans`, `ExecutionSteps`) directly in conversation messages on Desktop (GPU), iOS and Terminal (TUI) without HTML/CSS/WebView. Prefer engineering primitives over long explanatory prose for architecture flows, concurrency traces, before/after diffs, latency breakdowns, and step-by-step bug walkthroughs; skip ```` ```spec ```` for plain prose or tiny static tables.

**CLIENT-ONLY BOUNDARY:** Generated UIs run strictly locally in the conversation view and never send prompts or RPC calls back to the Agent or Host. Use only the built-in client actions below.

## Patch Format (RFC 6902 JSONL)

Emit one JSON Patch object (`add`, `remove`, `replace`) per line inside ```` ```spec ````. Set `/root` first, then interleave `/elements/<key>` and `/state/...` patches for progressive streaming:

```spec
{"op":"add","path":"/root","value":"main"}
{"op":"add","path":"/elements/main","value":{"type":"Card","props":{"title":"Overview"},"children":["list"]}}
{"op":"add","path":"/elements/list","value":{"type":"Stack","props":{"gap":"sm"},"repeat":{"statePath":"/items","key":"id"},"children":["item"]}}
{"op":"add","path":"/elements/item","value":{"type":"Text","props":{"text":{"$item":"title"}},"children":[]}}
{"op":"add","path":"/state/items","value":[]}
{"op":"add","path":"/state/items/0","value":{"id":"1","title":"First"}}
```

- Every element requires `type` (from the 68-component catalog below), `props`, and `children` (`[]` on leaves).
- Optional element fields (`slots`, `visible`, `on`, `repeat`, `watch`, `sourceRef`) are top-level siblings of `type`/`props`/`children`, not inside `props`.
- Every key in `children` or `slots` needs a matching `/elements/<key>` entry. State paths use RFC 6901 JSON Pointers (`"/todos/0/title"`), not dot notation.

## State, Repeat & Expressions

Seed `/state` right after referencing elements (stream arrays one item per patch: `/state/items`, `/state/items/0`, …) and treat `/state` as the single source of truth.

- **Repeat (`repeat`):** `{ "repeat": { "statePath": "/items", "key": "id" } }` expands a container's `children` per array item. Inside repeated children use `{ "$item": "field" }`, `{ "$index": true }`, and `{ "$bindItem": "field" }`. Nested lists inside an outer repeat accept `{ "statePath": { "$item": "subItems" } }` (or `""` for the enclosing item itself).
- **Dynamic props:** `{ "$state": "/path" }` (read), `{ "$bindState": "/path" }` / `{ "$bindItem": "field" }` (two-way form binding), `{ "$cond": <cond>, "$then": <v>, "$else": <v> }`, `{ "$template": "Hi ${/name} (${field})" }` (`${/path}` reads state; `${field}` reads repeat item then `/<field>`).
- **Directives (composable, resolved inside-out):**
  - `$format`: `{ "$format": "date"|"currency"|"number"|"percent", "value": ..., "locale"?: ..., "currency"?: ..., "notation"?: ..., "style"?: ..., "options"?: ..., "now"?: ... }` (`style: "relative"` for relative dates)
  - `$math`: `{ "$math": "add"|"subtract"|"multiply"|"divide"|"mod"|"min"|"max"|"round"|"floor"|"ceil"|"abs", "a"?: ..., "b"?: ... }` (unary uses `a`; divide-by-zero returns `0`)
  - `$concat`: `{ "$concat": [...] }`, `$count`: `{ "$count": ... }`, `$truncate`: `{ "$truncate": ..., "length"?: N, "suffix"?: "..." }`, `$pluralize`: `{ "$pluralize": ..., "zero"?: "...", "one": "...", "other": "..." }`, `$join`: `{ "$join": ..., "separator"?: "..." }`
  - `$computed`: `{ "$computed": "sum"|"avg"|"min"|"max"|"count"|"join", "args": { "values": ..., "separator"?: ... } }`

## Actions, `on`, `watch`, `visible` & Validation

Bind events in top-level `on`: `{ "press": { "action": "<name>", "params": { ... } } }`. Action params support `{ "$state": "/path" }`, `{ "$item": "field" }` (resolves to the item's absolute state path), and `{ "$index": true }`.

- `setState` (`{ statePath, value }`), `pushState` (`{ statePath, value, clearStatePath? }`; `"$id"` generates a unique ID), `removeState` (`{ statePath, index }`), `toggleState` (`{ statePath }`), `resetState` (`{ statePath? }`), `validateForm` (`{ statePath? }`, default `"/formValidation"` -> `{ valid, errors }`), `copyText` (`{ text }`).
- **Watch (`watch`):** Top-level map of JSON Pointers to action bindings; fires on value change (not initial render) for cascading resets.
- **Visible (`visible`):** `{ "$state": "/path" }`, `{ "$state": "/path", "not": true }`, one comparison op per object (`eq|neq|gt|gte|lt|lte`, optional `"not": true`), `[a, b]` (AND), `{ "$and": [...] }`, `{ "$or": [...] }`, or `true|false`. Default-active tab pattern: `{ "$or": [{ "$state": "/activeTab", "eq": "home" }, { "$state": "/activeTab", "not": true }] }`.
- **Validation (`checks`):** Requires `$bindState`/`$bindItem`. Built-ins: `required`, `email`, `url`, `numeric`, `minLength`, `maxLength`, `pattern`, `min`, `max`, `matches`/`equalTo`, `lessThan`/`greaterThan`, `requiredIf` (arg shapes in `references/forms-and-actions.md`).

## Visual Craft & Anti-Slop Rules

- **Concise density limits:** Card titles <= 6 words, subtitles <= 12 words, diagram node/step labels <= 4 words. Never pack multi-sentence prose paragraphs into cards, metrics, or tables.
- **Restrained semantic colors:** Lead with the theme accent and neutral surfaces. Reserve green/amber/red strictly for real pass/warning/error or speedup/regression semantics; never apply random rainbow colors across sibling tiles.
- **Flat hierarchy, no box-in-box clutter:** Let spacing, alignment, and subtle surface tint separate inner groups instead of nesting bordered cards inside bordered cards.
- **Engineering primitives first:** Reach for `FlowDiagram`, `SequenceTrace`, `BeforeAfter`, `WaterfallSpans`, and `ExecutionSteps` before writing wall-of-text explanations.
- **In-place provenance (`sourceRef`):** Attach optional `sourceRef` (`{ "kind": "file", "path": "...", "line": 42 }`, `{ "kind": "diff", "path": "..." }`, `{ "kind": "session", "sessionId": "..." }`, or `{ "kind": "tool", "toolName": "...", "summary": "..." }`) on cards, metrics, charts, diagram nodes, spans, or steps so clicks open the target directly in Maka Stage.

## Component Catalog (68)

Read exact props/slots/events on demand via `resource: { path: "<file>" }` (each reference fits in one call):

- **[Layout, Typography, Status & Data Display](references/layout-and-data.md)** (24):
  `Card`, `Stack`, `Grid`, `Box`, `Spacer`, `Newline`, `Separator`, `Divider` | `Heading`, `Text`, `Markdown`, `CodeBlock` | `Badge`, `StatusLine`, `Alert`, `Callout` | `Metric`, `KeyValue`, `Table`, `List`, `ListItem`, `Timeline`, `Progress`, `ProgressBar`
- **[Charts, Navigation, Overlays & Media](references/charts-and-overlays.md)** (21):
  `LineChart`, `AreaChart`, `BarChart`, `PieChart`, `ScatterChart`, `Heatmap`, `Sparkline` | `Tabs`, `TabContent`, `Accordion`, `Collapsible`, `Dialog`, `Drawer`, `Popover`, `Tooltip`, `Carousel` | `Image`, `Avatar`, `Skeleton`, `Spinner`, `EmptyState`
- **[Form Inputs, Validation & Actions](references/forms-and-actions.md)** (18):
  `Input`, `TextInput`, `Textarea`, `NumberInput`, `Select`, `MultiSelect`, `Checkbox`, `Radio`, `Switch`, `Slider` | `Button`, `ButtonGroup`, `Toggle`, `ToggleGroup`, `DropdownMenu`, `Pagination`, `ConfirmInput`, `Link`
- **[Engineering Cognitive Primitives & Source Provenance](references/engineering-primitives.md)** (5):
  `FlowDiagram`, `SequenceTrace`, `BeforeAfter`, `WaterfallSpans`, `ExecutionSteps`
