---
name: maka-design
description: Author, review, and verify Maka native UI with the 5-layer Maka Design System (@maka-agent/ui, UiContext.ui runtime contract, task patterns, Layer 5 design decisions, and the standalone Native UI Gallery).
license: Apache-2.0
---

# Maka Design System

Maka's UI architecture has five layers built on `@maka-agent/ui` and the host `UiContext.ui` runtime contract:

1. **Semantic Foundations** (`@maka-agent/ui/tokens`): Pure `resolveTheme(input: ResolveThemeInput = {})`, OKLab color derivation, per-surface contrast auditing, type scale, and motion tokens.
2. **Visual Recipes**: 7-level semantic `SURFACE_LEVELS` (`canvas -> panel -> group -> sheet -> inline -> floating -> modal`), state overlay layering, mixed-polarity chrome, and concentric corner radii (`outer - inset`).
3. **Components**: Orthogonal `Button` (`emphasis` x `tone`), `Surface`, `Section`, `ListRow`, `Switch`, `Select`, `SegmentedControl`, `TextField`, `ModalDialog`, `Popover`, `Menu`, `Tooltip`, `StatusDot`, `Pill`, `Badge`, `BadgeAnchor`, `EmptyState`, `Callout`.
4. **Task Patterns**: Container-level interaction flows enforcing Single Primary CTA and loading/focus invariants (`SettingsPattern`, `ChoiceApprovalPattern`, `AsyncActionPattern`, `DestructiveActionPattern`, `CollectionPattern`, `InspectorPattern`, `AgentActivityPattern`).
5. **Design Decisions** (this skill): Authoritative `rule` (universal invariants) vs. `effect` (optional look-dependent polish), code `signals`, `skip` conditions, and Gallery verification scenarios.

## Progressive Symptom Routing

Start from the symptom you observe or the surface you are building:

| Symptom or task | Decision IDs | Kind | Read next | Gallery scenarios |
| --- | --- | --- | --- | --- |
| Text or icons look washed out on cards, pills, or dark sidebars | `ds.foundation.surface-contrast`, `ds.recipe.mixed-polarity-chrome` | `rule` | [Foundations & Recipes](references/foundations-and-recipes.md) | `foundation.surface-contrast`, `recipe.mixed-polarity-chrome` |
| Nested corners look pinched or break in Morandi / Terminal presets | `ds.recipe.concentric-radius`, `ds.recipe.surface-hierarchy` | `rule` | [Foundations & Recipes](references/foundations-and-recipes.md) | `foundation.concentric-radii`, `recipe.surface-hierarchy` |
| Timers, token counters, or status columns jitter horizontally | `ds.foundation.typography-tabular-nums`, `ds.component.status-and-badge-ruler` | `rule` | [Foundations & Recipes](references/foundations-and-recipes.md) | `foundation.typography-ruler`, `component.indicators-and-badges` |
| Floating header capsule clashes with scrolled text | `ds.effect.translucent-capsule-fade` | `effect` | [Foundations & Recipes](references/foundations-and-recipes.md) | `recipe.capsule-fade` |
| Active tab looks like hover, or buttons fail `ui-button-imports` | `ds.component.orthogonal-button`, `ds.component.selected-vs-hover` | `rule` | [Components & Runtime](references/components-and-runtime.md) | `component.button-matrix`, `component.selection-states` |
| Spinner flashes on fast clicks or button width jumps | `ds.component.delayed-loading`, `ds.pattern.async-action-width-lock` | `rule` | [Components & Runtime](references/components-and-runtime.md) | `component.delayed-loading`, `pattern.async-action-width-lock` |
| Two primary buttons compete inside one card, footer, or modal | `ds.pattern.single-primary-cta` | `rule` | [Task Patterns](references/task-patterns.md) | `antipattern.single-primary-cta` |
| Building settings, approvals, deletions, lists, inspectors, or tool cards | `ds.pattern.settings-instant-vs-draft`, `ds.pattern.destructive-undo-vs-confirm`, `ds.pattern.choice-approval`, `ds.pattern.collection-and-inspector`, `ds.pattern.agent-activity-live` | `rule` | [Task Patterns](references/task-patterns.md) | `pattern.settings-instant-and-draft`, `pattern.destructive-undo-and-confirm`, `pattern.choice-approval`, `pattern.collection-states`, `pattern.inspector-panel`, `pattern.agent-activity` |
| Building a plugin UI without importing private `workbench/app/` files | `ds.runtime.plugin-ui-contract`, `ds.foundation.pure-theme-derivation` | `rule` | [Components & Runtime](references/components-and-runtime.md) | `runtime.plugin-ui-contract` |
| Reviewing a PR or verifying visual hierarchy before shipping | All decisions + anti-patterns | `rule` | [Anti-Patterns & Verification](references/anti-patterns-and-verification.md), [decisions.json](decisions.json) (bundled: `references/index.md`) | `overview.design-system`, `antipattern.single-primary-cta` |

## Core Decision Trees

- **Settings (`instant` vs `draft`)**: Atomic, low-risk toggle -> `SettingsPattern mode="instant"` (applies immediately, rolls back with inline notice on error). Coupled or validated fields (API keys, URLs, quotas) -> `SettingsPattern mode="draft"` (dirty bar + unsaved-leave modal that stays open with an inline `Callout` if Save & leave fails).
- **Destructive Actions (`undo` vs `confirm`)**: Reversible action (archive, hide, remove item from list) -> `DestructiveActionPattern path="undo"` (executes immediately + timed Undo bar). Irreversible deletion -> `DestructiveActionPattern path="confirm"` (`alertdialog`, initial focus locked on `Cancel`, bottom-right concrete danger verb validated by `isConcreteDestructiveVerb`; never `"OK"` or `"Confirm"`).
- **Buttons & Single Primary CTA**: Combine `emphasis` (`primary | default | subtle | quiet | bare`) orthogonally with `tone` (`neutral | danger`). Allow at most one `emphasis="primary"` per task container via `TaskPatternScope` / `PatternActionBar`.
- **Surfaces & Mixed Polarity**: Place flat lists on `panel`/`canvas`; frame interactive canvases in `sheet`/`group`. On dark sidebars paired with light panels, pass `surface="canvas"` to controls so contrast solves against `theme.surfaces.canvas`.

## Verification Loop

1. Launch the standalone native Gallery: `just gallery` (or `cargo run --locked -p maka-desktop-shell --example design_gallery`).
2. Inspect the linked Gallery scenario across presets (`default`, `paper`, `morandi`, `terminal`, `blueprint`, `contrast`), Light/Dark, High Contrast, and Mixed Dark Sidebar.
3. Run automated assertions: `node --test packages/maka-ui/tests/*.test.mjs` and QuickJS harness tests in `products/maka/workbench/tests/workbench_ui/`.
4. When loaded through Maka's `Skill` tool, read `references/index.md` (`resource: { path: "references/index.md" }`, generated at build time from [decisions.json](decisions.json)) for the complete machine-verified map of decision IDs, exported symbols, and Gallery scenario IDs; in a repository checkout, open [decisions.json](decisions.json) directly.
