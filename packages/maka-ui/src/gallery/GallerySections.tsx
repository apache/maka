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

import { Text, View, cleanup, signal, type JSX, type ViewStyle } from 'nsh';
import {
  AgentActivityPattern,
  AsyncActionPattern,
  BADGE_ANCHOR_OFFSETS,
  Badge,
  BadgeAnchor,
  Button,
  Callout,
  ChoiceApprovalPattern,
  CollectionPattern,
  DestructiveActionPattern,
  Divider,
  FONT_SIZES,
  fontFamilies,
  INSPECTOR_CONTROL_SIZE,
  INSPECTOR_HEADER_HEIGHT,
  IconButton,
  InspectorPattern,
  ListRow,
  ModalDialog,
  PatternActionBar,
  Pill,
  STATUS_DOT_SIZE,
  SURFACE_LEVELS,
  SegmentedControl,
  Select,
  SettingsPattern,
  StatusDot,
  Surface,
  Switch,
  TaskPatternScope,
  TextField,
  UI_RUNTIME_CONTRACT_VERSION,
  UiIcon,
  withAlpha,
  auditThemeContrast,
  capsuleRadius,
  concentricRadius,
  contrast,
  createSettingsController,
  isConcreteDestructiveVerb,
  lookIds,
  presetLooks,
  proportionalLineHeight,
  resolveCornerRadius,
  resolveOnSolidColor,
  resolveSegmentedRecipe,
  useResolvedTheme,
  useUiRuntime,
  useUiShared,
  type AgentActivityStatus,
  type ButtonEmphasis,
  type ButtonTone,
  type LookId,
  type SurfaceLevel,
} from '../index.ts';
import type { GallerySectionId, SidebarPolarity } from './scenarios.ts';

function ScenarioCard(props: {
  readonly id: string;
  readonly title: string;
  readonly subtitle: string;
  readonly decisionId: string;
  readonly kind?: 'rule' | 'effect';
  readonly badge?: string;
  readonly style?: ViewStyle;
  readonly children: JSX.Element;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const kind = () => props.kind ?? 'rule';

  return (
    <Surface
      level="sheet"
      bordered
      radius={{ kind: 'sheet' }}
      testID={`scenario-${props.id}`}
      style={{
        padding: 16,
        gap: 12,
        ...props.style,
      }}
    >
      <View style={{ gap: 4 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
            flexWrap: 'wrap',
          }}
        >
          <Text
            style={{
              fontSize: theme().typography.scaledFontSizes.body + 1,
              lineHeight: proportionalLineHeight(theme().typography.scaledFontSizes.body + 1),
              fontWeight: '600',
              color: theme().colors.text,
            }}
          >
            {props.title}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Pill
              label={kind() === 'effect' ? 'effect' : 'rule'}
              tone={kind() === 'effect' ? 'accent' : 'neutral'}
              size="sm"
            />
            {props.badge ? <Pill label={props.badge} tone="success" size="sm" /> : null}
          </View>
        </View>
        <Text
          style={{
            fontSize: theme().typography.scaledFontSizes.small,
            lineHeight: proportionalLineHeight(theme().typography.scaledFontSizes.small),
            color: theme().colors.secondary,
          }}
        >
          {props.subtitle}
        </Text>
        <View
          style={{
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            columnGap: 8,
            rowGap: 2,
          }}
        >
          <Text
            style={{
              fontSize: theme().typography.scaledFontSizes.caption,
              color: theme().colors.muted,
              fontFamily: fontFamilies.mono,
            }}
          >
            {props.id}
          </Text>
          <Text
            style={{
              fontSize: theme().typography.scaledFontSizes.caption,
              color: theme().colors.muted,
              fontFamily: fontFamilies.mono,
            }}
          >
            {props.decisionId}
          </Text>
        </View>
      </View>
      <Divider />
      {props.children}
    </Surface>
  );
}

function MetricTile(props: {
  readonly label: string;
  readonly value: string;
  readonly detail: string;
  readonly tone?: 'muted' | 'success' | 'warning' | 'danger' | 'accent';
}): JSX.Element {
  const theme = () => useResolvedTheme();
  return (
    <Surface
      level="group"
      bordered
      radius={{ kind: 'group' }}
      style={{ flex: 1, minWidth: 160, padding: 12, gap: 4 }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}>
        <Text
          style={{
            fontSize: theme().typography.scaledFontSizes.caption,
            color: theme().colors.muted,
          }}
        >
          {props.label}
        </Text>
        {props.tone ? <StatusDot tone={props.tone} /> : null}
      </View>
      <Text
        style={{
          fontSize: theme().typography.scaledFontSizes.title + 2,
          lineHeight: proportionalLineHeight(theme().typography.scaledFontSizes.title + 2),
          fontWeight: '700',
          color: theme().colors.text,
          fontVariant: ['tabular-nums'],
        }}
      >
        {props.value}
      </Text>
      <Text
        style={{
          fontSize: theme().typography.scaledFontSizes.caption,
          color: theme().colors.secondary,
        }}
      >
        {props.detail}
      </Text>
    </Surface>
  );
}

export function OverviewSection(props: {
  readonly lookId: () => LookId;
  readonly onSelectLook: (look: LookId) => void;
  readonly onNavigateSection: (section: GallerySectionId) => void;
  readonly sidebarPolarity: () => SidebarPolarity;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const audit = () => auditThemeContrast(theme());
  const minRatio = () => {
    const entries = audit().entries;
    if (entries.length === 0) return '—';
    const worst = entries.reduce((acc, cur) => (cur.ratio < acc.ratio ? cur : acc), entries[0]);
    return `${worst.ratio.toFixed(2)}:1`;
  };

  return (
    <View testID="gallery-section-overview" style={{ gap: 16 }}>
      <ScenarioCard
        id="overview.design-system"
        title="Maka Design System — 5-Layer Live Reference"
        subtitle="Real NSH / AppKit native rendering running production @maka-agent/ui tokens, recipes, primitives, and task patterns."
        decisionId="ds.foundation.pure-theme-derivation"
        badge={audit().pass ? 'WCAG PASS' : `${audit().failures.length} FAIL`}
      >
        <View style={{ flexDirection: 'row', gap: 12, flexWrap: 'wrap' }}>
          <MetricTile
            label="Active Look"
            value={`${props.lookId()} · ${theme().dark ? 'dark' : 'light'}`}
            detail={
              theme().highContrast
                ? 'High contrast (>= 7.0:1)'
                : `Sidebar: ${props.sidebarPolarity()}`
            }
            tone="accent"
          />
          <MetricTile
            label="Per-Surface Contrast"
            value={`${audit().entries.length - audit().failures.length}/${audit().entries.length}`}
            detail={`Worst pair ${minRatio()} (min ${theme().highContrast ? '7.0:1' : '4.5:1'})`}
            tone={audit().failures.length === 0 ? 'success' : 'danger'}
          />
          <MetricTile
            label="Outer / Inner Radius"
            value={`${resolveCornerRadius(theme().look, { kind: 'sheet' })} / ${concentricRadius(resolveCornerRadius(theme().look, { kind: 'sheet' }), 4)} pt`}
            detail="Concentric outer - inset"
            tone="muted"
          />
          <MetricTile
            label="Runtime Contract"
            value={`v${UI_RUNTIME_CONTRACT_VERSION}`}
            detail="Zero workbench/app imports"
            tone="success"
          />
        </View>

        <View style={{ gap: 8 }}>
          <Text
            style={{
              fontSize: theme().typography.scaledFontSizes.small,
              fontWeight: '600',
              color: theme().colors.text,
            }}
          >
            All 9 Preset Looks (click to switch live)
          </Text>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
            {lookIds.map((id) => {
              const palette = theme().dark
                ? presetLooks[id].cssVars.dark
                : presetLooks[id].cssVars.light;
              const selected = () => props.lookId() === id;
              return (
                <Button
                  testID={`overview-look-${id}`}
                  emphasis={selected() ? 'primary' : 'default'}
                  size="sm"
                  onPress={() => props.onSelectLook(id)}
                  style={{ gap: 8 }}
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <View
                      style={{
                        width: 12,
                        height: 12,
                        borderRadius: 6,
                        backgroundColor: palette.background,
                        borderWidth: 1,
                        borderColor: palette.foreground,
                      }}
                    />
                    <View
                      style={{
                        width: 8,
                        height: 8,
                        borderRadius: 4,
                        backgroundColor: palette.primary,
                      }}
                    />
                    <Text
                      style={{
                        fontSize: theme().typography.scaledFontSizes.small,
                        fontWeight: selected() ? '600' : '500',
                        color: selected()
                          ? resolveOnSolidColor(theme().colors.accent, theme()).foreground
                          : theme().colors.text,
                      }}
                    >
                      {id}
                    </Text>
                  </View>
                </Button>
              );
            })}
          </View>
        </View>
      </ScenarioCard>

      <View style={{ flexDirection: 'row', gap: 14, flexWrap: 'wrap' }}>
        {(
          [
            {
              layer: 'Layer 1',
              title: 'Semantic Foundations',
              section: 'foundations' as GallerySectionId,
              summary:
                'Pure resolveTheme, OKLab color derivation, per-surface WCAG contrast audit, type scale & tabular-nums.',
              cta: 'Inspect Foundations',
            },
            {
              layer: 'Layer 2',
              title: 'Visual Recipes & Surfaces',
              section: 'recipes' as GallerySectionId,
              summary:
                '7-level SURFACE_LEVELS ladder, mixed-polarity dark canvas rail, concentric radii, and capsule fade.',
              cta: 'Inspect Recipes',
            },
            {
              layer: 'Layer 3',
              title: 'Orthogonal Core Primitives',
              section: 'components' as GallerySectionId,
              summary:
                'Button emphasis x tone, SegmentedControl selected thumb, 300ms/500ms loading, 6 pt StatusDot & overlays.',
              cta: 'Inspect Components',
            },
            {
              layer: 'Layer 4',
              title: '7 Interactive Task Patterns',
              section: 'patterns' as GallerySectionId,
              summary:
                'Settings, ChoiceApproval, AsyncAction, DestructiveAction, Collection, Inspector, and AgentActivity.',
              cta: 'Try Task Patterns',
            },
            {
              layer: 'Layer 5',
              title: 'Design Decisions & Anti-Pattern Lab',
              section: 'antipatterns' as GallerySectionId,
              summary:
                'Bundled skills/maka-design with build-time generated index and good vs. anti-pattern live fixtures.',
              cta: 'Open Anti-Pattern Lab',
            },
          ] as const
        ).map((card) => (
          <Surface
            level="sheet"
            bordered
            radius={{ kind: 'sheet' }}
            style={{ flex: 1, minWidth: 280, padding: 14, gap: 8, justifyContent: 'space-between' }}
          >
            <View style={{ gap: 6 }}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                }}
              >
                <Pill label={card.layer} tone="accent" size="sm" />
                <StatusDot tone="success" />
              </View>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.body,
                  fontWeight: '600',
                  color: theme().colors.text,
                }}
              >
                {card.title}
              </Text>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.small,
                  lineHeight: proportionalLineHeight(theme().typography.scaledFontSizes.small),
                  color: theme().colors.secondary,
                }}
              >
                {card.summary}
              </Text>
            </View>
            <View style={{ flexDirection: 'row', justifyContent: 'flex-start' }}>
              <Button
                label={card.cta}
                emphasis="subtle"
                size="sm"
                trailingIcon="right"
                onPress={() => props.onNavigateSection(card.section)}
              />
            </View>
          </Surface>
        ))}
      </View>
    </View>
  );
}

export function FoundationsSection(): JSX.Element {
  const theme = () => useResolvedTheme();
  const audit = () => auditThemeContrast(theme());
  const counterTick = signal(1042);

  const surfaceChecks: readonly { level: SurfaceLevel; label: string }[] = [
    { level: 'panel', label: 'Panel · Workspace' },
    { level: 'sheet', label: 'Sheet · Card' },
    { level: 'group', label: 'Group · Well' },
    { level: 'canvas', label: 'Canvas · Rail' },
  ];

  return (
    <View testID="gallery-section-foundations" style={{ gap: 16 }}>
      <ScenarioCard
        id="foundation.surface-contrast"
        title="Per-Surface Contrast Matrix"
        subtitle="Foreground roles audited against actual composited surface fills (text, secondary, muted, accentText)."
        decisionId="ds.foundation.surface-contrast"
        badge={
          audit().pass ? `${audit().entries.length} pairs PASS` : `${audit().failures.length} FAIL`
        }
      >
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 12 }}>
          {surfaceChecks.map(({ level, label }) => {
            const recipe = () => theme().surfaces[level];
            const fgRoles = () => [
              { name: 'text', color: recipe().foregrounds.text },
              { name: 'secondary', color: recipe().foregrounds.secondary },
              { name: 'muted', color: recipe().foregrounds.muted },
              { name: 'accentText', color: recipe().foregrounds.accentText },
            ];
            return (
              <View
                style={{
                  flex: 1,
                  minWidth: 220,
                  backgroundColor: recipe().background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: recipe().border,
                  borderRadius: resolveCornerRadius(theme().look, { kind: 'group' }),
                  padding: 12,
                  gap: 8,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                  }}
                >
                  <Text
                    style={{
                      fontSize: theme().typography.scaledFontSizes.small,
                      fontWeight: '600',
                      color: recipe().foregrounds.text,
                    }}
                  >
                    {label}
                  </Text>
                  <Text
                    style={{
                      fontSize: theme().typography.scaledFontSizes.caption,
                      fontFamily: fontFamilies.mono,
                      color: recipe().foregrounds.muted,
                    }}
                  >
                    {recipe().background}
                  </Text>
                </View>
                {fgRoles().map((fg) => {
                  const ratio = contrast(fg.color, recipe().background);
                  const minTarget = theme().highContrast ? 7.0 : 4.5;
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                      }}
                    >
                      <Text
                        style={{
                          fontSize: theme().typography.scaledFontSizes.small,
                          color: fg.color,
                          fontWeight: fg.name === 'text' ? '600' : '400',
                        }}
                      >
                        {fg.name} ({fg.color})
                      </Text>
                      <Text
                        style={{
                          fontSize: theme().typography.scaledFontSizes.caption,
                          fontWeight: '600',
                          fontVariant: ['tabular-nums'],
                          color:
                            ratio >= minTarget ? recipe().foregrounds.text : theme().colors.danger,
                        }}
                      >
                        {ratio.toFixed(2)}:1
                      </Text>
                    </View>
                  );
                })}
              </View>
            );
          })}
        </View>
      </ScenarioCard>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="foundation.concentric-radii"
          title="Concentric Radius Geometry (outer - inset)"
          subtitle="Nested radii derive mathematically from the active Look's outer radius minus padding inset."
          decisionId="ds.recipe.concentric-radius"
          style={{ flex: 1, minWidth: 340 }}
        >
          {(() => {
            const outer = () => resolveCornerRadius(theme().look, { kind: 'floating' });
            const inset = 6;
            const inner = () => concentricRadius(outer(), inset);
            const innerMost = () => concentricRadius(inner(), 4);
            const progressR = capsuleRadius(12);
            return (
              <View style={{ gap: 12 }}>
                <View
                  testID="concentric-outer-box"
                  style={{
                    backgroundColor: theme().surfaces.floating.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    borderRadius: outer(),
                    padding: inset,
                  }}
                >
                  <View
                    testID="concentric-inner-box"
                    style={{
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                      borderRadius: inner(),
                      padding: 4,
                    }}
                  >
                    <View
                      style={{
                        backgroundColor: theme().surfaces.sheet.background,
                        borderRadius: innerMost(),
                        paddingHorizontal: 12,
                        paddingVertical: 10,
                        flexDirection: 'row',
                        justifyContent: 'space-between',
                        alignItems: 'center',
                      }}
                    >
                      <Text
                        style={{
                          fontSize: theme().typography.scaledFontSizes.small,
                          color: theme().colors.text,
                        }}
                      >
                        Outer {outer()} pt → Inset {inset} pt → Inner {inner()} pt → Leaf{' '}
                        {innerMost()} pt
                      </Text>
                      <Pill label="concentric" tone="accent" size="sm" />
                    </View>
                  </View>
                </View>

                <View style={{ gap: 4 }}>
                  <View style={{ flexDirection: 'row', justifyContent: 'space-between' }}>
                    <Text
                      style={{
                        fontSize: theme().typography.scaledFontSizes.caption,
                        color: theme().colors.secondary,
                      }}
                    >
                      12 pt progress bar uses capsuleRadius(12) = {progressR} pt
                    </Text>
                    <Text
                      style={{
                        fontSize: theme().typography.scaledFontSizes.caption,
                        color: theme().colors.muted,
                        fontVariant: ['tabular-nums'],
                      }}
                    >
                      68%
                    </Text>
                  </View>
                  <View
                    style={{
                      height: 12,
                      borderRadius: progressR,
                      backgroundColor: theme().surfaces.inline.background,
                      overflow: 'hidden',
                    }}
                  >
                    <View
                      style={{
                        width: '68%',
                        height: 12,
                        borderRadius: progressR,
                        backgroundColor: theme().colors.accent,
                      }}
                    />
                  </View>
                </View>
              </View>
            );
          })()}
        </ScenarioCard>

        <ScenarioCard
          id="foundation.typography-ruler"
          title="Type Scale, tabular-nums & 36 pt Chrome Ruler"
          subtitle="Proportional line heights, aligned tabular counters, and unified 36 pt header / 28x28 pt controls."
          decisionId="ds.foundation.typography-tabular-nums"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 8 }}>
            {(
              [
                ['title', 'Heading / Section Title', FONT_SIZES.title],
                ['body', 'Body / Interactive Copy', FONT_SIZES.body],
                ['small', 'Secondary Description', FONT_SIZES.small],
                ['caption', 'Caption / Telemetry Label', FONT_SIZES.caption],
              ] as const
            ).map(([key, sample, nominal]) => {
              const scaled = () => theme().typography.scaledFontSizes[key];
              return (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'baseline',
                    justifyContent: 'space-between',
                    gap: 8,
                  }}
                >
                  <Text
                    style={{
                      fontSize: scaled(),
                      lineHeight: proportionalLineHeight(scaled()),
                      fontWeight: key === 'title' ? '600' : '400',
                      color: key === 'caption' ? theme().colors.muted : theme().colors.text,
                    }}
                  >
                    {sample}
                  </Text>
                  <Text
                    style={{
                      fontSize: theme().typography.scaledFontSizes.caption,
                      color: theme().colors.muted,
                      fontVariant: ['tabular-nums'],
                    }}
                  >
                    {nominal}→{scaled().toFixed(1)} pt / lh {proportionalLineHeight(scaled())}
                  </Text>
                </View>
              );
            })}

            <Divider />

            <Surface
              level="group"
              bordered
              radius={{ kind: 'group' }}
              style={{
                height: INSPECTOR_HEADER_HEIGHT,
                paddingHorizontal: 10,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <StatusDot tone="accent" />
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.small,
                    fontWeight: '600',
                    color: theme().colors.text,
                  }}
                >
                  Unified {INSPECTOR_HEADER_HEIGHT} pt Header
                </Text>
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.caption,
                    color: theme().colors.muted,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  Tokens: {counterTick()}
                </Text>
              </View>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                <IconButton
                  icon="plus"
                  label="Increment counter"
                  size="sm"
                  emphasis="quiet"
                  onPress={() => counterTick.set(counterTick() + 137)}
                  style={{ width: INSPECTOR_CONTROL_SIZE, height: INSPECTOR_CONTROL_SIZE }}
                />
                <IconButton
                  icon="refresh"
                  label="Reset counter"
                  size="sm"
                  emphasis="quiet"
                  onPress={() => counterTick.set(1042)}
                  style={{ width: INSPECTOR_CONTROL_SIZE, height: INSPECTOR_CONTROL_SIZE }}
                />
              </View>
            </Surface>
          </View>
        </ScenarioCard>
      </View>
    </View>
  );
}

export function RecipesSection(props: {
  readonly sidebarPolarity: () => SidebarPolarity;
  readonly onChangeSidebarPolarity: (p: SidebarPolarity) => void;
}): JSX.Element {
  const theme = () => useResolvedTheme();

  return (
    <View testID="gallery-section-recipes" style={{ gap: 16 }}>
      <ScenarioCard
        id="recipe.surface-hierarchy"
        title="7-Level Semantic Surface Hierarchy"
        subtitle="Explicit luminance & elevation progression across all SURFACE_LEVELS without arbitrary hardcoded fills."
        decisionId="ds.recipe.surface-hierarchy"
      >
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 10 }}>
          {SURFACE_LEVELS.map((level, idx) => {
            const recipe = () => theme().surfaces[level];
            return (
              <Surface
                level={level}
                bordered
                radius={{ kind: 'group' }}
                style={{
                  flex: 1,
                  minWidth: 155,
                  padding: 12,
                  gap: 6,
                }}
              >
                <View
                  style={{
                    flexDirection: 'row',
                    justifyContent: 'space-between',
                    alignItems: 'center',
                  }}
                >
                  <Text
                    style={{
                      fontSize: theme().typography.scaledFontSizes.small,
                      fontWeight: '600',
                      color: recipe().foregrounds.text,
                    }}
                  >
                    {idx + 1}. {level}
                  </Text>
                  <StatusDot tone="accent" surface={level} />
                </View>
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.caption,
                    fontFamily: fontFamilies.mono,
                    color: recipe().foregrounds.muted,
                  }}
                >
                  {recipe().background}
                </Text>
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.caption,
                    color: recipe().foregrounds.secondary,
                  }}
                >
                  Elev {recipe().elevation} ·{' '}
                  {contrast(recipe().foregrounds.text, recipe().background).toFixed(1)}:1
                </Text>
              </Surface>
            );
          })}
        </View>
      </ScenarioCard>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="recipe.mixed-polarity-chrome"
          title="Mixed-Polarity Chrome (Dark Canvas Rail + Light Panel)"
          subtitle="Toggle Charcoal (#333333) or Obsidian (#101010) sidebar rails: surface='canvas' controls re-solve contrast automatically."
          decisionId="ds.recipe.mixed-polarity-chrome"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 12 }}>
            <SegmentedControl
              value={props.sidebarPolarity()}
              onChange={props.onChangeSidebarPolarity}
              options={[
                { value: 'matched', label: 'Matched Rail' },
                { value: 'charcoal', label: 'Charcoal #333333' },
                { value: 'obsidian', label: 'Obsidian #101010' },
              ]}
              size="sm"
            />
            <Surface
              level="canvas"
              bordered
              radius={{ kind: 'group' }}
              style={{ padding: 14, gap: 10 }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                }}
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <StatusDot tone="success" surface="canvas" />
                  <Text
                    style={{
                      fontSize: theme().typography.scaledFontSizes.small,
                      fontWeight: '600',
                      color: theme().surfaces.canvas.foregrounds.text,
                    }}
                  >
                    Active Canvas Rail ({theme().surfaces.canvas.background})
                  </Text>
                </View>
                <Pill label="surface=canvas" tone="accent" surface="canvas" size="sm" />
              </View>
              <Divider surface="canvas" />
              <View style={{ flexDirection: 'row', gap: 8, flexWrap: 'wrap' }}>
                <Button
                  label="New Chat"
                  emphasis="primary"
                  size="sm"
                  surface="canvas"
                  icon="plus"
                />
                <Button
                  label="Workspace"
                  emphasis="default"
                  size="sm"
                  surface="canvas"
                  icon="layers"
                />
                <Button
                  label="Archive"
                  emphasis="quiet"
                  size="sm"
                  surface="canvas"
                  icon="archive"
                />
                <Button
                  label="Remove"
                  emphasis="quiet"
                  tone="danger"
                  size="sm"
                  surface="canvas"
                  icon="trash"
                />
              </View>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  color: theme().surfaces.canvas.foregrounds.muted,
                  fontVariant: ['tabular-nums'],
                }}
              >
                Canvas text contrast:{' '}
                {contrast(
                  theme().surfaces.canvas.foregrounds.text,
                  theme().surfaces.canvas.background,
                ).toFixed(2)}
                :1 · Muted:{' '}
                {contrast(
                  theme().surfaces.canvas.foregrounds.muted,
                  theme().surfaces.canvas.background,
                ).toFixed(2)}
                :1
              </Text>
            </Surface>
          </View>
        </ScenarioCard>

        <ScenarioCard
          id="recipe.capsule-fade"
          title="Look-Derived Translucent Capsule & Top Clearance"
          subtitle="Optional visual effect: Look-derived translucent pill tint with 80 pt top fade clearance over scrolling rows."
          decisionId="ds.effect.translucent-capsule-fade"
          kind="effect"
          style={{ flex: 1, minWidth: 340 }}
        >
          <Surface
            level="panel"
            bordered
            radius={{ kind: 'group' }}
            style={{ padding: 12, gap: 10 }}
          >
            <View
              style={{
                alignItems: 'center',
                paddingVertical: 6,
                backgroundColor: theme().highContrast
                  ? theme().surfaces.panel.background
                  : withAlpha(theme().surfaces.panel.background, 0.9),
              }}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                  paddingHorizontal: 14,
                  paddingVertical: 6,
                  borderRadius: capsuleRadius(30),
                  backgroundColor: theme().highContrast
                    ? theme().surfaces.floating.background
                    : withAlpha(theme().surfaces.floating.background, 0.86),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                }}
              >
                <StatusDot tone="accent" />
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.small,
                    fontWeight: '600',
                    color: theme().colors.text,
                  }}
                >
                  Look-Derived Floating Capsule
                </Text>
                <Pill label="80 pt clearance" tone="neutral" size="sm" />
              </View>
            </View>
            <Text
              style={{
                fontSize: theme().typography.scaledFontSizes.caption,
                color: theme().colors.secondary,
              }}
            >
              Derived via withAlpha(theme.surfaces.floating.background, 0.86) — adapts cleanly to
              Paper, Blueprint, Morandi, and automatically falls back to opaque fills in High
              Contrast mode.
            </Text>
          </Surface>
        </ScenarioCard>
      </View>
    </View>
  );
}

export function ComponentsSection(): JSX.Element {
  const theme = () => useResolvedTheme();
  const runtime = useUiRuntime();
  const shared = useUiShared();
  const segValue = signal<'design' | 'code' | 'audit'>('design');
  const selectValue = signal<string | null>('paper');
  const switchChecked = signal(true);
  const textValue = signal('https://api.maka.local/v1');
  const loadingDemo = signal(false);
  const modalOpen = signal(false);

  const segRecipe = () => resolveSegmentedRecipe(theme(), { size: 'md' });
  const emphases: readonly ButtonEmphasis[] = ['primary', 'default', 'subtle', 'quiet', 'bare'];
  const tones: readonly ButtonTone[] = ['neutral', 'danger'];

  return (
    <View testID="gallery-section-components" style={{ gap: 16 }}>
      <ScenarioCard
        id="component.button-matrix"
        title="Orthogonal Button Matrix (emphasis x tone)"
        subtitle="Visual emphasis is strictly decoupled from semantic tone. Zero bare nsh/base Button imports."
        decisionId="ds.component.orthogonal-button"
      >
        <View style={{ gap: 10 }}>
          {tones.map((tone) => (
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
              <Text
                style={{
                  width: 64,
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.muted,
                }}
              >
                {tone}
              </Text>
              {emphases.map((emphasis) => (
                <Button
                  testID={`btn-matrix-${tone}-${emphasis}`}
                  label={emphasis}
                  emphasis={emphasis}
                  tone={tone}
                  size="md"
                  icon={
                    tone === 'danger' ? 'trash' : emphasis === 'primary' ? 'sparkles' : undefined
                  }
                />
              ))}
            </View>
          ))}
          <Divider />
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <Text
              style={{
                width: 64,
                fontSize: theme().typography.scaledFontSizes.caption,
                fontWeight: '600',
                color: theme().colors.muted,
              }}
            >
              icons
            </Text>
            <IconButton icon="plus" emphasis="primary" label="Add item" />
            <IconButton icon="search" emphasis="default" label="Search" />
            <IconButton icon="settings" emphasis="subtle" label="Settings" />
            <IconButton icon="refresh" emphasis="quiet" label="Refresh" />
            <IconButton icon="trash" emphasis="quiet" tone="danger" label="Delete" />
          </View>
        </View>
      </ScenarioCard>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="component.selection-states"
          title="Selection Controls & Dedicated Selected Surface"
          subtitle="SegmentedControl selected thumb is guaranteed distinct from hover fill across every Look."
          decisionId="ds.component.selected-vs-hover"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 12 }}>
            <SegmentedControl
              value={segValue()}
              onChange={(v) => segValue.set(v)}
              options={[
                { value: 'design', label: 'Design', count: 5 },
                { value: 'code', label: 'Code', count: 19 },
                { value: 'audit', label: 'Audit', count: 0 },
              ]}
            />
            <Text
              style={{
                fontSize: theme().typography.scaledFontSizes.caption,
                fontFamily: fontFamilies.mono,
                color: theme().colors.muted,
              }}
            >
              selected={segRecipe().selectedBackgroundColor} !== hover=
              {segRecipe().hoverBackgroundColor}
            </Text>
            <Select
              value={selectValue()}
              onChange={(v) => selectValue.set(v)}
              options={[
                { value: 'paper', label: 'Paper Editorial', detail: 'Warm serif surface' },
                {
                  value: 'morandi',
                  label: 'Morandi Studio',
                  detail: 'Soft concentric 12 pt radius',
                },
                { value: 'blueprint', label: 'Blueprint Grid', detail: 'Technical monospace' },
              ]}
            />
            <Switch
              checked={switchChecked()}
              onChange={(next) => switchChecked.set(next)}
              label="Instant telemetry preview"
              description="Atomic boolean toggle using immediate Switch semantics."
            />
            <TextField
              label="Gateway Endpoint"
              value={textValue()}
              onChange={(next) => textValue.set(next)}
              clearable
              description="Clearable TextField with inline validation feedback."
              error={textValue().trim().length === 0 ? 'Endpoint URL is required' : undefined}
            />
          </View>
        </ScenarioCard>

        <View style={{ flex: 1, minWidth: 340, gap: 16 }}>
          <ScenarioCard
            id="component.delayed-loading"
            title="300ms Delayed Width-Locked Loading"
            subtitle="Toggle loading: label stays mounted at opacity 0 so width never collapses."
            decisionId="ds.component.delayed-loading"
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
              <Button
                testID="gallery-delayed-loading-btn"
                label="Publish Design Tokens"
                emphasis="primary"
                loading={loadingDemo()}
                onPress={() => loadingDemo.set(true)}
              />
              <Button
                testID="gallery-delayed-loading-toggle"
                label={loadingDemo() ? 'Stop Loading' : 'Simulate Loading'}
                emphasis="default"
                size="sm"
                onPress={() => loadingDemo.set(!loadingDemo())}
              />
            </View>
          </ScenarioCard>

          <ScenarioCard
            id="component.indicators-and-badges"
            title="6 pt StatusDot, Pill, Badge & Feedback"
            subtitle="Unified 6 pt status dots, canonical BadgeAnchor offsets, Callout, and ModalDialog."
            decisionId="ds.component.status-and-badge-ruler"
          >
            <View style={{ gap: 10 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <StatusDot tone="accent" />
                <StatusDot tone="success" />
                <StatusDot tone="warning" />
                <StatusDot tone="danger" />
                <StatusDot tone="muted" ring />
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.caption,
                    color: theme().colors.muted,
                  }}
                >
                  {STATUS_DOT_SIZE} pt canonical status dots
                </Text>
              </View>
              <View
                style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}
              >
                <Pill label="Neutral" tone="neutral" size="sm" />
                <Pill label="Accent" tone="accent" size="sm" />
                <Pill label="Success" tone="success" size="sm" />
                <Pill label="Warning" tone="warning" size="sm" />
                <Pill label="Danger" tone="danger" size="sm" />
              </View>

              <View
                style={{ flexDirection: 'row', alignItems: 'center', gap: 16, flexWrap: 'wrap' }}
              >
                <BadgeAnchor kind="dot" badge={<Badge dot tone="danger" />}>
                  <IconButton icon="bell" emphasis="default" label="Notifications" />
                </BadgeAnchor>
                <BadgeAnchor kind="count" badge={<Badge count={12} tone="accent" />}>
                  <IconButton icon="layers" emphasis="default" label="Tasks" />
                </BadgeAnchor>
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.caption,
                    color: theme().colors.muted,
                  }}
                >
                  Dot ({BADGE_ANCHOR_OFFSETS.dot.top}/{BADGE_ANCHOR_OFFSETS.dot.end}) · Count (
                  {BADGE_ANCHOR_OFFSETS.count.top}/{BADGE_ANCHOR_OFFSETS.count.end})
                </Text>
                <Button
                  testID="gallery-open-modal-btn"
                  label="Preview Modal"
                  emphasis="subtle"
                  size="sm"
                  onPress={() => modalOpen.set(true)}
                />
              </View>

              <Callout
                tone="info"
                title="In-place contextual guidance"
                message="Callouts keep recovery actions beside the affected control instead of vanishing in toasts."
              />
            </View>
          </ScenarioCard>

          <ScenarioCard
            id="runtime.plugin-ui-contract"
            title="Unified Plugin Runtime Contract (UiContext.ui)"
            subtitle="Gallery consumes @maka-agent/ui + MakaUiProvider exclusively — zero workbench/app internals."
            decisionId="ds.runtime.plugin-ui-contract"
          >
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 10,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <UiIcon name="shield" size={16} color={theme().colors.accentText} />
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.small,
                    color: theme().colors.text,
                  }}
                >
                  Contract v{runtime.contractVersion} · Locale {shared.locale()} · Scale{' '}
                  {shared.uiScale().toFixed(2)}x
                </Text>
              </View>
              <Pill label="Standalone Host" tone="success" size="sm" />
            </View>
          </ScenarioCard>
        </View>
      </View>

      <ModalDialog
        open={modalOpen()}
        size="sm"
        title="Adaptive ModalDialog"
        description="Form-safe backdrop (dismissOnBackdrop=false by default) with semantic modal surface."
        onCancel={() => modalOpen.set(false)}
        footer={
          <PatternActionBar
            actions={[
              {
                id: 'close',
                label: 'Close',
                emphasis: 'default',
                onPress: () => modalOpen.set(false),
              },
              {
                id: 'ack',
                label: 'Acknowledge',
                emphasis: 'primary',
                onPress: () => modalOpen.set(false),
              },
            ]}
          />
        }
      >
        <Text
          style={{
            fontSize: theme().typography.scaledFontSizes.small,
            color: theme().colors.secondary,
          }}
        >
          Modals sit on SURFACE_LEVELS.modal with automatic overlay tracking via
          UiContext.ui.overlays.
        </Text>
      </ModalDialog>
    </View>
  );
}

export type PatternsSectionProps = {
  readonly registerLeaveGuard?: (guard: ((onProceed: () => void) => boolean) | null) => void;
};

export function PatternsSection(props: PatternsSectionProps = {}): JSX.Element {
  const theme = () => useResolvedTheme();
  const audit = () => auditThemeContrast(theme());

  // 1. SettingsPattern (instant + draft)
  const instantEnabled = signal(true);
  const draftState = signal({
    value: 'maka-default-model',
    dirty: false,
    saving: false,
    error: null as string | null,
    rolledBack: false,
    leavePromptOpen: false,
  });
  let shouldFailSave = false;
  const draftCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'maka-default-model',
    onSave: async () => {
      if (shouldFailSave) {
        shouldFailSave = false;
        throw new Error('Gateway rejected configuration');
      }
    },
    onChange: (snap) => draftState.set({ ...snap }),
  });
  props.registerLeaveGuard?.((onProceed) => draftCtrl.requestLeave(onProceed));
  cleanup(() => {
    props.registerLeaveGuard?.(null);
  });

  // 2. ChoiceApprovalPattern
  const selectedChoices = signal<readonly string[]>(['sandbox']);
  const approvalOutcome = signal('pending');

  // 3. AsyncActionPattern
  let asyncFailFirst = true;
  let disposed = false;
  const asyncTimers = new Set<ReturnType<typeof setTimeout>>();
  const waitMs = (ms: number): Promise<boolean> =>
    new Promise((resolve) => {
      if (disposed) {
        resolve(false);
        return;
      }
      const handle = setTimeout(() => {
        asyncTimers.delete(handle);
        resolve(!disposed);
      }, ms);
      asyncTimers.add(handle);
    });
  cleanup(() => {
    disposed = true;
    for (const handle of asyncTimers) {
      clearTimeout(handle);
    }
    asyncTimers.clear();
  });
  const asyncLog = signal('idle');

  // 4. DestructiveActionPattern
  const archiveState = signal<'idle' | 'undo-active' | 'committed'>('idle');
  const deletedCount = signal(0);

  // 5. CollectionPattern
  const searchQuery = signal('');
  const activeFilter = signal('all');
  const collectionForceMode = signal<'live' | 'empty' | 'loading' | 'error'>('live');
  const items = [
    { id: '1', name: 'Paper Editorial', tag: 'light', detail: 'Warm serif reading Look' },
    { id: '2', name: 'Morandi Studio', tag: 'light', detail: '12 pt concentric radius' },
    { id: '3', name: 'Terminal Matrix', tag: 'dark', detail: 'Zero-radius phosphor Look' },
    { id: '4', name: 'Blueprint Grid', tag: 'dark', detail: 'Monospace engineering Look' },
  ];
  const filteredItems = () => {
    if (collectionForceMode() !== 'live') return [];
    const q = searchQuery().trim().toLowerCase();
    return items.filter((item) => {
      const matchTag = activeFilter() === 'all' || item.tag === activeFilter();
      const matchQ =
        !q || item.name.toLowerCase().includes(q) || item.detail.toLowerCase().includes(q);
      return matchTag && matchQ;
    });
  };

  // 6. AgentActivityPattern
  const agentStatus = signal<AgentActivityStatus>('running');

  return (
    <View testID="gallery-section-patterns" style={{ gap: 16 }}>
      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="pattern.settings-instant-and-draft"
          title="1. SettingsPattern (Instant vs. Draft)"
          subtitle="Instant mode for atomic toggles; draft mode for multi-field settings with dirty bar, leave prompt & rollback."
          decisionId="ds.pattern.settings-instant-vs-draft"
          style={{ flex: 1, minWidth: 360 }}
        >
          <View style={{ gap: 12 }}>
            <SettingsPattern
              mode="instant"
              title="Instant Toggle"
              description="Applies immediately without a Save button."
            >
              <Switch
                checked={instantEnabled()}
                onChange={(next) => instantEnabled.set(next)}
                label="Auto-compact long sessions"
              />
            </SettingsPattern>

            <SettingsPattern
              mode="draft"
              title="Draft Model Routing"
              description="Edits stage into a dirty bar with Revert / Save and unsaved-leave protection."
              dirty={draftState().dirty}
              saving={draftState().saving}
              error={draftState().error}
              rolledBack={draftState().rolledBack}
              leavePromptOpen={draftState().leavePromptOpen}
              onSave={() => {
                void draftCtrl.save();
              }}
              onDiscard={() => draftCtrl.discard()}
              onCancelLeave={() => draftCtrl.cancelLeave()}
              onConfirmLeave={() => draftCtrl.confirmLeave()}
              onSaveAndLeave={() => {
                void draftCtrl.saveAndLeave();
              }}
              testID="gallery-settings-draft"
              dirtyBarTestID="gallery-settings-dirty-bar"
              leaveDialogTestID="gallery-settings-leave-dialog"
            >
              <View style={{ gap: 8 }}>
                <TextField
                  label="Default Model"
                  value={draftState().value}
                  onChange={(v) => draftCtrl.update(v)}
                />
                <View style={{ flexDirection: 'row', gap: 8, flexWrap: 'wrap' }}>
                  <Button
                    testID="gallery-settings-stage-edit"
                    label="Stage Draft Edit"
                    emphasis="subtle"
                    size="sm"
                    onPress={() => draftCtrl.update('maka-reasoning-model')}
                  />
                  <Button
                    testID="gallery-settings-fail-next"
                    label="Simulate Save Error"
                    emphasis="quiet"
                    tone="danger"
                    size="sm"
                    onPress={() => {
                      shouldFailSave = true;
                      draftCtrl.update('invalid-endpoint');
                      void draftCtrl.save();
                    }}
                  />
                </View>
              </View>
            </SettingsPattern>
          </View>
        </ScenarioCard>

        <ScenarioCard
          id="pattern.choice-approval"
          title="2. ChoiceApprovalPattern"
          subtitle="Structured option selection with requireSelection gating and Single Primary CTA."
          decisionId="ds.pattern.choice-approval"
          style={{ flex: 1, minWidth: 360 }}
        >
          <ChoiceApprovalPattern
            testID="gallery-choice-pattern"
            title="Approve Workspace Command"
            description="Choose execution policy before running the verification build."
            badge={approvalOutcome()}
            selectionMode="single"
            requireSelection
            selectedIds={selectedChoices()}
            onChangeSelection={(ids) => selectedChoices.set(ids)}
            options={[
              {
                id: 'sandbox',
                label: 'Run in read-only sandbox',
                description: 'Network denied, workspace mounted read-only.',
                badge: 'Recommended',
              },
              {
                id: 'workspace-write',
                label: 'Allow workspace write access',
                description: 'Permits writing generated declarations inside this worktree.',
              },
            ]}
            primaryAction={{
              id: 'approve',
              label: 'Approve & Run',
              emphasis: 'primary',
              testID: 'gallery-choice-approve',
              onPress: () => approvalOutcome.set(`approved:${selectedChoices().join(',')}`),
            }}
            secondaryActions={[
              {
                id: 'deny',
                label: 'Deny',
                emphasis: 'default',
                onPress: () => approvalOutcome.set('denied'),
              },
            ]}
          />
        </ScenarioCard>
      </View>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="pattern.async-action-width-lock"
          title="3. AsyncActionPattern"
          subtitle="Width-locked 300ms+500ms loading, determinate progress bar, and in-place retry on failure."
          decisionId="ds.pattern.async-action-width-lock"
          badge={asyncLog()}
          style={{ flex: 1, minWidth: 360 }}
        >
          <AsyncActionPattern
            testID="gallery-async-pattern"
            buttonTestID="gallery-async-btn"
            label="Sync Design Snapshot"
            icon="refresh"
            emphasis="primary"
            workingMessage="Uploading verified tokens…"
            onRun={async (reporter) => {
              reporter.setProgress(0.35, 'Validating contrast matrix…');
              if (!(await waitMs(340))) return;
              if (asyncFailFirst) {
                asyncFailFirst = false;
                asyncLog.set('failed-retryable');
                throw new Error('Snapshot upload timed out (click Retry to succeed)');
              }
              reporter.setProgress(0.9, 'Finalizing snapshot…');
              if (!(await waitMs(180))) return;
              asyncLog.set('synced');
            }}
          />
        </ScenarioCard>

        <ScenarioCard
          id="pattern.destructive-undo-and-confirm"
          title="4. DestructiveActionPattern (Undo vs. Confirm)"
          subtitle="Reversible actions execute immediately with Undo; irreversible actions require Cancel-focused confirm."
          decisionId="ds.pattern.destructive-undo-vs-confirm"
          style={{ flex: 1, minWidth: 360 }}
        >
          <View style={{ gap: 12 }}>
            <DestructiveActionPattern
              testID="gallery-destructive-undo"
              triggerTestID="gallery-undo-trigger"
              undoBarTestID="gallery-undo-bar"
              path="undo"
              triggerLabel={
                archiveState() === 'undo-active'
                  ? 'Archived (Undo active)'
                  : archiveState() === 'committed'
                    ? 'Archive Thread (Committed)'
                    : 'Archive Thread (Reversible)'
              }
              triggerEmphasis="default"
              triggerIcon="archive"
              undoMessage="Thread archived"
              undoDetail="You can restore it immediately without a modal interruption."
              onExecute={() => archiveState.set('undo-active')}
              onUndo={() => archiveState.set('idle')}
              onCommit={() => archiveState.set('committed')}
            />
            <Divider />
            <DestructiveActionPattern
              testID="gallery-destructive-confirm"
              triggerTestID="gallery-confirm-trigger"
              dialogTestID="gallery-confirm-dialog"
              path="confirm"
              triggerLabel={`Delete Workspace Permanently (${deletedCount()})`}
              triggerEmphasis="quiet"
              triggerIcon="trash"
              confirmTitle="Delete workspace permanently?"
              confirmDescription="All local artifacts and history in this workspace will be erased. Initial focus stays on Cancel."
              confirmLabel="Delete workspace"
              cancelLabel="Cancel"
              onExecute={() => deletedCount.set(deletedCount() + 1)}
            />
          </View>
        </ScenarioCard>
      </View>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="pattern.collection-states"
          title="5. CollectionPattern"
          subtitle="Cleanly distinguishes populated, filtered-empty (Clear filters), true empty, loading, and error states."
          decisionId="ds.pattern.collection-and-inspector"
          style={{ flex: 1, minWidth: 360 }}
        >
          <View style={{ gap: 10 }}>
            <SegmentedControl
              size="sm"
              value={collectionForceMode()}
              onChange={(v) => collectionForceMode.set(v)}
              options={[
                { value: 'live', label: 'Live' },
                { value: 'empty', label: 'Empty' },
                { value: 'loading', label: 'Loading' },
                { value: 'error', label: 'Error' },
              ]}
            />
            <CollectionPattern
              testID="gallery-collection-pattern"
              title="Design Presets"
              totalCount={collectionForceMode() === 'empty' ? 0 : items.length}
              filteredCount={filteredItems().length}
              loading={collectionForceMode() === 'loading'}
              error={
                collectionForceMode() === 'error' ? 'Failed to fetch remote preset catalog.' : null
              }
              onRetry={() => collectionForceMode.set('live')}
              searchQuery={searchQuery()}
              searchPlaceholder="Filter presets (try 'zzz' for filtered-empty)…"
              onSearchChange={(q) => searchQuery.set(q)}
              filters={[
                { id: 'all', label: 'All', count: items.length },
                { id: 'light', label: 'Light', count: 2 },
                { id: 'dark', label: 'Dark', count: 2 },
              ]}
              activeFilterId={activeFilter()}
              onFilterChange={(id) => activeFilter.set(id)}
              hasActiveFilter={searchQuery().trim().length > 0 || activeFilter() !== 'all'}
              onClearFilters={() => {
                searchQuery.set('');
                activeFilter.set('all');
              }}
              emptyTitle="No presets saved yet"
              emptyDescription="Create your first Look preset to get started."
              emptyAction={{
                id: 'restore-demo',
                label: 'Restore Demo Presets',
                emphasis: 'primary',
                onPress: () => collectionForceMode.set('live'),
              }}
            >
              <View style={{ gap: 2 }}>
                {filteredItems().map((item, idx) => (
                  <ListRow
                    title={item.name}
                    subtitle={item.detail}
                    trailing={<Pill label={item.tag} tone="neutral" size="sm" />}
                    divider={idx < filteredItems().length - 1}
                  />
                ))}
              </View>
            </CollectionPattern>
          </View>
        </ScenarioCard>

        <View style={{ flex: 1, minWidth: 360, gap: 16 }}>
          <ScenarioCard
            id="pattern.inspector-panel"
            title="6. InspectorPattern"
            subtitle="Compact 36 pt header ruler, 28x28 pt controls, tabular-nums metadata, and empty-group pruning."
            decisionId="ds.pattern.collection-and-inspector"
          >
            <InspectorPattern
              testID="gallery-inspector-pattern"
              title="Session Inspector"
              subtitle="maka-ds-pr4-gallery"
              statusTone="success"
              statusLabel="Healthy"
              groups={[
                {
                  id: 'metrics',
                  title: 'Render Telemetry',
                  items: [
                    { id: 'fps', label: 'Frame Time', value: '8.4 ms', tabularNums: true },
                    {
                      id: 'scale',
                      label: 'Backing Scale',
                      value: '2.0x Retina',
                      tabularNums: true,
                    },
                    {
                      id: 'tokens',
                      label: 'Audited Pairs',
                      value: audit().pass
                        ? `${audit().entries.length} PASS`
                        : `${audit().failures.length} FAIL`,
                      tabularNums: true,
                    },
                  ],
                },
                {
                  id: 'empty-pruned',
                  title: 'Should Be Pruned Automatically',
                  items: [],
                },
              ]}
            />
          </ScenarioCard>

          <ScenarioCard
            id="pattern.agent-activity"
            title="7. AgentActivityPattern"
            subtitle="Canonical status dot, semantic pill, tabular-nums elapsed time, and scoped actions."
            decisionId="ds.pattern.agent-activity-live"
          >
            <View style={{ gap: 10 }}>
              <SegmentedControl
                size="sm"
                value={agentStatus()}
                onChange={(v) => agentStatus.set(v)}
                options={[
                  { value: 'queued', label: 'Queued' },
                  { value: 'running', label: 'Running' },
                  { value: 'needsDecision', label: 'Decision' },
                  { value: 'completed', label: 'Done' },
                  { value: 'failed', label: 'Failed' },
                ]}
              />
              <AgentActivityPattern
                testID="gallery-agent-activity"
                status={agentStatus()}
                title="Verify Maka Design System invariants"
                detail={
                  agentStatus() === 'failed'
                    ? 'Contrast ratio dropped below 4.5:1 on custom card fill.'
                    : agentStatus() === 'needsDecision'
                      ? 'Waiting for human approval before applying token updates.'
                      : 'Running QuickJS layout assertions and per-surface contrast checks.'
                }
                icon="terminal"
                meta="00:04.2"
                actions={
                  agentStatus() === 'failed'
                    ? [
                        {
                          id: 'retry-agent',
                          label: 'Retry',
                          emphasis: 'primary',
                          onPress: () => agentStatus.set('running'),
                        },
                      ]
                    : agentStatus() === 'running'
                      ? [
                          {
                            id: 'stop-agent',
                            label: 'Mark Complete',
                            emphasis: 'quiet',
                            onPress: () => agentStatus.set('completed'),
                          },
                        ]
                      : undefined
                }
              />
            </View>
          </ScenarioCard>
        </View>
      </View>
    </View>
  );
}

export function AntiPatternsSection(): JSX.Element {
  const theme = () => useResolvedTheme();
  const violationMsg = signal('none');
  const goodTab = signal<'a' | 'b'>('a');
  const badTab = signal<'a' | 'b'>('a');
  const tick = signal(1);
  const segRecipe = () => resolveSegmentedRecipe(theme(), { size: 'sm' });

  const sampleNumbers = () => {
    const t = tick();
    return [`${t}1.11 ms`, `${t}8.88 ms`, `${t}4.07 ms`];
  };

  const goodMutedRatio = () =>
    contrast(theme().surfaces.sheet.foregrounds.muted, theme().surfaces.sheet.background);
  const badDimmedColor = () => withAlpha(theme().colors.text, 0.34);

  return (
    <View testID="gallery-section-antipatterns" style={{ gap: 16 }}>
      <ScenarioCard
        id="antipattern.single-primary-cta"
        title="Good vs. Anti-Pattern: Single Primary CTA Enforcement"
        subtitle="TaskPatternScope automatically demotes competing primary buttons and emits structured violation telemetry."
        decisionId="ds.pattern.single-primary-cta"
        badge={violationMsg() === 'none' ? 'Monitoring' : `Caught: ${violationMsg()}`}
      >
        <View style={{ flexDirection: 'row', gap: 14, flexWrap: 'wrap' }}>
          <Surface
            level="group"
            bordered
            radius={{ kind: 'group' }}
            style={{ flex: 1, minWidth: 280, padding: 12, gap: 8 }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <StatusDot tone="success" />
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.small,
                  fontWeight: '600',
                  color: theme().colors.text,
                }}
              >
                GOOD: TaskPatternScope enforces 1 primary CTA
              </Text>
            </View>
            <TaskPatternScope
              pattern="gallery-antipattern-cta"
              primaryCtaPolicy="demote"
              onPrimaryCtaViolation={(v) => violationMsg.set(`demoted:${v.duplicateLabel}`)}
            >
              <PatternActionBar
                actions={[
                  { id: 'cancel', label: 'Cancel', emphasis: 'quiet', onPress: () => {} },
                  { id: 'save', label: 'Save Changes', emphasis: 'primary', onPress: () => {} },
                  { id: 'export', label: 'Export Copy', emphasis: 'primary', onPress: () => {} },
                ]}
              />
            </TaskPatternScope>
            <Text
              testID="gallery-cta-violation-readout"
              style={{
                fontSize: theme().typography.scaledFontSizes.caption,
                color: theme().colors.secondary,
              }}
            >
              Violation telemetry: {violationMsg()} (second primary auto-demoted to default)
            </Text>
          </Surface>

          <Surface
            level="group"
            bordered
            radius={{ kind: 'group' }}
            style={{ flex: 1, minWidth: 280, padding: 12, gap: 8 }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <StatusDot tone="danger" />
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.small,
                  fontWeight: '600',
                  color: theme().colors.text,
                }}
              >
                ANTI-PATTERN: Unscoped competing primary CTAs
              </Text>
            </View>
            <View style={{ flexDirection: 'row', gap: 8 }}>
              <Button label="Save Changes" emphasis="primary" size="sm" />
              <Button label="Export Copy" emphasis="primary" size="sm" />
            </View>
            <Text
              style={{
                fontSize: theme().typography.scaledFontSizes.caption,
                color: theme().colors.secondary,
              }}
            >
              Two filled primaries force visual hesitation; always use PatternActionBar inside a
              TaskPatternScope.
            </Text>
          </Surface>
        </View>
      </ScenarioCard>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="antipattern.hover-as-selected"
          title="Good vs. Anti-Pattern: Selected vs. Hover Tab"
          subtitle="Dedicated selected thumb clearly separates active selection from transient pointer hover."
          decisionId="ds.component.selected-vs-hover"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 10 }}>
            <View style={{ gap: 4 }}>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.success,
                }}
              >
                GOOD: SegmentedControl dedicated selected thumb
              </Text>
              <SegmentedControl
                size="sm"
                value={goodTab()}
                onChange={(v) => goodTab.set(v)}
                options={[
                  { value: 'a', label: 'Preview' },
                  { value: 'b', label: 'Inspector' },
                ]}
              />
            </View>
            <View style={{ gap: 4 }}>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.danger,
                }}
              >
                ANTI-PATTERN: Borderless hover fill reused for active tab
              </Text>
              <View style={{ flexDirection: 'row', gap: 4 }}>
                {(['a', 'b'] as const).map((k) => (
                  <Button
                    label={k === 'a' ? 'Preview' : 'Inspector'}
                    emphasis="bare"
                    size="sm"
                    onPress={() => badTab.set(k)}
                    style={{
                      paddingHorizontal: 10,
                      paddingVertical: 5,
                      borderRadius: 6,
                      backgroundColor:
                        badTab() === k ? segRecipe().hoverBackgroundColor : undefined,
                    }}
                  />
                ))}
              </View>
            </View>
          </View>
        </ScenarioCard>

        <ScenarioCard
          id="antipattern.low-contrast-muted"
          title="Good vs. Anti-Pattern: Per-Surface Muted Contrast"
          subtitle="Surface-solved muted tokens maintain >= 4.5:1 while naive opacity dimming fails WCAG."
          decisionId="ds.foundation.surface-contrast"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 10 }}>
            <Surface
              level="sheet"
              bordered
              radius={{ kind: 'group' }}
              style={{ padding: 10, gap: 4 }}
            >
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.success,
                }}
              >
                GOOD: theme.surfaces.sheet.foregrounds.muted ({goodMutedRatio().toFixed(2)}:1)
              </Text>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.small,
                  color: theme().surfaces.sheet.foregrounds.muted,
                }}
              >
                Secondary settings description remains crisp and readable across every Look.
              </Text>
            </Surface>
            <Surface
              level="sheet"
              bordered
              radius={{ kind: 'group' }}
              style={{ padding: 10, gap: 4 }}
            >
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.danger,
                }}
              >
                ANTI-PATTERN: Raw alpha opacity 0.34 (fails 4.5:1)
              </Text>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.small,
                  color: badDimmedColor(),
                }}
              >
                Washed-out description text disappears on Paper, Morandi, and Blueprint cards.
              </Text>
            </Surface>
          </View>
        </ScenarioCard>
      </View>

      <View style={{ flexDirection: 'row', gap: 16, flexWrap: 'wrap' }}>
        <ScenarioCard
          id="antipattern.vague-destructive-confirm"
          title="Good vs. Anti-Pattern: Concrete Destructive Verbs"
          subtitle="isConcreteDestructiveVerb rejects vague 'OK' / 'Confirm' labels in destructive confirmations."
          decisionId="ds.pattern.destructive-undo-vs-confirm"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View style={{ gap: 8 }}>
            <View style={{ flexDirection: 'row', gap: 8, flexWrap: 'wrap' }}>
              <Pill
                label={`"Delete workspace" -> ${isConcreteDestructiveVerb('Delete workspace') ? 'VALID' : 'INVALID'}`}
                tone="success"
                size="sm"
              />
              <Pill
                label={`"OK" -> ${isConcreteDestructiveVerb('OK') ? 'VALID' : 'REJECTED'}`}
                tone="danger"
                size="sm"
              />
              <Pill
                label={`"Confirm" -> ${isConcreteDestructiveVerb('Confirm') ? 'VALID' : 'REJECTED'}`}
                tone="danger"
                size="sm"
              />
            </View>
            <Text
              style={{
                fontSize: theme().typography.scaledFontSizes.caption,
                color: theme().colors.secondary,
              }}
            >
              Reversible actions belong on DestructiveActionPattern path=&quot;undo&quot;;
              irreversible actions require Cancel initial focus + concrete danger CTA verb.
            </Text>
          </View>
        </ScenarioCard>

        <ScenarioCard
          id="antipattern.jittering-numbers"
          title="Good vs. Anti-Pattern: tabular-nums Alignment"
          subtitle="Live counters and tables stay rock-steady with tabular-nums instead of shifting horizontally."
          decisionId="ds.foundation.typography-tabular-nums"
          style={{ flex: 1, minWidth: 340 }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
            }}
          >
            <View style={{ gap: 3 }}>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.success,
                }}
              >
                GOOD (tabular-nums)
              </Text>
              {sampleNumbers().map((n) => (
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.small,
                    color: theme().colors.text,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {n}
                </Text>
              ))}
            </View>
            <View style={{ gap: 3 }}>
              <Text
                style={{
                  fontSize: theme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: theme().colors.danger,
                }}
              >
                ANTI-PATTERN (proportional)
              </Text>
              {sampleNumbers().map((n) => (
                <Text
                  style={{
                    fontSize: theme().typography.scaledFontSizes.small,
                    color: theme().colors.secondary,
                    fontVariant: ['proportional-nums'],
                  }}
                >
                  {n}
                </Text>
              ))}
            </View>
            <Button
              label="Tick"
              emphasis="subtle"
              size="sm"
              onPress={() => tick.set((tick() % 9) + 1)}
            />
          </View>
        </ScenarioCard>
      </View>
    </View>
  );
}
