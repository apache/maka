# Layer 3 & Runtime Contract: Components and `UiContext.ui`

All Layer 3 primitives live in `@maka-agent/ui` and read active theme, icons, overlays, and accessibility state from the host runtime contract.

## 1. Unified Plugin Runtime Contract (`ds.runtime.plugin-ui-contract`, `rule`)

- Host roots register a single `UiRuntimeContract` (`UI_RUNTIME_CONTRACT_VERSION`) via `MakaUiProvider` / `registerHostUiRuntime` (backed by `getSharedUiRuntimeContext` and `createUiThemeAdapter`).
- First-party and third-party plugins import ONLY from `@maka-agent/ui` (and `@maka-agent/ui/tokens`) and read host services via:
  - `useResolvedTheme()` — live `ResolvedTheme` snapshot
  - `useUiRuntime()` — full runtime contract
  - `useUiOverlays()` — toasts, modal tracking, sidebar hover hold
  - `useUiIcon(name, props?)` / `<UiIcon name="..." />` — host vector icons
  - `useUiShared()` — `locale`, `isRtl`, `highContrast`, `reducedMotion`, `uiScale`, `isTouchIdiom`
- Never import private internals from `products/maka/workbench/app/`.

## 2. Orthogonal Button Primitives (`ds.component.orthogonal-button`, `rule`)

- Always import `Button` and `IconButton` from `@maka-agent/ui` (enforced by `scripts/ui-button-imports.mjs`).
- Compose two orthogonal axes via `resolveButtonRecipe`:
  - `emphasis`: `'primary' | 'default' | 'subtle' | 'quiet' | 'bare'`
  - `tone`: `'neutral' | 'danger'`
  - `size`: `'sm' | 'md'`
- Examples: destructive confirmation CTA uses `emphasis="primary" tone="danger"`; inline row delete uses `emphasis="quiet" tone="danger"`; dark sidebar icon uses `surface="canvas"`.
- `Button` intentionally does NOT enforce Single Primary CTA by itself — container-layer Task Patterns own that rule.

## 3. Selection Controls & Dedicated `selected` State (`ds.component.selected-vs-hover`, `rule`)

- Use `SegmentedControl` for view switches, `Select` for option dropdowns, and `Switch` for immediate boolean toggles.
- `resolveSegmentedRecipe` guarantees `selectedBackgroundColor` is strictly distinct from `hoverBackgroundColor`. Never reuse hover fill as the active/selected tab appearance.

## 4. Delayed Width-Locked Loading (`ds.component.delayed-loading`, `rule`)

- `Button`'s `loading` prop uses `useDelayedLoading` (`createDelayedLoadingController`): waits **300 ms** before showing a spinner (eliminating flash on fast actions) and holds for at least **500 ms** once visible (preventing flicker).
- While loading, the label stays mounted at `opacity: 0` with the spinner overlaid in place so button width never collapses or shifts neighboring controls.

## 5. Status Indicators, Badges & Chrome Ruler (`ds.component.status-and-badge-ruler`, `rule`)

- `StatusDot`: fixed `STATUS_DOT_SIZE` (`6 pt`, `STATUS_DOT_RADIUS = 3 pt`) with surface-aware `>= 3.0:1` contrast (`surface="canvas"` on dark rails).
- `Pill`: compact semantic status chips (`neutral | accent | success | warning | danger`).
- `Badge` + `BadgeAnchor`: canonical anchor offsets (`BADGE_ANCHOR_OFFSETS`) for `dot` and numeric `count` pills.
- Chrome ruler: panel headers align to `INSPECTOR_HEADER_HEIGHT` (`36 pt`) and header icon buttons align to `INSPECTOR_CONTROL_SIZE` (`28 x 28 pt`).

## 6. Layout, Inputs, Overlays & Feedback

- **Layout**: `Surface`, `Sheet`, `Section`, `ListRow` (with optional danger tone and inset `Divider`).
- **Inputs**: `TextField` with label, description, inline `error`, `invalid` border, leading/trailing slots, and `clearable` button.
- **Overlays**: `ModalDialog` (`size`, `role="dialog" | "alertdialog"`, `dismissOnBackdrop` defaulting to `false` to protect forms), `Popover`, `Menu` / `MenuItem` / `MenuSeparator`, `Tooltip`.
- **Feedback**: `Callout` (`info | warning | danger | success | neutral`, inline recovery actions) and `EmptyState`.
