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

import { Text, View, type JSX, type ViewStyle } from 'nsh';
import {
  FONT_WEIGHTS,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  proportionalLineHeight,
  resolveStatusDot,
  type StatusDotTone,
  type SurfaceLevel,
} from '../tokens/index.ts';
import { resolveThemeCornerRadius } from '../runtime/contract.ts';
import { UiIcon, useResolvedTheme } from '../runtime/context.tsx';
import { Button } from './Button.tsx';
import {
  resolveBadgeAnchor,
  resolveOnSolidColor,
  resolvePillRecipe,
  resolveStatusDotColor,
  type BadgeAnchorKind,
  type PillTone,
} from './recipes.ts';

export type StatusDotProps = {
  tone?: StatusDotTone;
  /** Backing surface used to guarantee >= 3.0:1 UI contrast (pass `'canvas'` on dark sidebars). */
  surface?: SurfaceLevel;
  /** Optional explicit contrast-solved color override (e.g. against a tinted card background). */
  color?: string;
  /** Render a hollow ring instead of a solid dot (e.g., completed/idle status). */
  ring?: boolean;
  accessibilityLabel?: string;
  testID?: string;
  style?: ViewStyle;
};

/**
 * Canonical 6 pt status indicator (`STATUS_DOT_SIZE = 6`, `STATUS_DOT_RADIUS = 3`)
 * resolving surface-aware semantic tone colors (>= 3.0:1 UI contrast) from `ResolvedTheme`.
 */
export function StatusDot(props: StatusDotProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const dotColor = () =>
    props.color ?? resolveStatusDotColor(theme(), props.tone ?? 'muted', props.surface ?? 'panel');

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityElementsHidden={!props.accessibilityLabel}
      style={[
        {
          width: STATUS_DOT_SIZE,
          height: STATUS_DOT_SIZE,
          borderRadius: STATUS_DOT_RADIUS,
          flexShrink: 0,
          backgroundColor: props.ring ? 'transparent' : dotColor(),
          ...(props.ring
            ? {
                borderWidth: 1.5,
                borderColor: dotColor(),
              }
            : {}),
        },
        props.style,
      ]}
    />
  );
}

export type PillProps = {
  label: string;
  tone?: PillTone;
  size?: 'sm' | 'md';
  /** Backing surface context (pass `'canvas'` on dark/custom chrome sidebars). */
  surface?: SurfaceLevel;
  icon?: string;
  dot?: StatusDotTone;
  selected?: boolean;
  disabled?: boolean;
  onPress?: () => void;
  accessibilityLabel?: string;
  testID?: string;
  style?: ViewStyle;
};

/** Compact capsule tag/filter pill with contrast-verified rest, hover, and press surfaces. */
export function Pill(props: PillProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const recipe = () =>
    resolvePillRecipe(theme(), {
      tone: props.tone ?? 'neutral',
      selected: props.selected,
      size: props.size ?? 'md',
      surface: props.surface ?? 'panel',
    });
  const fontSize = () =>
    props.size === 'sm' ? theme().typography.fontSizes.caption : theme().typography.fontSizes.small;

  const inner = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
      <If when={props.dot !== undefined}>
        <StatusDot tone={props.dot} surface={props.surface} color={recipe().dotColor} />
      </If>
      <If when={props.icon !== undefined}>
        <UiIcon
          name={props.icon!}
          size={props.size === 'sm' ? 11 : 12}
          color={() => recipe().foregroundColor}
        />
      </If>
      <Text
        style={{
          fontSize: fontSize(),
          lineHeight: proportionalLineHeight(fontSize(), theme().terminal),
          fontWeight: props.selected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
          color: recipe().foregroundColor,
          numberOfLines: 1,
        }}
      >
        {props.label}
      </Text>
    </View>
  );

  const shellStyle = (): ViewStyle => ({
    height: recipe().height,
    minHeight: recipe().height,
    borderRadius: recipe().borderRadius,
    paddingHorizontal: recipe().paddingHorizontal,
    paddingVertical: 0,
    backgroundColor: recipe().backgroundColor,
    ...(recipe().borderWidth > 0
      ? { borderWidth: recipe().borderWidth, borderColor: recipe().borderColor }
      : {}),
    alignItems: 'center',
    justifyContent: 'center',
    flexDirection: 'row',
    flexShrink: 0,
  });

  return (
    <If
      when={props.onPress !== undefined}
      else={
        <View
          testID={props.testID}
          accessibilityLabel={props.accessibilityLabel ?? props.label}
          style={[shellStyle(), props.style]}
        >
          {inner()}
        </View>
      }
    >
      <Button
        testID={props.testID}
        emphasis="default"
        fill={recipe().backgroundColor}
        disabled={props.disabled}
        selected={props.selected}
        accessibilityLabel={props.accessibilityLabel ?? props.label}
        onPress={props.onPress}
        hoverStyle={{ backgroundColor: recipe().hoverBackgroundColor }}
        activeStyle={{ backgroundColor: recipe().pressBackgroundColor }}
        style={[shellStyle(), props.style]}
      >
        {inner()}
      </Button>
    </If>
  );
}

export type BadgeProps = {
  /** Numeric count; omit or set `dot` for a canonical 6pt dot badge. */
  count?: number;
  /** Cap displayed count (default 99 -> `99+`). */
  max?: number;
  /** Render a canonical 6pt dot badge instead of a count pill. */
  dot?: boolean;
  tone?: 'accent' | 'danger' | 'warning' | 'success' | 'neutral';
  testID?: string;
  accessibilityLabel?: string;
  style?: ViewStyle;
};

/**
 * Compact counter pill (with `tabular-nums`) or canonical 6 pt status dot badge.
 * Pair with `BadgeAnchor` to keep badge corner offsets uniform across icons and controls.
 */
export function Badge(props: BadgeProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const tone = () => props.tone ?? 'accent';
  const showDot = () => Boolean(props.dot) || props.count === undefined;

  const badgeColors = () => {
    const t = theme();
    const c = t.colors;
    const fill =
      tone() === 'danger'
        ? c.danger
        : tone() === 'warning'
          ? c.warning
          : tone() === 'success'
            ? c.success
            : tone() === 'neutral'
              ? c.raised
              : c.accent;
    if (tone() === 'neutral') {
      return { fill, foreground: c.text };
    }
    return resolveOnSolidColor(fill, t);
  };

  const formattedCount = () => {
    const count = props.count ?? 0;
    const max = props.max ?? 99;
    return count > max ? `${max}+` : String(count);
  };

  const countFontSize = () => theme().typography.fontSizes.micro;

  return (
    <If
      when={!showDot()}
      else={
        <StatusDot
          testID={props.testID}
          tone={(() => {
            const current = tone();
            return current === 'neutral' ? 'muted' : current;
          })()}
          accessibilityLabel={props.accessibilityLabel}
          style={props.style}
        />
      }
    >
      <View
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel ?? formattedCount()}
        style={[
          {
            minWidth: 16,
            height: 16,
            paddingHorizontal: 4,
            borderRadius: theme().terminal
              ? 0
              : resolveThemeCornerRadius(theme(), { kind: 'capsule', height: 16 }),
            backgroundColor: badgeColors().fill,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          },
          props.style,
        ]}
      >
        <Text
          style={{
            fontSize: countFontSize(),
            lineHeight: proportionalLineHeight(countFontSize(), theme().terminal),
            fontWeight: FONT_WEIGHTS.semibold,
            fontVariant: ['tabular-nums'],
            color: badgeColors().foreground,
            numberOfLines: 1,
          }}
        >
          {formattedCount()}
        </Text>
      </View>
    </If>
  );
}

export type BadgeAnchorProps = {
  /** Whether the anchored badge is a 6pt `dot` or numeric `count` pill. */
  kind?: BadgeAnchorKind;
  /** Toggle visibility of the anchored badge. */
  visible?: boolean;
  /** The badge element (typically `<Badge />`). */
  badge: JSX.Element;
  /** Target control/icon receiving the badge. */
  children: JSX.Element;
  style?: ViewStyle;
};

export type DisclosureChevronProps = {
  open: boolean;
  size?: number;
  color?: string;
  /** Backing surface used when `color` is omitted (default `'group'`). */
  surface?: SurfaceLevel;
};

/**
 * Canonical animated disclosure chevron (`right` rotating 90deg when open;
 * swaps to `down` glyph in terminal mode and skips transition under reduced motion).
 */
export function DisclosureChevron(props: DisclosureChevronProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const color = () =>
    props.color ?? theme().surfaces[props.surface ?? 'group'].foregrounds.secondary;
  return (
    <If
      when={!theme().terminal}
      else={<UiIcon name={props.open ? 'down' : 'right'} size={props.size} color={color()} />}
    >
      <View
        style={{
          rotate: props.open ? '90deg' : '0deg',
          ...(theme().reducedMotion
            ? {}
            : {
                transition: `transform ${theme().motion.collapse}ms ${theme().motion.ease}`,
              }),
        }}
      >
        <UiIcon name="right" size={props.size} color={color()} />
      </View>
    </If>
  );
}

/**
 * Standardized badge corner anchor solving #9112 item 5 offset drift across toolbars and tabs.
 */
export function BadgeAnchor(props: BadgeAnchorProps): JSX.Element {
  const offset = () => resolveBadgeAnchor(props.kind ?? 'dot');
  return (
    <View style={[{ position: 'relative' }, props.style]}>
      {props.children}
      <If when={props.visible !== false}>
        <View
          style={{
            position: 'absolute',
            top: offset().top,
            end: offset().end,
            pointerEvents: 'none',
          }}
        >
          {props.badge}
        </View>
      </If>
    </View>
  );
}
