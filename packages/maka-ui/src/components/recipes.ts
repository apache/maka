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

import {
  PILL,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  actionPressColorOf,
  alphaHex,
  capsuleRadius,
  compositeOver,
  concentricRadius,
  contrast,
  layeredColor,
  lookChoice,
  lookRadius,
  mix,
  outerConcentricRadius,
  resolveCornerRadius,
  resolveElevationShadow,
  resolveStatusDot,
  withAlpha,
  type CornerRadiusRole,
  type ResolvedTheme,
  type StatusDotTone,
  type SurfaceLevel,
} from '../tokens/index.ts';

/**
 * Orthogonal visual emphasis levels for `Button` and `IconButton`.
 * Separated from destructive `tone` (`neutral | danger`) so any emphasis can carry either tone.
 */
export type ButtonEmphasis = 'primary' | 'default' | 'subtle' | 'quiet' | 'bare';

/** Orthogonal semantic tone for buttons and actionable rows. */
export type ButtonTone = 'neutral' | 'danger';

/** Standard button control heights (touch idioms expand minimum hit targets at render time). */
export type ButtonSize = 'sm' | 'md';

export type ButtonPressScale = 'default' | 'icon' | 'none';

export type ButtonRecipeInput = {
  emphasis?: ButtonEmphasis;
  tone?: ButtonTone;
  size?: ButtonSize;
  disabled?: boolean;
  loading?: boolean;
  selected?: boolean;
  iconOnly?: boolean;
  fill?: string;
};

export type ButtonRecipe = {
  emphasis: ButtonEmphasis;
  tone: ButtonTone;
  size: ButtonSize;
  minHeight: number;
  paddingHorizontal: number;
  paddingVertical: number;
  borderRadius: number;
  backgroundColor: string | undefined;
  hoverBackgroundColor: string | undefined;
  pressBackgroundColor: string | undefined;
  borderColor: string | undefined;
  borderWidth: number;
  foregroundColor: string;
  iconColor: string;
  boxShadow: string | undefined;
  focusRingColor: string;
  focusBorderColor: string;
  pressScale: ButtonPressScale;
  fontWeight: '400' | '500';
};

/** Picks a contrast-safe foreground (#ffffff or dark ink) for solid fills like danger primary CTAs. */
export function resolveOnSolidColor(
  fill: string,
  theme: Pick<ResolvedTheme, 'colors' | 'highContrast'>,
): { fill: string; foreground: string } {
  const minContrast = theme.highContrast ? 7.0 : 4.5;
  const darkInk = '#0d1016';
  const lightInk = '#ffffff';
  const chooseInk = (bg: string): { fg: string; ratio: number } => {
    const cLight = contrast(lightInk, bg);
    const cDark = contrast(darkInk, bg);
    return cLight >= cDark ? { fg: lightInk, ratio: cLight } : { fg: darkInk, ratio: cDark };
  };
  let adjustedFill = fill;
  let best = chooseInk(adjustedFill);
  if (best.ratio >= minContrast) {
    return { fill: adjustedFill, foreground: best.fg };
  }
  // Nudge fill luminance away from the chosen ink until WCAG contrast holds.
  for (let step = 1; step <= 8; step += 1) {
    const delta = step * 0.08;
    const candidate =
      best.fg === lightInk ? mix(fill, '#000000', delta) : mix(fill, '#ffffff', delta);
    const next = chooseInk(candidate);
    if (next.ratio >= minContrast) {
      return { fill: candidate, foreground: next.fg };
    }
    adjustedFill = candidate;
    best = next;
  }
  return { fill: adjustedFill, foreground: best.fg };
}

/** Flattens an optional `#rrggbbaa` overlay against an opaque backdrop for WCAG checks. */
export function resolveOpaqueLayer(layer: string | undefined, backdrop: string): string {
  if (!layer || layer === 'transparent') return backdrop;
  const trimmed = layer.trim();
  if (trimmed.length === 9 && trimmed.startsWith('#')) {
    return compositeOver(trimmed, backdrop);
  }
  return trimmed;
}

/**
 * Ensures a semantic text color (e.g. danger label) maintains WCAG contrast across every
 * supplied opaque background state (rest, selected, hover, press).
 */
export function resolveReadableToneAcross(
  toneColor: string,
  surfaceBackgrounds: readonly string[],
  theme: Pick<ResolvedTheme, 'dark' | 'highContrast'>,
): string {
  const minContrast = theme.highContrast ? 7.0 : 4.5;
  const worst = (fg: string) =>
    surfaceBackgrounds.reduce(
      (acc, bg) => Math.min(acc, contrast(fg, bg)),
      Number.POSITIVE_INFINITY,
    );
  if (worst(toneColor) >= minContrast) return toneColor;
  const toward = theme.dark ? '#ffffff' : '#0d1016';
  for (let step = 1; step <= 25; step += 1) {
    const candidate = mix(toneColor, toward, step * 0.04);
    if (worst(candidate) >= minContrast) return candidate;
  }
  return toward;
}

/** Ensures a semantic text color (e.g. danger label) stays legible on a given opaque surface. */
export function resolveReadableToneForeground(
  toneColor: string,
  surfaceBackground: string,
  theme: Pick<ResolvedTheme, 'dark' | 'highContrast'>,
): string {
  return resolveReadableToneAcross(toneColor, [surfaceBackground], theme);
}

/**
 * Resolves orthogonal `emphasis x tone` visual recipe for `Button` and `IconButton`.
 * Intentionally does NOT enforce Single Primary CTA inside `Button` (reserved for PR 3 Task Patterns).
 */
export function resolveButtonRecipe(
  theme: ResolvedTheme,
  input: ButtonRecipeInput = {},
): ButtonRecipe {
  const emphasis: ButtonEmphasis = input.emphasis ?? 'default';
  const tone: ButtonTone = input.tone ?? 'neutral';
  const size: ButtonSize = input.size ?? 'md';
  const terminal = theme.terminal;
  const disabled = Boolean(input.disabled);
  const loading = Boolean(input.loading);
  const selected = Boolean(input.selected);
  const iconOnly = Boolean(input.iconOnly);
  const c = theme.colors;

  const minHeight = terminal ? 24 : size === 'sm' ? 24 : 28;
  const paddingVertical = terminal ? 0 : size === 'sm' ? 3 : 4;
  const paddingHorizontal = iconOnly
    ? size === 'sm'
      ? 4
      : 6
    : emphasis === 'quiet' || emphasis === 'subtle' || emphasis === 'bare'
      ? 8
      : size === 'sm'
        ? 10
        : 12;
  const borderRadius = terminal
    ? 0
    : emphasis === 'bare'
      ? 0
      : resolveCornerRadius(theme.look, { kind: 'control' });

  const pressScale: ButtonPressScale =
    loading || selected || emphasis === 'bare' || emphasis === 'subtle'
      ? 'none'
      : iconOnly
        ? 'icon'
        : emphasis === 'primary' || emphasis === 'default'
          ? 'default'
          : 'none';

  const focusRingColor =
    tone === 'danger' ? withAlpha(c.danger, theme.highContrast ? 1 : 0.65) : theme.states.focusRing;
  const focusBorderColor = tone === 'danger' ? c.danger : c.accent;

  if (emphasis === 'primary') {
    const primaryDisabledTerminal = terminal && disabled;
    if (tone === 'danger') {
      const minRatio = theme.highContrast ? 7.0 : 4.5;
      const solid = resolveOnSolidColor(c.danger, theme);
      const rawHover = terminal
        ? c.pressed
        : layeredColor(solid.fill, solid.foreground, 'hover', theme.dark, theme.highContrast);
      const hoverBg =
        terminal || contrast(solid.foreground, rawHover) >= minRatio
          ? rawHover
          : mix(
              solid.fill,
              contrast(solid.foreground, '#000000') >= contrast(solid.foreground, '#ffffff')
                ? '#000000'
                : '#ffffff',
              theme.highContrast ? 0.14 : 0.1,
            );
      const pressBg = terminal
        ? c.pressed
        : actionPressColorOf(hoverBg, solid.foreground, theme.dark, minRatio);
      const fg = primaryDisabledTerminal ? c.muted : solid.foreground;
      return {
        emphasis,
        tone,
        size,
        minHeight,
        paddingHorizontal,
        paddingVertical,
        borderRadius,
        backgroundColor: primaryDisabledTerminal ? c.raised : solid.fill,
        hoverBackgroundColor: hoverBg,
        pressBackgroundColor: pressBg,
        borderColor: undefined,
        borderWidth: 0,
        foregroundColor: fg,
        iconColor: fg,
        boxShadow:
          !terminal && !primaryDisabledTerminal
            ? (resolveElevationShadow(
                1,
                theme.isCustomLook ? theme.look : null,
                c,
                theme.dark,
                false,
              ) ?? undefined)
            : undefined,
        focusRingColor,
        focusBorderColor,
        pressScale,
        fontWeight: '500',
      };
    }

    const fg = primaryDisabledTerminal ? c.muted : c.onAction;
    return {
      emphasis,
      tone,
      size,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: primaryDisabledTerminal ? c.raised : c.action,
      hoverBackgroundColor: terminal ? c.pressed : c.actionHover,
      pressBackgroundColor: terminal ? c.pressed : c.actionPress,
      borderColor: undefined,
      borderWidth: 0,
      foregroundColor: fg,
      iconColor: fg,
      boxShadow:
        !terminal && !primaryDisabledTerminal
          ? (resolveElevationShadow(
              1,
              theme.isCustomLook ? theme.look : null,
              c,
              theme.dark,
              false,
            ) ?? undefined)
          : undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: '500',
    };
  }

  if (emphasis === 'default') {
    const baseFill = input.fill ?? theme.surfaces.inline.background;
    const selectedBg = !terminal ? theme.surfaces.sheet.background : baseFill;
    const hoverBg = terminal
      ? c.pressed
      : layeredColor(
          baseFill,
          tone === 'danger' ? c.danger : c.text,
          'hover',
          theme.dark,
          theme.highContrast,
        );
    const pressBg = terminal
      ? c.pressed
      : layeredColor(
          baseFill,
          tone === 'danger' ? c.danger : c.text,
          'press',
          theme.dark,
          theme.highContrast,
        );
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(c.danger, [baseFill, selectedBg, hoverBg, pressBg], theme)
          : c.text;
    return {
      emphasis,
      tone,
      size,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : baseFill,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      borderColor:
        tone === 'danger' ? withAlpha(c.danger, theme.highContrast ? 0.8 : 0.35) : c.lineSoft,
      borderWidth: terminal ? 0 : theme.geometry.lineWidth,
      foregroundColor: fg,
      iconColor: tone === 'danger' ? fg : c.secondary,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  if (emphasis === 'subtle') {
    const panelBg = theme.surfaces.panel.background;
    const groupBg = theme.surfaces.group.background;
    const selectedBg = theme.surfaces.group.states.selected;
    const hoverBg =
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, theme.dark ? 0.12 : 0.08)
        : theme.states.quiet;
    const pressBg =
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, theme.dark ? 0.18 : 0.13)
        : theme.states.press;
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(
              c.danger,
              [
                panelBg,
                groupBg,
                resolveOpaqueLayer(selectedBg, groupBg),
                resolveOpaqueLayer(hoverBg, panelBg),
                resolveOpaqueLayer(pressBg, panelBg),
                resolveOpaqueLayer(hoverBg, groupBg),
                resolveOpaqueLayer(pressBg, groupBg),
              ],
              theme,
            )
          : c.text;
    return {
      emphasis,
      tone,
      size,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : undefined,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      borderColor: undefined,
      borderWidth: 0,
      foregroundColor: fg,
      iconColor: tone === 'danger' ? fg : selected ? c.accentText : c.secondary,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  if (emphasis === 'quiet') {
    const panelBg = theme.surfaces.panel.background;
    const groupBg = theme.surfaces.group.background;
    const selectedBg = theme.states.selected;
    const hoverBg =
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, theme.dark ? 0.12 : 0.08)
        : theme.states.hover;
    const pressBg =
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, theme.dark ? 0.18 : 0.13)
        : theme.states.press;
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(
              c.danger,
              [
                panelBg,
                groupBg,
                resolveOpaqueLayer(selectedBg, panelBg),
                resolveOpaqueLayer(selectedBg, groupBg),
                resolveOpaqueLayer(hoverBg, panelBg),
                resolveOpaqueLayer(pressBg, panelBg),
                resolveOpaqueLayer(hoverBg, groupBg),
                resolveOpaqueLayer(pressBg, groupBg),
              ],
              theme,
            )
          : selected
            ? c.accentText
            : c.secondary;
    return {
      emphasis,
      tone,
      size,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : undefined,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      borderColor: undefined,
      borderWidth: 0,
      foregroundColor: fg,
      iconColor: tone === 'danger' ? fg : selected ? c.accentText : c.muted,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  // emphasis === 'bare'
  const surfaceBg = theme.surfaces.panel.background;
  const fg =
    terminal && disabled
      ? c.muted
      : tone === 'danger'
        ? resolveReadableToneForeground(c.danger, surfaceBg, theme)
        : c.text;
  return {
    emphasis,
    tone,
    size,
    minHeight: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    borderRadius: 0,
    backgroundColor: undefined,
    hoverBackgroundColor: undefined,
    pressBackgroundColor: undefined,
    borderColor: undefined,
    borderWidth: 0,
    foregroundColor: fg,
    iconColor: fg,
    boxShadow: undefined,
    focusRingColor,
    focusBorderColor,
    pressScale: 'none',
    fontWeight: '400',
  };
}

/**
 * Canonical badge anchor offsets solving #9112 item 5 drift between icon dots and numeric pills.
 * - `dot`: 6pt StatusDot inset cleanly on the top-end corner of a 28-32pt icon control.
 * - `count`: compact numeric pill offset cleanly outside the top-end corner.
 */
export const BADGE_ANCHOR_OFFSETS = {
  dot: { top: 2, end: 2 },
  count: { top: -4, end: -4 },
} as const;

export type BadgeAnchorKind = keyof typeof BADGE_ANCHOR_OFFSETS;

export function resolveBadgeAnchor(kind: BadgeAnchorKind): { top: number; end: number } {
  return BADGE_ANCHOR_OFFSETS[kind];
}

export type PillTone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger';

export type PillRecipe = {
  height: number;
  borderRadius: number;
  paddingHorizontal: number;
  backgroundColor: string;
  borderColor: string;
  borderWidth: number;
  foregroundColor: string;
  dotColor: string;
};

export function resolvePillRecipe(
  theme: ResolvedTheme,
  options: { tone?: PillTone; selected?: boolean; size?: 'sm' | 'md' } = {},
): PillRecipe {
  const tone: PillTone = options.tone ?? 'neutral';
  const size = options.size ?? 'md';
  const height = size === 'sm' ? 20 : 24;
  const borderRadius = theme.terminal ? 0 : capsuleRadius(height);
  const c = theme.colors;
  const statusMap: Record<Exclude<PillTone, 'neutral'>, StatusDotTone> = {
    accent: 'accent',
    success: 'success',
    warning: 'warning',
    danger: 'danger',
  };

  if (tone === 'neutral') {
    const bg = options.selected
      ? theme.surfaces.sheet.background
      : theme.surfaces.inline.background;
    return {
      height,
      borderRadius,
      paddingHorizontal: size === 'sm' ? 7 : 9,
      backgroundColor: bg,
      borderColor: options.selected ? c.line : c.lineSoft,
      borderWidth: theme.terminal ? 0 : theme.geometry.lineWidth,
      foregroundColor: options.selected ? c.text : c.secondary,
      dotColor: c.muted,
    };
  }

  const dot = resolveStatusDot(statusMap[tone], c);
  const tintAlpha = theme.dark ? (options.selected ? 0.24 : 0.16) : options.selected ? 0.16 : 0.1;
  const bg = theme.terminal ? c.raised : mix(theme.surfaces.panel.background, dot.color, tintAlpha);
  const fg = resolveReadableToneForeground(tone === 'accent' ? c.accentText : dot.color, bg, theme);
  return {
    height,
    borderRadius,
    paddingHorizontal: size === 'sm' ? 7 : 9,
    backgroundColor: bg,
    borderColor: withAlpha(dot.color, theme.highContrast ? 0.75 : 0.3),
    borderWidth: theme.terminal ? 0 : theme.geometry.lineWidth,
    foregroundColor: fg,
    dotColor: dot.color,
  };
}

export type SegmentedRecipe = {
  wellPadding: number;
  wellBackgroundColor: string;
  wellBorderColor: string | undefined;
  wellBorderWidth: number;
  wellRadius: number;
  segmentRadius: number;
  segmentMinHeight: number;
  /** Dedicated selected thumb surface — strictly distinct from `hoverBackgroundColor`. */
  selectedBackgroundColor: string;
  selectedBoxShadow: string | undefined;
  selectedForegroundColor: string;
  unselectedForegroundColor: string;
  hoverBackgroundColor: string;
  pressBackgroundColor: string;
};

/**
 * Resolves `SegmentedControl` visual recipe with dedicated `selected` semantics.
 * Never reuses `hover` state fill to denote selection (#9112 item 2).
 */
export function resolveSegmentedRecipe(
  theme: ResolvedTheme,
  options: { size?: 'sm' | 'md' } = {},
): SegmentedRecipe {
  const terminal = theme.terminal;
  const size = options.size ?? 'md';
  const wellPadding = 2;
  const c = theme.colors;
  const segmentRadius = terminal ? 0 : lookRadius(theme.look, PILL);
  const wellRadius = terminal ? 0 : outerConcentricRadius(segmentRadius, wellPadding);
  const high = theme.highContrast || lookChoice(theme.look, 'contrast') === 'high';
  const inkRing = `inset 0 0 0 1px ${high ? c.line : withAlpha(c.text, 0.07)}`;
  const lifted = theme.geometry.elevation === 'lifted';
  const selectedBoxShadow = terminal
    ? undefined
    : lifted
      ? high
        ? `${inkRing}, 0 1px 2px ${theme.dark ? '#0000004d' : withAlpha(c.text, 0.06)}`
        : theme.dark
          ? `inset 0 1px 0 ${c.highlight}, ${inkRing}, 0 1px 2px #0000004d`
          : `0 1px 2px ${withAlpha(c.text, 0.045)}`
      : inkRing;

  return {
    wellPadding,
    wellBackgroundColor: terminal ? c.surface : withAlpha(c.text, theme.dark ? 0.08 : 0.055),
    wellBorderColor: terminal ? c.line : undefined,
    wellBorderWidth: terminal ? theme.geometry.lineWidth : 0,
    wellRadius,
    segmentRadius,
    segmentMinHeight: terminal ? 22 : size === 'sm' ? 24 : 28,
    selectedBackgroundColor: terminal ? c.raised : theme.surfaces.sheet.background,
    selectedBoxShadow,
    selectedForegroundColor: c.text,
    unselectedForegroundColor: c.secondary,
    hoverBackgroundColor: theme.states.hover,
    pressBackgroundColor: theme.states.press,
  };
}

export type SurfaceStyleOptions = {
  level: SurfaceLevel;
  lifted?: boolean;
  bordered?: boolean;
  radius?: CornerRadiusRole | number;
};

export type ResolvedSurfaceStyle = {
  backgroundColor: string;
  borderColor: string | undefined;
  borderWidth: number;
  borderRadius: number;
  boxShadow: string | undefined;
};

const DEFAULT_SURFACE_RADIUS_ROLE: Record<SurfaceLevel, CornerRadiusRole> = {
  canvas: { kind: 'group' },
  panel: { kind: 'group' },
  group: { kind: 'group' },
  sheet: { kind: 'sheet' },
  inline: { kind: 'row' },
  floating: { kind: 'floating' },
  modal: { kind: 'modal' },
};

export function resolveSurfaceStyle(
  theme: ResolvedTheme,
  options: SurfaceStyleOptions,
): ResolvedSurfaceStyle {
  const recipe = theme.surfaces[options.level];
  const bordered = options.bordered ?? (options.level !== 'canvas' && options.level !== 'panel');
  const radiusRole: CornerRadiusRole =
    typeof options.radius === 'number'
      ? { kind: 'concentric', outer: options.radius, inset: 0 }
      : (options.radius ??
        (options.level === 'modal'
          ? { kind: 'modal', terminal: theme.terminal }
          : DEFAULT_SURFACE_RADIUS_ROLE[options.level]));
  const borderRadius =
    typeof options.radius === 'number'
      ? theme.terminal
        ? 0
        : lookRadius(theme.look, options.radius)
      : theme.terminal && options.level !== 'modal'
        ? 0
        : resolveCornerRadius(theme.look, radiusRole);

  let boxShadow: string | undefined = recipe.boxShadow ?? undefined;
  if (options.level === 'sheet' && options.lifted && !theme.terminal) {
    boxShadow =
      resolveElevationShadow(
        1,
        theme.isCustomLook ? theme.look : null,
        theme.colors,
        theme.dark,
        false,
      ) ?? undefined;
  }

  return {
    backgroundColor: recipe.background,
    borderColor: bordered ? recipe.border : undefined,
    borderWidth: bordered ? recipe.borderWidth : 0,
    borderRadius,
    boxShadow,
  };
}

export type TextFieldRecipe = {
  backgroundColor: string;
  borderColor: string;
  borderWidth: number;
  borderRadius: number;
  textColor: string;
  placeholderColor: string;
  focusRingColor: string;
  minHeight: number;
};

export function resolveTextFieldRecipe(
  theme: ResolvedTheme,
  options: {
    focused?: boolean;
    invalid?: boolean;
    disabled?: boolean;
    surface?: 'inline' | 'sheet' | 'group';
  } = {},
): TextFieldRecipe {
  const c = theme.colors;
  const surface = options.surface ?? 'inline';
  const baseBg = theme.surfaces[surface].background;
  const borderColor = options.invalid ? c.danger : options.focused ? c.accent : c.line;
  return {
    backgroundColor: baseBg,
    borderColor,
    borderWidth: theme.geometry.lineWidth,
    borderRadius: theme.terminal ? 0 : resolveCornerRadius(theme.look, { kind: 'row' }),
    textColor: options.disabled ? c.muted : c.text,
    placeholderColor: c.muted,
    focusRingColor: options.invalid
      ? withAlpha(c.danger, theme.highContrast ? 1 : 0.55)
      : theme.states.focusRing,
    minHeight: theme.terminal ? 24 : 32,
  };
}

export type SwitchRecipe = {
  trackWidth: number;
  trackHeight: number;
  trackPadding: number;
  trackRadius: number;
  trackBackgroundColor: string;
  thumbSize: number;
  thumbRadius: number;
  thumbBackgroundColor: string;
};

export function resolveSwitchRecipe(
  theme: ResolvedTheme,
  options: { checked: boolean; disabled?: boolean },
): SwitchRecipe {
  const trackHeight = 16;
  const trackPadding = 3;
  const thumbSize = trackHeight - trackPadding * 2;
  const c = theme.colors;
  return {
    trackWidth: 32,
    trackHeight,
    trackPadding,
    trackRadius: capsuleRadius(trackHeight),
    trackBackgroundColor: options.checked ? c.accent : withAlpha(c.text, theme.dark ? 0.22 : 0.18),
    thumbSize,
    thumbRadius: concentricRadius(
      capsuleRadius(trackHeight),
      trackPadding,
      capsuleRadius(thumbSize),
    ),
    thumbBackgroundColor: options.checked ? c.onAccent : c.background,
  };
}

export type CalloutTone = 'info' | 'warning' | 'danger' | 'success' | 'neutral';

export type CalloutRecipe = {
  backgroundColor: string;
  borderColor: string;
  borderWidth: number;
  borderRadius: number;
  accentColor: string;
  textColor: string;
  detailColor: string;
  defaultIcon: string;
};

export function resolveCalloutRecipe(
  theme: ResolvedTheme,
  options: { tone?: CalloutTone; surface?: 'panel' | 'canvas' } = {},
): CalloutRecipe {
  const tone: CalloutTone = options.tone ?? 'info';
  const c = theme.colors;
  const baseBg =
    options.surface === 'canvas'
      ? theme.surfaces.inline.background
      : theme.surfaces.group.background;
  const toneInfo: Record<CalloutTone, { accent: string; icon: string }> = {
    info: { accent: c.accentText, icon: 'info' },
    warning: { accent: c.warning, icon: 'warning' },
    danger: { accent: c.danger, icon: 'warning' },
    success: { accent: c.success, icon: 'check' },
    neutral: { accent: c.secondary, icon: 'info' },
  };
  const chosen = toneInfo[tone];
  const bg =
    tone === 'neutral' || theme.terminal
      ? baseBg
      : mix(baseBg, chosen.accent, theme.dark ? 0.12 : 0.08);
  const textColor =
    tone === 'neutral' ? c.text : resolveReadableToneForeground(chosen.accent, bg, theme);
  return {
    backgroundColor: bg,
    borderColor:
      tone === 'neutral' ? c.lineSoft : withAlpha(chosen.accent, theme.highContrast ? 0.8 : 0.3),
    borderWidth: theme.geometry.lineWidth,
    borderRadius: theme.terminal ? 0 : resolveCornerRadius(theme.look, { kind: 'row' }),
    accentColor: chosen.accent,
    textColor,
    detailColor: c.secondary,
    defaultIcon: chosen.icon,
  };
}

export const MODAL_WIDTHS = {
  sm: 380,
  md: 480,
  lg: 640,
  xl: 780,
} as const;

export type ModalSize = keyof typeof MODAL_WIDTHS;

export type DelayedLoadingTimerHandle = unknown;

export type DelayedLoadingControllerOptions = {
  /** Milliseconds before showing a spinner (default 300ms). */
  delay?: number;
  /** Minimum milliseconds to hold spinner visible once revealed (default 500ms). */
  minHold?: number;
  now?: () => number;
  schedule?: (fn: () => void, ms: number) => DelayedLoadingTimerHandle;
  cancel?: (handle: DelayedLoadingTimerHandle) => void;
  onChange: (visible: boolean) => void;
};

/**
 * Pure deterministic 300ms-delay / 500ms-min-hold loading visibility controller.
 * Keeps fast actions flicker-free while preventing abrupt spinner flashes once shown.
 */
export function createDelayedLoadingController(options: DelayedLoadingControllerOptions): {
  setLoading(active: boolean): void;
  isVisible(): boolean;
  dispose(): void;
} {
  const delay = options.delay ?? 300;
  const minHold = options.minHold ?? 500;
  const now = options.now ?? (() => Date.now());
  const schedule = options.schedule ?? ((fn, ms) => setTimeout(fn, ms));
  const cancel = options.cancel ?? ((id) => clearTimeout(id as ReturnType<typeof setTimeout>));

  let visible = false;
  let shownAt: number | null = null;
  let revealTimer: DelayedLoadingTimerHandle | null = null;
  let hideTimer: DelayedLoadingTimerHandle | null = null;

  const setVisible = (next: boolean) => {
    if (visible === next) return;
    visible = next;
    options.onChange(next);
  };

  const clearTimers = () => {
    if (revealTimer !== null) {
      cancel(revealTimer);
      revealTimer = null;
    }
    if (hideTimer !== null) {
      cancel(hideTimer);
      hideTimer = null;
    }
  };

  return {
    setLoading(active: boolean) {
      if (active) {
        if (hideTimer !== null) {
          cancel(hideTimer);
          hideTimer = null;
        }
        if (visible || revealTimer !== null) return;
        if (delay <= 0) {
          shownAt = now();
          setVisible(true);
          return;
        }
        revealTimer = schedule(() => {
          revealTimer = null;
          shownAt = now();
          setVisible(true);
        }, delay);
        return;
      }

      if (revealTimer !== null) {
        cancel(revealTimer);
        revealTimer = null;
      }
      if (!visible) return;
      const elapsed = shownAt === null ? minHold : now() - shownAt;
      const remaining = minHold - elapsed;
      if (remaining <= 0) {
        shownAt = null;
        setVisible(false);
        return;
      }
      if (hideTimer === null) {
        hideTimer = schedule(() => {
          hideTimer = null;
          shownAt = null;
          setVisible(false);
        }, remaining);
      }
    },
    isVisible: () => visible,
    dispose: clearTimers,
  };
}

export { STATUS_DOT_RADIUS, STATUS_DOT_SIZE, alphaHex };
