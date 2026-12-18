# Charts, Navigation, Overlays & Media (21)

## Charts & Visualization (7)

- **LineChart**: `{ title?: string, data: Array<Record<string, unknown>>, xKey: string, series: Array<{ key: string, label?: string, color?: string }>, height?: number, curve?: "linear" | "monotone" | "step", dots?: boolean, grid?: boolean }` — Native GPU/Braille multi-series line chart. Provide data rows, `xKey` for x-axis labels/numbers, and `series` `[{ key, label?, color? }]`.
- **AreaChart**: `{ title?: string, data: Array<Record<string, unknown>>, xKey: string, series: Array<{ key: string, label?: string, color?: string }>, height?: number, curve?: "linear" | "monotone" | "step", stacked?: boolean }` — Native GPU/Braille filled area chart supporting single, multi-series, or stacked series.
- **BarChart**: `{ title?: string, data: Array<Record<string, unknown>>, xKey?: string, series?: Array<{ key: string, label?: string, color?: string }>, stacked?: boolean, height?: number, showValues?: boolean }` — Native bar chart. Accepts either simple `[{ label, value, color? }]` data or multi-series data with `xKey` and `series` `[{ key, label?, color? }]`.
- **PieChart**: `{ title?: string, data: Array<{ label: string, value: number, color?: string }>, donut?: boolean, height?: number }` — Native pie or donut chart with automatic legend and percentage breakdown.
- **ScatterChart**: `{ title?: string, data: Array<Record<string, unknown>>, xKey: string, yKey: string, labelKey?: string, sizeKey?: string, height?: number }` — 2D scatter or bubble plot for numeric `xKey` and `yKey` coordinates.
- **Heatmap**: `{ title?: string, xLabels: Array<string>, yLabels: Array<string>, values: Array<Array<number>>, height?: number }` — 2D matrix heatmap where `values[row][col]` maps to `yLabels[row]` and `xLabels[col]`.
- **Sparkline**: `{ data: Array<number>, width?: number, height?: number, color?: "accent" | "success" | "warning" | "danger" | "muted", label?: string }` — Compact inline trend sparkline for an array of numbers.

## Navigation & Overlays (9)

- **Tabs**: `{ tabs: Array<{ label: string, value: string, content?: string }>, defaultValue?: string, value?: string }` — Tabbed navigation container. Bind `value` with `{ "$bindState": "/tab" }` and place `TabContent` children (or named slots matching tab value, or inline `tab.content`). `[accepts children]` `[events: change]`
- **TabContent**: `{ value: string }` — Content panel inside `Tabs` shown only when its `value` matches the active tab. `[accepts children]`
- **Accordion**: `{ items: Array<{ title: string, content: string, value?: string }>, type?: "single" | "multiple", defaultOpen?: Array<number> }` — Expandable accordion sections with title and content.
- **Collapsible**: `{ title: string, defaultOpen?: boolean, open?: boolean }` — Disclosure container that folds and unfolds its child elements. `[accepts children]` `[events: change]`
- **Dialog**: `{ title: string, description?: string, openPath: string }` — Modal dialog controlled by boolean state at `openPath` (JSON Pointer, e.g. `"/dialogOpen"`). Open via a `Button` setting `openPath` to `true`. `[accepts children]`
- **Drawer**: `{ title: string, description?: string, openPath: string }` — Sheet overlay controlled by boolean state at `openPath` (JSON Pointer, e.g. `"/drawerOpen"`). `[accepts children]`
- **Popover**: `{ trigger: string, content?: string }` — Anchored popover button showing text content or child elements when pressed. `[accepts children]`
- **Tooltip**: `{ content: string, text?: string }` — Hover/focus hint attached to a text label or child element. `[accepts children]`
- **Carousel**: `{ items?: Array<{ title?: string, description?: string }> }` — Paged slide switcher stepping through items or child elements with Previous/Next controls. `[accepts children]`

## Media & Placeholders (5)

- **Image**: `{ src?: string, alt: string, width?: number, height?: number }` — Image with alt label and graceful fallback frame when offline or in terminal.
- **Avatar**: `{ name: string, src?: string, size?: "sm" | "md" | "lg" }` — Initials badge (or image) representing a person or service.
- **Skeleton**: `{ lines?: number, height?: number }` — Placeholder block indicating pending layout regions.
- **Spinner**: `{ label?: string }` — Compact activity indicator with optional label.
- **EmptyState**: `{ title: string, description?: string }` — Centered empty-state placeholder with title, optional description, and optional action children. `[accepts children]`
