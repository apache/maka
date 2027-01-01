/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { presetLooks, type Look, type LookId } from '../tokens/look.ts';

export type GallerySectionId =
  | 'overview'
  | 'foundations'
  | 'recipes'
  | 'components'
  | 'patterns'
  | 'antipatterns';

export type GalleryColorScheme = 'light' | 'dark';

export type SidebarPolarity = 'matched' | 'charcoal' | 'obsidian';

export type GalleryDensity = 'compact' | 'default' | 'comfortable';

export const GALLERY_DENSITY_SCALES: Record<GalleryDensity, number> = {
  compact: 0.92,
  default: 1,
  comfortable: 1.12,
};

export const SIDEBAR_POLARITY_COLORS: Record<Exclude<SidebarPolarity, 'matched'>, string> = {
  charcoal: '#333333',
  obsidian: '#101010',
};

export type GallerySectionMeta = {
  readonly id: GallerySectionId;
  readonly label: string;
  readonly layerBadge: string;
  readonly icon: string;
  readonly description: string;
};

export const GALLERY_SECTIONS: readonly GallerySectionMeta[] = [
  {
    id: 'overview',
    label: 'Overview',
    layerBadge: 'L1-L5',
    icon: 'grid',
    description:
      'Live 5-layer overview, preset Looks, and real-time per-surface WCAG contrast audit.',
  },
  {
    id: 'foundations',
    label: 'Foundations',
    layerBadge: 'L1',
    icon: 'palette',
    description:
      'Semantic palette swatches, WCAG contrast ratios, type scale, tabular-nums, and concentric radii.',
  },
  {
    id: 'recipes',
    label: 'Recipes & Surfaces',
    layerBadge: 'L2',
    icon: 'layers',
    description:
      '7-level surface hierarchy, state overlays, mixed-polarity chrome rails, and capsule fade.',
  },
  {
    id: 'components',
    label: 'Components',
    layerBadge: 'L3',
    icon: 'sliders',
    description:
      'Orthogonal Button matrix, Selection controls, TextField, Indicators, Overlays, and Feedback.',
  },
  {
    id: 'patterns',
    label: 'Task Patterns',
    layerBadge: 'L4',
    icon: 'sparkles',
    description:
      'All 7 interactive Task Patterns enforcing Single Primary CTA, width-lock, and focus invariants.',
  },
  {
    id: 'antipatterns',
    label: 'Decisions & Lab',
    layerBadge: 'L5',
    icon: 'shield',
    description:
      'Good vs. anti-pattern side-by-side verification fixtures linked directly to skills/maka-design.',
  },
];

export type GalleryScenarioMeta = {
  readonly id: string;
  readonly section: GallerySectionId;
  readonly title: string;
  readonly summary: string;
  readonly decisionIds: readonly string[];
  readonly exports: readonly string[];
};

export const GALLERY_SCENARIOS: readonly GalleryScenarioMeta[] = [
  {
    id: 'overview.design-system',
    section: 'overview',
    title: '5-Layer Design System Overview',
    summary:
      'Executive summary of Foundations, Recipes, Components, Task Patterns, and live WCAG audit.',
    decisionIds: ['ds.foundation.pure-theme-derivation', 'ds.recipe.surface-hierarchy'],
    exports: ['resolveTheme', 'presetLooks', 'auditThemeContrast', 'Surface'],
  },
  {
    id: 'foundation.surface-contrast',
    section: 'foundations',
    title: 'Per-Surface Contrast Matrix',
    summary:
      'Live contrast ratios for text, secondary, muted, and accentText across composited surfaces.',
    decisionIds: ['ds.foundation.pure-theme-derivation', 'ds.foundation.surface-contrast'],
    exports: ['auditThemeContrast', 'contrast', 'compositeSurfaceState', 'readableAcross'],
  },
  {
    id: 'foundation.concentric-radii',
    section: 'foundations',
    title: 'Concentric Radius Geometry',
    summary:
      'Live outer - inset radius derivation across Morandi, Default, Paper, and Terminal presets.',
    decisionIds: ['ds.recipe.concentric-radius'],
    exports: ['concentricRadius', 'outerConcentricRadius', 'capsuleRadius', 'resolveCornerRadius'],
  },
  {
    id: 'foundation.typography-ruler',
    section: 'foundations',
    title: 'Type Scale, tabular-nums & Chrome Ruler',
    summary:
      'Proportional line heights, aligned tabular counters, 36 pt headers, and 28x28 pt controls.',
    decisionIds: ['ds.foundation.typography-tabular-nums', 'ds.component.status-and-badge-ruler'],
    exports: [
      'FONT_SIZES',
      'proportionalLineHeight',
      'INSPECTOR_HEADER_HEIGHT',
      'INSPECTOR_CONTROL_SIZE',
    ],
  },
  {
    id: 'recipe.surface-hierarchy',
    section: 'recipes',
    title: '7-Level Surface Hierarchy',
    summary:
      'Nested canvas -> panel -> group -> sheet -> inline -> floating -> modal ladder with inset framing.',
    decisionIds: ['ds.recipe.surface-hierarchy', 'ds.recipe.concentric-radius'],
    exports: ['SURFACE_LEVELS', 'Surface', 'resolveSurfaceHierarchy', 'resolveSurfaceStyle'],
  },
  {
    id: 'recipe.mixed-polarity-chrome',
    section: 'recipes',
    title: 'Mixed-Polarity Chrome Sidebar',
    summary:
      'Dark #333333 / #101010 canvas rail paired with a light panel using surface="canvas" solving.',
    decisionIds: ['ds.recipe.mixed-polarity-chrome'],
    exports: ['sideMarkPalette', 'resolveSurfaceRecipe', 'Button', 'StatusDot', 'Pill', 'Divider'],
  },
  {
    id: 'recipe.capsule-fade',
    section: 'recipes',
    title: 'Look-Derived Translucent Capsule & Top Fade',
    summary:
      'Optional effect pairing alphaHex Look tint with full-height top clearance over scrolled content.',
    decisionIds: ['ds.effect.translucent-capsule-fade'],
    exports: ['alphaHex', 'withAlpha', 'Surface'],
  },
  {
    id: 'component.button-matrix',
    section: 'components',
    title: 'Orthogonal Button Emphasis x Tone Matrix',
    summary:
      'Primary, default, subtle, quiet, and bare buttons crossed with neutral and danger tones.',
    decisionIds: ['ds.component.orthogonal-button'],
    exports: ['Button', 'IconButton', 'resolveButtonRecipe'],
  },
  {
    id: 'component.selection-states',
    section: 'components',
    title: 'Selection Controls & Dedicated Selected Surface',
    summary:
      'SegmentedControl, Select, Switch, and TextField demonstrating strict selected vs. hover separation.',
    decisionIds: ['ds.component.selected-vs-hover'],
    exports: ['SegmentedControl', 'resolveSegmentedRecipe', 'Select', 'Switch', 'TextField'],
  },
  {
    id: 'component.delayed-loading',
    section: 'components',
    title: '300ms Delayed Width-Locked Loading',
    summary:
      'Interactive loading button preserving exact layout width with 300ms delay and 500ms min hold.',
    decisionIds: ['ds.component.delayed-loading'],
    exports: ['Button', 'useDelayedLoading', 'createDelayedLoadingController'],
  },
  {
    id: 'component.indicators-and-badges',
    section: 'components',
    title: '6 pt StatusDot, Pill, Badge & BadgeAnchor',
    summary:
      'Unified 6 pt status dots, semantic pills, and canonical dot/count badge anchor offsets.',
    decisionIds: ['ds.component.status-and-badge-ruler'],
    exports: [
      'StatusDot',
      'STATUS_DOT_SIZE',
      'Pill',
      'Badge',
      'BadgeAnchor',
      'BADGE_ANCHOR_OFFSETS',
    ],
  },
  {
    id: 'runtime.plugin-ui-contract',
    section: 'components',
    title: 'Unified Plugin Runtime Contract (UiContext.ui)',
    summary:
      'Zero workbench/app imports: components consume host theme, icons, overlays, and shared signals.',
    decisionIds: ['ds.runtime.plugin-ui-contract'],
    exports: [
      'MakaUiProvider',
      'useUiRuntime',
      'useResolvedTheme',
      'UiIcon',
      'UI_RUNTIME_CONTRACT_VERSION',
    ],
  },
  {
    id: 'pattern.settings-instant-and-draft',
    section: 'patterns',
    title: 'SettingsPattern (Instant vs. Draft)',
    summary:
      'Instant atomic toggles with rollback alongside draft forms with dirty bar and leave dialog.',
    decisionIds: ['ds.pattern.settings-instant-vs-draft'],
    exports: ['SettingsPattern', 'createSettingsController', 'resolveSettingsDirtyBarRecipe'],
  },
  {
    id: 'pattern.choice-approval',
    section: 'patterns',
    title: 'ChoiceApprovalPattern',
    summary:
      'Structured option selection with requireSelection gating and Single Primary CTA footer.',
    decisionIds: ['ds.pattern.choice-approval', 'ds.pattern.single-primary-cta'],
    exports: ['ChoiceApprovalPattern', 'toggleChoiceSelection', 'resolveChoiceOptionRecipe'],
  },
  {
    id: 'pattern.async-action-width-lock',
    section: 'patterns',
    title: 'AsyncActionPattern (Width Lock + Progress + Retry)',
    summary:
      'Determinate progress bar, width-locked loading button, and in-place danger Callout retry.',
    decisionIds: ['ds.pattern.async-action-width-lock', 'ds.component.delayed-loading'],
    exports: ['AsyncActionPattern', 'createAsyncActionController', 'resolveAsyncProgressRecipe'],
  },
  {
    id: 'pattern.destructive-undo-and-confirm',
    section: 'patterns',
    title: 'DestructiveActionPattern (Undo vs. Confirm)',
    summary:
      'Reversible immediate Undo recovery bar paired with irreversible Cancel-focused confirm modal.',
    decisionIds: ['ds.pattern.destructive-undo-vs-confirm'],
    exports: [
      'DestructiveActionPattern',
      'createDestructiveActionController',
      'isConcreteDestructiveVerb',
    ],
  },
  {
    id: 'pattern.collection-states',
    section: 'patterns',
    title: 'CollectionPattern (5 Collection States)',
    summary:
      'Interactive search, filter chips, populated counts, loading, error, empty, and filtered-empty.',
    decisionIds: ['ds.pattern.collection-and-inspector'],
    exports: ['CollectionPattern', 'resolveCollectionState', 'formatCollectionCount'],
  },
  {
    id: 'pattern.inspector-panel',
    section: 'patterns',
    title: 'InspectorPattern (Compact 36 pt Chrome)',
    summary: '36 pt header ruler, 28x28 pt controls, status indicator, and empty-group pruning.',
    decisionIds: ['ds.pattern.collection-and-inspector'],
    exports: ['InspectorPattern', 'filterVisibleInspectorGroups', 'INSPECTOR_HEADER_HEIGHT'],
  },
  {
    id: 'pattern.agent-activity',
    section: 'patterns',
    title: 'AgentActivityPattern (Live Statuses)',
    summary:
      'Canonical queued, running, needsDecision, failed, and completed execution cards with tabular timers.',
    decisionIds: ['ds.pattern.agent-activity-live'],
    exports: ['AgentActivityPattern', 'resolveAgentActivityMeta', 'resolveAgentActivityRecipe'],
  },
  {
    id: 'antipattern.single-primary-cta',
    section: 'antipatterns',
    title: 'Good vs. Anti-Pattern: Single Primary CTA',
    summary:
      'Live TaskPatternScope demoting a competing second primary button and reporting violation telemetry.',
    decisionIds: ['ds.pattern.single-primary-cta'],
    exports: ['TaskPatternScope', 'PatternActionBar', 'validateSinglePrimaryActions'],
  },
  {
    id: 'antipattern.hover-as-selected',
    section: 'antipatterns',
    title: 'Good vs. Anti-Pattern: Selected vs. Hover Tab',
    summary:
      'Side-by-side comparison of dedicated SegmentedControl thumb vs. ambiguous hover-fill active tab.',
    decisionIds: ['ds.component.selected-vs-hover'],
    exports: ['SegmentedControl', 'resolveSegmentedRecipe'],
  },
  {
    id: 'antipattern.low-contrast-muted',
    section: 'antipatterns',
    title: 'Good vs. Anti-Pattern: Per-Surface Muted Contrast',
    summary:
      'Compares surface-solved >= 4.5:1 muted tokens against naive opacity-dimmed failing text.',
    decisionIds: ['ds.foundation.surface-contrast'],
    exports: ['auditThemeContrast', 'contrast', 'readableAcross'],
  },
  {
    id: 'antipattern.vague-destructive-confirm',
    section: 'antipatterns',
    title: 'Good vs. Anti-Pattern: Concrete Destructive Verb',
    summary:
      'Contrasts concrete-verb Cancel-focused confirm + Undo path against vague "OK" modal confirmation.',
    decisionIds: ['ds.pattern.destructive-undo-vs-confirm'],
    exports: ['DestructiveActionPattern', 'isConcreteDestructiveVerb'],
  },
  {
    id: 'antipattern.jittering-numbers',
    section: 'antipatterns',
    title: 'Good vs. Anti-Pattern: tabular-nums Alignment',
    summary:
      'Compares stable tabular-nums telemetry rows against proportional shifting numeric digits.',
    decisionIds: ['ds.foundation.typography-tabular-nums'],
    exports: ['FONT_SIZES', 'formatCollectionCount'],
  },
];

export const GALLERY_SCENARIO_IDS: readonly string[] = GALLERY_SCENARIOS.map((s) => s.id);

export type GalleryReplayState = {
  readonly lookId: LookId;
  readonly scheme: GalleryColorScheme;
  readonly highContrast: boolean;
  readonly sidebarPolarity: SidebarPolarity;
  readonly density: GalleryDensity;
  readonly reducedMotion: boolean;
  readonly section: GallerySectionId;
};

export type GalleryCapturePreset = {
  readonly filename: string;
  readonly label: string;
  readonly state: GalleryReplayState;
};

export const GALLERY_CAPTURE_PRESETS: readonly GalleryCapturePreset[] = [
  {
    filename: '01-overview-paper-light.png',
    label: 'Paper Light — 5-Layer Overview & Live Contrast Audit',
    state: {
      lookId: 'paper',
      scheme: 'light',
      highContrast: false,
      sidebarPolarity: 'matched',
      density: 'default',
      reducedMotion: true,
      section: 'overview',
    },
  },
  {
    filename: '02-overview-obsidian-dark.png',
    label: 'Default Dark (Obsidian Chrome) — Dark Mode Overview',
    state: {
      lookId: 'default',
      scheme: 'dark',
      highContrast: false,
      sidebarPolarity: 'obsidian',
      density: 'default',
      reducedMotion: true,
      section: 'overview',
    },
  },
  {
    filename: '03-foundations-morandi-light.png',
    label: 'Morandi Light — Layer 1 Foundations & Concentric Radii',
    state: {
      lookId: 'morandi',
      scheme: 'light',
      highContrast: false,
      sidebarPolarity: 'matched',
      density: 'default',
      reducedMotion: true,
      section: 'foundations',
    },
  },
  {
    filename: '04-components-blueprint-light.png',
    label: 'Blueprint Light — Layer 3 Orthogonal Core Primitives',
    state: {
      lookId: 'blueprint',
      scheme: 'light',
      highContrast: false,
      sidebarPolarity: 'matched',
      density: 'default',
      reducedMotion: true,
      section: 'components',
    },
  },
  {
    filename: '05-patterns-interactive-default.png',
    label: 'Default Light — Layer 4 All 7 Interactive Task Patterns',
    state: {
      lookId: 'default',
      scheme: 'light',
      highContrast: false,
      sidebarPolarity: 'matched',
      density: 'default',
      reducedMotion: true,
      section: 'patterns',
    },
  },
  {
    filename: '06-mixed-sidebar-paper-charcoal.png',
    label: 'Paper Light + Charcoal Dark Sidebar (#333333) — Mixed Polarity & Recipes',
    state: {
      lookId: 'paper',
      scheme: 'light',
      highContrast: false,
      sidebarPolarity: 'charcoal',
      density: 'default',
      reducedMotion: true,
      section: 'recipes',
    },
  },
  {
    filename: '07-high-contrast-antipatterns.png',
    label: 'High Contrast (>= 7.0:1) — Layer 5 Good vs. Anti-Pattern Lab',
    state: {
      lookId: 'contrast',
      scheme: 'dark',
      highContrast: true,
      sidebarPolarity: 'obsidian',
      density: 'default',
      reducedMotion: true,
      section: 'antipatterns',
    },
  },
];

/**
 * Pure helper that derives the active Gallery Look, optionally overriding the
 * sidebar/canvas fill to demonstrate mixed-polarity chrome (e.g. dark #333333 or
 * #101010 navigation rail paired with a light Paper panel).
 */
export function resolveGalleryLook(
  lookId: LookId,
  scheme: GalleryColorScheme,
  sidebarPolarity: SidebarPolarity,
): Look {
  const base = presetLooks[lookId] ?? presetLooks.default;
  if (sidebarPolarity === 'matched') return base;
  const railColor = SIDEBAR_POLARITY_COLORS[sidebarPolarity];
  return {
    ...base,
    cssVars: {
      ...base.cssVars,
      [scheme]: {
        ...base.cssVars[scheme],
        card: railColor,
      },
    },
  };
}
