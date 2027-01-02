<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Engineering Cognitive Primitives & Source Provenance

Use these 5 high-signal primitives instead of long prose when explaining architecture pipelines, concurrency/protocol traces, before/after refactors, latency bottlenecks, or step-by-step execution bugs.

## Optional `sourceRef` Provenance

Any `Card`, `Metric`, chart, or engineering primitive (as well as individual nodes, participants, steps, sides, or spans) accepts an optional `sourceRef`:

- File line: `{ "kind": "file", "path": "src/engine.rs", "line": 142, "label": "engine.rs:142" }`
- Diff view: `{ "kind": "diff", "path": "src/engine.rs", "line": 142, "side": "new" }`
- Side worker session: `{ "kind": "session", "sessionId": "<id>", "label": "Worker #2" }`
- Tool evidence overlay: `{ "kind": "tool", "toolName": "cargo test", "summary": "3 assertions failed", "detail": "..." }`

Clicking opens the referenced file line, diff, side session, or tool detail directly in Maka Stage without creating new routes.

## `FlowDiagram`

Directed flow with status semantics (`todo` | `doing` | `done` | `failed` | `changed` | `dim`), active edge highlight, and clickable nodes. Automatically switches to vertical layout in narrow panes.

- **Props:** `title?`, `subtitle?`, `direction?: "horizontal" | "vertical"`, `selected?`, `nodes: [{ id, label, detail?, badge?, status?, sourceRef? }]`, `edges?: [{ from, to, label?, active?, status? }]`, `sourceRef?`
- **Events:** `select`

## `SequenceTrace`

Call-sequence trace across participants with solid call arrows, dashed return arrows, red error steps, tabular durations, and clickable step provenance.

- **Props:** `title?`, `subtitle?`, `participants: [{ id, label, role?, sourceRef? }]`, `steps: [{ from, to, label, detail?, kind?: "call" | "return" | "async" | "error", durationMs?, sourceRef? }]`, `sourceRef?`

## `BeforeAfter`

Clean split comparison (auto-stacked on narrow widths) with subtle semantic red/green surfaces, avoiding box-in-box borders.

- **Props:** `title?`, `subtitle?`, `layout?: "split" | "stacked"`, `before`, `after`, `sourceRef?`
- **Side object:** `{ label?, badge?, summary?, code?, metrics?: [{ label, value }], items?: string[], sourceRef? }`

## `WaterfallSpans`

Performance latency waterfall with tabular ruler and optional translucent ghost baseline bars (`previousDurationMs`) showing optimization shrinkage and percentage deltas.

- **Props:** `title?`, `subtitle?`, `unit?` (default `"ms"`), `totalMs?`, `spans: [{ id?, label, detail?, startMs, durationMs, previousStartMs?, previousDurationMs?, status?: "ok" | "slow" | "error" | "improved" | "changed" | "dim", sourceRef? }]`, `sourceRef?`

## `ExecutionSteps`

Interactive step-by-step code & state trace with active-line highlight, changed-variable watch chips, and Previous/Next step controls.

- **Props:** `title?`, `subtitle?`, `code?` or `lines?`, `startLine?`, `step?`, `initialStep?`, `steps: [{ title, explanation?, activeLine?, highlightLines?, state?: [{ key, value, changed? }], badge?, status?, sourceRef? }]`, `sourceRef?`
- **Events:** `change`
