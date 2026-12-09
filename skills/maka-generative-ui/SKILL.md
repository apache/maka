---
name: maka-generative-ui
description: Render interactive inline UIs, dashboards, data charts, calculators, and forms inside Maka conversation messages using json-render spec blocks.
license: Apache-2.0
---

# Maka Generative UI

Use inline ```` ```spec ```` code fences in assistant replies to render interactive UIs, metrics dashboards, native GPU/Braille charts, sortable tables, calculators, and forms directly in the conversation stream on both Desktop (GPU) and Terminal (TUI). Maka renders specs natively without HTML, CSS, or a WebView; use ```` ```spec ```` for data charts, dashboards, metrics, and interactive controls, and ```` ```mermaid ```` for architecture or sequence diagrams. Skip ```` ```spec ```` for plain prose answers or tiny static tables.

**CLIENT-ONLY BOUNDARY:** Generated UIs run strictly locally inside the conversation view and do not send messages, prompts, or RPC calls back to the Agent or Host. Use only the built-in client actions listed below; do not invent server or agent actions.

## Patch Format (RFC 6902 JSONL)

Wrap JSONL patch lines (one JSON object per line: `add`, `remove`, or `replace`) in a ```` ```spec ```` fence. Set `/root` first, then emit `/elements/<key>` and `/state/...` patches interleaved so the UI populates progressively as it streams:

```spec
{"op":"add","path":"/root","value":"main"}
{"op":"add","path":"/elements/main","value":{"type":"Card","props":{"title":"Overview","description":"Live metrics and controls"},"children":["summary","list"]}}
{"op":"add","path":"/elements/summary","value":{"type":"Text","props":{"text":"Summary item"},"children":[]}}
{"op":"add","path":"/elements/list","value":{"type":"Stack","props":{"gap":"sm"},"repeat":{"statePath":"/items","key":"id"},"children":["item"]}}
{"op":"add","path":"/elements/item","value":{"type":"Text","props":{"text":{"$item":"title"}},"children":[]}}
{"op":"add","path":"/state/items","value":[]}
{"op":"add","path":"/state/items/0","value":{"id":"1","title":"First Item"}}
{"op":"add","path":"/state/items/1","value":{"id":"2","title":"Second Item"}}
```

### Element Structure

- Every element value requires `type` (from the 63-component catalog below), `props`, and `children` (`[]` on leaf elements).
- Optional element fields — `slots`, `visible`, `on`, `repeat`, and `watch` — are top-level siblings of `type`, `props`, and `children`, not nested inside `props`.
- Every key referenced in `children` or `slots` needs a matching entry under `/elements/<key>`, emitted alongside or right after its parent.
- State paths use RFC 6901 JSON Pointer syntax (e.g. `"/todos/0/title"`), not dot notation.

## State, Repeat, and Dynamic Expressions

Seed `/state` whenever elements read `$state`, `$bindState`, `$bindItem`, `$item`, `$index`, or `repeat`. Emit state patches right after the elements that reference them, streaming one patch per array item (`/state/items`, then `/state/items/0`, `/state/items/1`, …). Keep `/state` as the single source of truth instead of duplicating literal values in props.

- **Repeat (`repeat`):** `{ "repeat": { "statePath": "/items", "key": "id" } }` on a container renders the container once and expands its `children` per array item. Inside repeated children, use `{ "$item": "field" }`, `{ "$index": true }`, and `{ "$bindItem": "field" }`. For nested lists inside an outer repeat, use `{ "statePath": { "$item": "subItems" } }` (or `""` to repeat over the enclosing item itself).
- **Dynamic props:**
  - Read-only state: `{ "$state": "/path" }`
  - Two-way form binding: `{ "$bindState": "/path" }` (or `{ "$bindItem": "field" }` inside `repeat`)
  - Conditional value: `{ "$cond": <condition>, "$then": <value>, "$else": <value> }`
  - String interpolation: `{ "$template": "Items: ${/cart/count} (${name})" }` (`${/path}` reads state; `${field}` reads the current repeat item first, then `/<field>`)
- **Custom directives** (composable, resolved inside-out):
  - `{ "$format": "date" | "currency" | "number" | "percent", "value": ..., "locale"?: ..., "currency"?: ..., "notation"?: ..., "style"?: ..., "options"?: ..., "now"?: ... }` (`style: "relative"` formats relative dates)
  - `{ "$math": "add" | "subtract" | "multiply" | "divide" | "mod" | "min" | "max" | "round" | "floor" | "ceil" | "abs", "a"?: ..., "b"?: ... }` (unary ops use `a`; divide-by-zero returns `0`)
  - `{ "$concat": [...] }`, `{ "$count": ... }`, `{ "$truncate": ..., "length"?: N, "suffix"?: "..." }`, `{ "$pluralize": ..., "zero"?: "...", "one": "...", "other": "..." }`, `{ "$join": ..., "separator"?: "..." }`
  - Computed helpers: `{ "$computed": "sum" | "avg" | "min" | "max" | "count" | "join", "args": { "values": ..., "separator"?: ... } }`

## Built-In Actions, Events (`on`), Watchers (`watch`), and Visibility (`visible`)

Bind component events in top-level `on`: `{ "press": { "action": "<name>", "params": { ... } } }`. Action params support `{ "$state": "/path" }`, `{ "$item": "field" }` (resolves to the item's absolute state path), and `{ "$index": true }`.

- `setState` — `{ statePath: string, value: unknown }`
- `pushState` — `{ statePath: string, value: unknown, clearStatePath?: string }` (use `"$id"` inside `value` for auto-generated unique IDs)
- `removeState` — `{ statePath: string, index: number }`
- `toggleState` — `{ statePath: string }`
- `resetState` — `{ statePath?: string }` (restores all initial `/state`, or one subtree)
- `validateForm` — `{ statePath?: string }` (validates registered form fields with `checks` and writes `{ valid, errors }` to `statePath`, default `"/formValidation"`)
- `copyText` — `{ text: string }`

**Watchers (`watch`):** Top-level map of JSON Pointers to action bindings that fire whenever the watched value changes (not on initial render), useful for cascading resets such as clearing `/form/city` when `/form/country` changes.

**Visibility (`visible`):** Top-level condition on an element:
- `{ "$state": "/path" }` (truthy), `{ "$state": "/path", "not": true }` (falsy), or one comparison operator per object: `eq`, `neq`, `gt`, `gte`, `lt`, `lte` (any condition may include `"not": true`).
- Combine with `[condA, condB]` (implicit AND), `{ "$and": [...] }`, `{ "$or": [...] }`, or literal `true` / `false`.
- For default-active tabs before state is set: `{ "$or": [{ "$state": "/activeTab", "eq": "home" }, { "$state": "/activeTab", "not": true }] }`.

## Form Validation (`checks`)

Form controls accepting `checks` require two-way binding (`$bindState` or `$bindItem`) on their value/checked prop. Each check is `{ "type": "<name>", "message": "...", "args"?: { ... } }`.

Built-in types: `required`, `email`, `url`, `numeric`, `minLength` (`{ min }`), `maxLength` (`{ max }`), `pattern` (`{ pattern }`), `min` (`{ min }`), `max` (`{ max }`), `matches` / `equalTo` (`{ other: { "$state": "/path" } }`), `lessThan` / `greaterThan` (`{ other: { "$state": "/path" } }`), `requiredIf` (`{ field: { "$state": "/path" } }`).

## Component Catalog (63)

Use only component types from this catalog:

- **Layout (8):** `Card`, `Stack`, `Grid`, `Box`, `Spacer`, `Newline`, `Separator`, `Divider`
- **Typography & Content (4):** `Heading`, `Text`, `Markdown`, `CodeBlock`
- **Status & Feedback (4):** `Badge`, `StatusLine`, `Alert`, `Callout`
- **Data Display (8):** `Metric`, `KeyValue`, `Table`, `List`, `ListItem`, `Timeline`, `Progress`, `ProgressBar`
- **Charts (7):** `LineChart`, `AreaChart`, `BarChart`, `PieChart`, `ScatterChart`, `Heatmap`, `Sparkline`
- **Navigation & Overlays (9):** `Tabs`, `TabContent`, `Accordion`, `Collapsible`, `Dialog`, `Drawer`, `Popover`, `Tooltip`, `Carousel`
- **Media & Placeholders (5):** `Image`, `Avatar`, `Skeleton`, `Spinner`, `EmptyState`
- **Form Inputs & Controls (10):** `Input`, `TextInput`, `Textarea`, `NumberInput`, `Select`, `MultiSelect`, `Checkbox`, `Radio`, `Switch`, `Slider`
- **Actions & Links (8):** `Button`, `ButtonGroup`, `Toggle`, `ToggleGroup`, `DropdownMenu`, `Pagination`, `ConfirmInput`, `Link`

For exact prop types, variants, slots, and supported event names for each component, read [Component Reference](references/components.md) with `resource: { path: "references/components.md" }` (passing any returned `next` cursor back unchanged when paging).
