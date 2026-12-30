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

# `@maka-agent/ui` — Maka Design System

A 5-layer native design system for Maka workbench surfaces, first-party plugins, and third-party plugins across desktop (AppKit / Direct2D / GTK4), web (`web-nsh`), terminal, and mobile.

## 5-Layer Architecture

| Layer | Module / Path | Responsibility |
| --- | --- | --- |
| **Layer 1 · Semantic Foundations** | `@maka-agent/ui/tokens` (`src/tokens/`) | Pure `resolveTheme(look, environment, accessibility)`, OKLab color math, per-surface contrast audit (`auditThemeContrast`), `FONT_SIZES`, `MOTION_TOKENS`, 9 preset `Look`s |
| **Layer 2 · Visual Recipes** | `@maka-agent/ui/tokens` (`src/tokens/recipes.ts`) | 7-level `SURFACE_LEVELS` (`canvas -> panel -> group -> sheet -> inline -> floating -> modal`), state overlays, mixed-polarity dark sidebar (`sideMarkPalette`), concentric radii (`concentricRadius`) |
| **Layer 3 · Core Components** | `@maka-agent/ui` (`src/components/`, `src/runtime/`) | Unified `UiContext.ui` (`MakaUiProvider`, `useResolvedTheme`, `UiIcon`), orthogonal `Button` / `IconButton`, `Surface`, `Section`, `ListRow`, `Switch`, `Select`, `SegmentedControl`, `TextField`, `ModalDialog`, `Popover`, `Menu`, `Tooltip`, `StatusDot`, `Pill`, `Badge`, `BadgeAnchor`, `Callout`, `EmptyState` |
| **Layer 4 · Task Patterns** | `@maka-agent/ui` (`src/patterns/`) | Container-enforced Single Primary CTA (`TaskPatternScope`, `PatternActionBar`) + all 7 task patterns: `SettingsPattern`, `ChoiceApprovalPattern`, `AsyncActionPattern`, `DestructiveActionPattern`, `CollectionPattern`, `InspectorPattern`, `AgentActivityPattern` |
| **Layer 5 · Design Decisions & Skill** | `skills/maka-design/` (bundled as `bundled:maka-design`) | Progressive symptom-to-decision routing, universal `rule` vs. optional `effect` taxonomy, code `signals` & `skip` conditions, build-time generated `references/index.md` from `decisions.json` |

## Standalone Native UI Gallery

Launch the real native NSH / AppKit desktop window (zero browser simulation) to interactively explore all 5 layers, 9 preset Looks, Light/Dark, High Contrast, Mixed-Polarity Dark Sidebar (`#333333` / `#101010`), density scaling, and Good vs. Anti-Pattern fixtures:

```bash
just gallery
# or directly:
cargo run --locked -p maka-desktop-shell --example design_gallery
```

Capture deterministic 2x Retina native AppKit PNG screenshots across representative views:

```bash
cargo run --locked -p maka-desktop-shell --example design_gallery -- \
  --capture-dir /tmp/maka-ds-pr4-screenshots
```

CLI options:

- `--section <overview|foundations|recipes|components|patterns|antipatterns>`
- `--look <default|mono|paper|morandi|terminal|blueprint|bauhaus|brutalist|contrast>`
- `--scheme <light|dark>`
- `--high-contrast`
- `--sidebar <matched|charcoal|obsidian>`
- `--density <compact|default|comfortable>`
- `--width <pt>` / `--height <pt>`
- `--capture-dir <dir>` (macOS AppKit 2x Retina screenshot batch mode)

## Verification

```bash
# Token, recipe, contrast, pattern, and three-way skill drift tests
node --test packages/maka-ui/tests/*.test.mjs

# TypeScript checks
cd packages/maka-ui && npx tsc --noEmit

# QuickJS headless NSH harness (Gallery + Task Patterns + Provider)
cargo test --locked -p maka-workbench --test workbench_ui maka_ui_

# Bundled maka-design skill tests
cargo test --locked -p maka-skills -p maka-skills-native
```
