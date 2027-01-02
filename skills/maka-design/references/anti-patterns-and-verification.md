# Anti-Patterns and Verification Workflow

Use this checklist during implementation and code review. Every anti-pattern maps to a live before/after fixture in the Standalone Native UI Gallery (`antipatterns` section).

## High-Signal Anti-Patterns

| Anti-pattern | Code signal (`signals`) | Fix (`@maka-agent/ui`) | Gallery scenario |
| --- | --- | --- | --- |
| Bare `nsh/base` Button | `import { Button } from 'nsh/base'` | Import `Button` / `IconButton` from `@maka-agent/ui` | `component.button-matrix` |
| Competing primary CTAs | Two `emphasis="primary"` buttons in one footer/card | Wrap in `TaskPatternScope` / `PatternActionBar`; demote secondary CTA to `default` or `quiet` | `antipattern.single-primary-cta` |
| Hover fill reused as selected tab | `selected && hoverBg` on tab headers | Use `SegmentedControl` or `resolveSegmentedRecipe` | `antipattern.hover-as-selected` |
| Low-contrast muted text on cards | `opacity: 0.5` or unchecked muted color on `sheet`/`group` | Use surface-solved tokens verified by `auditThemeContrast` | `antipattern.low-contrast-muted` |
| Dark sidebar missing `surface="canvas"` | Controls on `#333333`/`#101010` rail using panel foregrounds | Pass `surface="canvas"` on sidebar controls and dividers | `recipe.mixed-polarity-chrome` |
| Spinner width jump / fast-click flash | `{loading ? <Spinner /> : label}` with 0 ms delay | Use `Button` `loading` prop or `AsyncActionPattern` (300 ms delay + 500 ms hold) | `pattern.async-action-width-lock` |
| Modal for reversible action or vague `"OK"` delete | Confirmation modal on archive, or `confirmLabel="OK"` | Use `DestructiveActionPattern path="undo"` for reversible; concrete verb for `path="confirm"` | `antipattern.vague-destructive-confirm` |
| Jittering timers or counts | Live elapsed timer without `tabular-nums` | Apply `tabular-nums` font variant and `formatCollectionCount` | `antipattern.jittering-numbers` |
| Conflating empty vs. filtered-empty | `items.length === 0` renders first-run CTA while searching | Use `CollectionPattern` (`resolveCollectionState`) | `pattern.collection-states` |
| Private workbench imports in plugins | Relative imports into `products/maka/workbench/app/` | Depend only on `@maka-agent/ui` and `UiContext.ui` | `runtime.plugin-ui-contract` |

## Standalone Native UI Gallery

Launch the real native NSH / AppKit window directly (no browser simulation):

```bash
just gallery
# or explicitly:
cargo run --locked -p maka-desktop-shell --example design_gallery
```

Capture deterministic 2x Retina native AppKit screenshots for visual diffing and PR review:

```bash
cargo run --locked -p maka-desktop-shell --example design_gallery -- \
  --capture-dir /tmp/maka-ds-pr4-screenshots
```

Optional flags: `--section <overview|foundations|recipes|components|patterns|antipatterns>`, `--look <default|paper|morandi|terminal|blueprint|mono|bauhaus|brutalist|contrast>`, `--scheme <light|dark>`, `--high-contrast`, `--sidebar <matched|charcoal|obsidian>`, `--width <pt>`, `--height <pt>`.

## Automated Verification Suite

1. **Token, recipe, contrast & three-way skill drift tests**:
   `node --test packages/maka-ui/tests/*.test.mjs`
2. **TypeScript checks**:
   `cd packages/maka-ui && npx tsc --noEmit` and `node node_modules/typescript/bin/tsc -p products/maka/workbench/tsconfig.json`
3. **QuickJS headless NSH harness** (controlled clock, layout width-lock, focus, interactive patterns, Gallery smoke):
   `cargo test --locked -p maka-workbench --test workbench_ui maka_ui_`
4. **Bundled skill packaging & single-load verification**:
   `cargo test --locked -p maka-skills -p maka-skills-native`
