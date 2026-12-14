# Form Inputs, Validation & Actions (18)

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

## Form Validation (`checks`)

Controls using `checks` require `$bindState` or `$bindItem` on their value/checked prop. Each item is `{ "type": "<name>", "message": "...", "args"?: { ... } }`:
`required`, `email`, `url`, `numeric`, `minLength` (`{ min }`), `maxLength` (`{ max }`), `pattern` (`{ pattern }`), `min` (`{ min }`), `max` (`{ max }`), `matches` / `equalTo` (`{ other: { "$state": "/path" } }`), `lessThan` / `greaterThan` (`{ other: { "$state": "/path" } }`), `requiredIf` (`{ field: { "$state": "/path" } }`).
