# Maka Generative UI Component Reference (63)

All components render natively on both Desktop (GPU) and Terminal (TUI). Every element object uses `{ "type": "<Name>", "props": { ... }, "children": [...] }`; optional element-level fields (`slots`, `visible`, `on`, `repeat`, `watch`) are siblings of `type`/`props`/`children`, not inside `props`.

## Layout & Containers (8)

- **Card**: `{ title?: string, description?: string, subtitle?: string, padding?: "none" | "sm" | "md" | "lg" }` — Elevated container grouping related content with optional title, description, and header/footer slots. `[accepts children; slots: header, footer]`
- **Stack**: `{ direction?: "vertical" | "horizontal", gap?: "none" | "xs" | "sm" | "md" | "lg" | number, align?: "start" | "center" | "end" | "stretch" | "baseline", justify?: "start" | "center" | "end" | "between" | "around", wrap?: boolean }` — Vertical or horizontal flex stack with configurable gap and alignment. `[accepts children]`
- **Grid**: `{ columns?: number, gap?: "none" | "xs" | "sm" | "md" | "lg" | number }` — Multi-column CSS/Taffy grid container (defaults to 2 columns, collapses cleanly on narrow terminals). `[accepts children]`
- **Box**: `{ direction?: "column" | "row", gap?: number, padding?: number, paddingX?: number, paddingY?: number, alignItems?: "flex-start" | "center" | "flex-end" | "stretch", justifyContent?: "flex-start" | "center" | "flex-end" | "space-between" | "space-around", bordered?: boolean, grow?: number }` — Low-level flex container with explicit padding, border, and flex grow. `[accepts children]`
- **Spacer**: `{ size?: number, flex?: boolean }` — Fixed spacing gap or flexible spring space inside a Stack or Box.
- **Newline**: `{ count?: number }` — Vertical line break spacing (count defaults to 1).
- **Separator**: `{ orientation?: "horizontal" | "vertical" }` — Thin visual rule separating sections or inline items.
- **Divider**: `{ title?: string, orientation?: "horizontal" | "vertical" }` — Section divider line with an optional centered title label.

## Typography & Content (4)

- **Heading**: `{ text: string, level?: "h1" | "h2" | "h3" | "h4" }` — Section heading (h1-h4).
- **Text**: `{ text: string, variant?: "body" | "caption" | "muted" | "lead" | "code", color?: "default" | "secondary" | "muted" | "accent" | "success" | "warning" | "danger", bold?: boolean, italic?: boolean, align?: "left" | "center" | "right", truncate?: boolean }` — Body, caption, or inline monospace text.
- **Markdown**: `{ content: string }` — Rich formatted Markdown block (lists, emphasis, inline code, tables).
- **CodeBlock**: `{ code: string, language?: string }` — Syntax-highlighted code block with copy and wrap actions.

## Status & Feedback (4)

- **Badge**: `{ text: string, variant?: "default" | "secondary" | "outline" | "info" | "success" | "warning" | "danger" | "destructive" }` — Compact status or category pill badge.
- **StatusLine**: `{ label: string, status?: "info" | "success" | "warning" | "error" | "pending", detail?: string }` — Single-line status indicator with semantic icon, label, and trailing detail.
- **Alert**: `{ title: string, description?: string, type?: "info" | "success" | "warning" | "error" | "default" | "destructive" }` — Prominent status banner with title and optional description.
- **Callout**: `{ type?: "info" | "tip" | "warning" | "important" | "caution", title?: string, content: string }` — Highlighted callout block with left accent border for tips, notes, or warnings.

## Data Display (8)

- **Metric**: `{ label: string, value: string | number, change?: string, trend?: "up" | "down" | "neutral", caption?: string, sparkline?: Array<number> }` — KPI stat tile displaying a primary value, label, optional delta/trend badge, caption, and mini sparkline.
- **KeyValue**: `{ label?: string, value?: string | number | boolean, items?: Array<{ key: string, value: string | number | boolean }>, striped?: boolean }` — Aligned key-value pair or list of key-value rows.
- **Table**: `{ columns: Array<string | { key: string, header: string, align?: "left" | "center" | "right", width?: number, sortable?: boolean }>, rows: Array<Array<unknown> | Record<string, unknown>>, caption?: string, sortable?: boolean, striped?: boolean }` — Structured data table supporting either `string[]` columns + 2D rows or `{ key, header }[]` columns + `object[]` rows, with optional client-side column sorting.
- **List**: `{ items?: Array<string>, ordered?: boolean, divided?: boolean }` — Ordered or bulleted list from string items or `ListItem` children. `[accepts children]`
- **ListItem**: `{ title: string, subtitle?: string, trailing?: string, leading?: string }` — Structured row inside a List with title, optional subtitle, leading marker, and trailing value. `[events: press]`
- **Timeline**: `{ items: Array<{ title: string, description?: string, time?: string, status?: "completed" | "active" | "pending" | "error" }> }` — Vertical chronological timeline of milestones, stages, or events.
- **Progress**: `{ value: number, max?: number, label?: string, showValue?: boolean, color?: "accent" | "success" | "warning" | "danger" }` — Horizontal progress bar (0 to `max`, default 100) with optional label and percentage.
- **ProgressBar**: `{ progress: number, total?: number, label?: string, color?: "accent" | "success" | "warning" | "danger" }` — Alias progress indicator supporting fraction (`0..1` when `total` is omitted and `progress <= 1`) or `progress`/`total`.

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

## Form Inputs & Controls (10)

- **Input**: `{ label?: string, value?: string, placeholder?: string, type?: "text" | "email" | "password" | "number" | "url" | "search", helperText?: string, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }>, validateOn?: "change" | "blur" | "submit" }` — Single-line text input. Bind `value` via `{ "$bindState": "/path" }` or `{ "$bindItem": "field" }`. `[events: change, blur, submit]`
- **TextInput**: `{ label?: string, value?: string, placeholder?: string, masked?: boolean, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }>, validateOn?: "change" | "blur" | "submit" }` — Single-line text field alias compatible with terminal/ink specs. `[events: change, blur, submit]`
- **Textarea**: `{ label?: string, value?: string, placeholder?: string, rows?: number, helperText?: string, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }>, validateOn?: "change" | "blur" | "submit" }` — Multi-line text editor bound via `{ "$bindState": "/path" }`. `[events: change, blur]`
- **NumberInput**: `{ label?: string, value?: number, min?: number, max?: number, step?: number, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }> }` — Numeric field with decrement/increment buttons and min/max/step clamping. `[events: change]`
- **Select**: `{ label?: string, value?: string, options: Array<string | { label: string, value: string, description?: string, disabled?: boolean }>, placeholder?: string, helperText?: string, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }> }` — Dropdown selector accepting `string[]` or `{ label, value, description? }[]` options. Bind `value` with `{ "$bindState": "/path" }`. `[events: change]`
- **MultiSelect**: `{ label?: string, value?: Array<string>, options: Array<string | { label: string, value: string, description?: string, disabled?: boolean }>, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }> }` — Multi-option selector toggling values inside a bound `string[]` state array. `[events: change]`
- **Checkbox**: `{ label: string, description?: string, checked?: boolean, disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }> }` — Boolean checkbox control. Bind `checked` with `{ "$bindState": "/path" }` or `{ "$bindItem": "done" }`. `[events: change]`
- **Radio**: `{ label?: string, value?: string, options: Array<string | { label: string, value: string, description?: string, disabled?: boolean }>, direction?: "vertical" | "horizontal", disabled?: boolean, checks?: Array<{ type: string, message: string, args?: Record<string, unknown> }> }` — Exclusive radio group bound via `{ "$bindState": "/path" }`. `[events: change]`
- **Switch**: `{ label: string, description?: string, checked?: boolean, disabled?: boolean }` — Immediate on/off toggle row. Bind `checked` with `{ "$bindState": "/path" }`. `[events: change]`
- **Slider**: `{ label?: string, value?: number, min?: number, max?: number, step?: number, unit?: string, disabled?: boolean }` — Interactive range slider with live value readout. Bind `value` with `{ "$bindState": "/path" }`. `[events: change]`

## Actions & Links (8)

- **Button**: `{ label: string, variant?: "primary" | "secondary" | "outline" | "ghost" | "danger", size?: "sm" | "md", disabled?: boolean }` — Action button triggering client actions on press (`setState`, `pushState`, `resetState`, `validateForm`, `copyText`). `[events: press]`
- **ButtonGroup**: `{ buttons?: Array<{ label: string, value: string, disabled?: boolean }>, selected?: string }` — Segmented button row either from `buttons[]` bound via `selected` or from `Button` children. `[accepts children]` `[events: change]`
- **Toggle**: `{ label: string, pressed?: boolean, disabled?: boolean }` — Two-state pressed toggle button. Bind `pressed` with `{ "$bindState": "/path" }`. `[events: change]`
- **ToggleGroup**: `{ items: Array<{ label: string, value: string }>, type?: "single" | "multiple", value?: string | Array<string> }` — Single or multi-value segmented toggle group. Bind `value` with `{ "$bindState": "/path" }`. `[events: change]`
- **DropdownMenu**: `{ label: string, value?: string, items: Array<{ label: string, value: string, disabled?: boolean }> }` — Popover action menu writing the chosen item value to bound `value` or firing `on.select`. `[events: select]`
- **Pagination**: `{ page?: number, totalPages: number }` — Page navigator (`1..totalPages`). Bind `page` with `{ "$bindState": "/page" }`. `[events: change]`
- **ConfirmInput**: `{ message: string, confirmLabel?: string, cancelLabel?: string, value?: boolean }` — Inline Yes/No confirmation prompt updating bound boolean value and firing `confirm`/`cancel` events. `[events: confirm, cancel]`
- **Link**: `{ label: string, href: string }` — External link opened through the workbench link handler (or firing client press actions). `[events: press]`
