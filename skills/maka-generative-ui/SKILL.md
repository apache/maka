---
name: maka-generative-ui
description: Render interactive inline UIs, dashboards, data charts, calculators, and forms inside Maka conversation messages using json-render spec blocks.
license: Apache-2.0
---

# Maka Generative UI

Use inline ```` ```spec ```` fences for interactive UIs, dashboards, GPU/Braille charts, sortable tables, calculators, forms, and engineering primitives (`FlowDiagram`, `SequenceTrace`, `BeforeAfter`, `WaterfallSpans`, `ExecutionSteps`) across Desktop, iOS, and Terminal without HTML/CSS/WebView. Prefer engineering primitives over long prose for flows, concurrency traces, diffs, latency breakdowns, and bug walkthroughs; skip ```` ```spec ```` for plain prose or tiny static tables.

**CLIENT-ONLY BOUNDARY:** Generated UIs run strictly locally in the conversation view and never send prompts or RPC calls back to the Agent or Host. Use only the built-in client actions below.

## Patch Format (RFC 6902 JSONL)

Emit one JSON Patch (`add`, `remove`, `replace`) per line inside ```` ```spec ````. Set `/root` first, then interleave `/elements/<key>` and `/state/...` patches for streaming:

```spec
{"op":"add","path":"/root","value":"main"}
{"op":"add","path":"/elements/main","value":{"type":"Card","props":{"title":"Overview"},"children":["list"]}}
{"op":"add","path":"/elements/list","value":{"type":"Stack","props":{"gap":"sm"},"repeat":{"statePath":"/items","key":"id"},"children":["item"]}}
{"op":"add","path":"/elements/item","value":{"type":"Text","props":{"text":{"$item":"title"}},"children":[]}}
{"op":"add","path":"/state/items","value":[]}
{"op":"add","path":"/state/items/0","value":{"id":"1","title":"First"}}
```

- Elements require `type` (from the 68-component catalog), `props`, and `children` (`[]` on leaves).
- Optional fields (`slots`, `visible`, `on`, `repeat`, `watch`, `sourceRef`) are siblings of `type`/`props`/`children`, never inside `props`.
- Every `children`/`slots` key needs an `/elements/<key>` entry. State paths use RFC 6901 JSON Pointers (`"/todos/0/title"`).

## State, Repeat & Expressions

Seed `/state` right after referencing elements (stream arrays one item per patch: `/state/items`, `/state/items/0`, ...) as the single source of truth.

- **Repeat:** `{ "repeat": { "statePath": "/items", "key": "id" } }` expands `children` per item. Use `{ "$item": "f" }`, `{ "$index": true }`, `{ "$bindItem": "f" }`; nested repeats accept `{ "statePath": { "$item": "subItems" } }` (or `""` for the item itself).
- **Dynamic props:** `{ "$state": "/p" }`, `{ "$bindState": "/p" }`, `{ "$bindItem": "f" }`, `{ "$cond": <c>, "$then": <v>, "$else": <v> }`, `{ "$template": "Hi ${/name} (${field})" }` (`${field}` checks repeat item then `/<field>`).
- **Directives (inside-out):**
  - `$format`: `"date"|"currency"|"number"|"percent"` + `value`, optional `locale|currency|notation|style|options|now` (`style: "relative"` for relative dates)
  - `$math`: `"add"|"subtract"|"multiply"|"divide"|"mod"|"min"|"max"|"round"|"floor"|"ceil"|"abs"`, `a?`, `b?` (unary uses `a`; div-by-zero -> `0`)
  - `$concat` (`[...]`), `$count`, `$truncate` (`length?`, `suffix?`), `$pluralize` (`zero?`, `one`, `other`), `$join` (`separator?`)
  - `$computed`: `"sum"|"avg"|"min"|"max"|"count"|"join"`, `args: { values, separator? }`

## Actions, `on`, `watch`, `visible` & Validation

Bind events in `on`: `{ "press": { "action": "<name>", "params": { ... } } }`. Params support `$state`, `$item` (item's absolute path), and `$index`.

- `setState` (`statePath, value`), `pushState` (`statePath, value, clearStatePath?`; `"$id"` = unique ID), `removeState` (`statePath, index`), `toggleState` (`statePath`), `resetState` (`statePath?`), `validateForm` (`statePath?`, default `"/formValidation"` -> `{ valid, errors }`), `copyText` (`text`).
- **`watch`:** Map of JSON Pointers to action bindings; fires on change (not initial render).
- **`visible`:** `{ "$state": "/p" }`, `{ "$state": "/p", "not": true }`, one comparison per object (`eq|neq|gt|gte|lt|lte`, optional `not`), `[a, b]` (AND), `$and`, `$or`, or `true|false`. Default tab: `{ "$or": [{ "$state": "/activeTab", "eq": "home" }, { "$state": "/activeTab", "not": true }] }`.
- **Validation (`checks`):** Requires `$bindState`/`$bindItem`. Built-ins: `required`, `email`, `url`, `numeric`, `minLength`, `maxLength`, `pattern`, `min`, `max`, `matches`/`equalTo`, `lessThan`/`greaterThan`, `requiredIf` (see `references/forms-and-actions.md`).

## Visual Craft & Provenance

- **Tight copy:** Titles <= 6 words, subtitles <= 12 words, node/step labels <= 4 words; keep prose paragraphs out of cards, metrics, and tables.
- **Restrained color & flat layout:** Lead with theme accent and neutrals; reserve green/amber/red for real status/delta semantics (no random rainbow colors across sibling tiles); avoid nested bordered cards.
- **`sourceRef`:** Optional `file` | `diff` | `session` | `tool` provenance (shapes in `references/engineering-primitives.md`) on cards, metrics, charts, or primitive items opens targets in Maka Stage.

## Component Catalog (68)

Read props/slots/events via `resource: { path: "<file>" }` (each fits in one call):

- **[Layout, Typography, Status & Data Display](references/layout-and-data.md)** (24):
  `Card`, `Stack`, `Grid`, `Box`, `Spacer`, `Newline`, `Separator`, `Divider` | `Heading`, `Text`, `Markdown`, `CodeBlock` | `Badge`, `StatusLine`, `Alert`, `Callout` | `Metric`, `KeyValue`, `Table`, `List`, `ListItem`, `Timeline`, `Progress`, `ProgressBar`
- **[Charts, Navigation, Overlays & Media](references/charts-and-overlays.md)** (21):
  `LineChart`, `AreaChart`, `BarChart`, `PieChart`, `ScatterChart`, `Heatmap`, `Sparkline` | `Tabs`, `TabContent`, `Accordion`, `Collapsible`, `Dialog`, `Drawer`, `Popover`, `Tooltip`, `Carousel` | `Image`, `Avatar`, `Skeleton`, `Spinner`, `EmptyState`
- **[Form Inputs, Validation & Actions](references/forms-and-actions.md)** (18):
  `Input`, `TextInput`, `Textarea`, `NumberInput`, `Select`, `MultiSelect`, `Checkbox`, `Radio`, `Switch`, `Slider` | `Button`, `ButtonGroup`, `Toggle`, `ToggleGroup`, `DropdownMenu`, `Pagination`, `ConfirmInput`, `Link`
- **[Engineering Cognitive Primitives & Source Provenance](references/engineering-primitives.md)** (5):
  `FlowDiagram`, `SequenceTrace`, `BeforeAfter`, `WaterfallSpans`, `ExecutionSteps`
