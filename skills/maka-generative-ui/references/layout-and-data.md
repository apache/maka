# Layout, Typography, Status & Data Display (24)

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
