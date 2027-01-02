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
  FONT_SIZES,
  FONT_WEIGHTS,
  MOTION_TW,
  PILL,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  actionPressColorOf,
  alphaHex,
  capsuleRadius,
  compositeOver,
  concentricRadius,
  contrast,
  controlWellRadius,
  darkBackground,
  isSharpCornerLook,
  layeredColor,
  lookChoice,
  lookRadius,
  lookShadow,
  mix,
  outerConcentricRadius,
  proportionalLineHeight,
  resolveElevationShadow,
  resolveStatusDot,
  resolveSurfaceLightingShadow,
  resolveWellSurfaceLevel,
  withAlpha,
  type CornerRadiusRole,
  type ResolvedTheme,
  type StatusDotTone,
  type SurfaceLevel,
  type SurfaceVariant,
} from '../tokens/index.ts';
import { resolveThemeCornerRadius, resolveThemeNominalRadius } from '../runtime/contract.ts';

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

/** Backing surface context for transparent or surface-aware controls (supports mixed-polarity sidebars and floating overlays). */
export type ControlSurface = 'panel' | 'canvas' | 'group' | 'sheet' | 'floating';

export type ButtonRecipeInput = {
  emphasis?: ButtonEmphasis;
  tone?: ButtonTone;
  size?: ButtonSize;
  surface?: ControlSurface;
  /** Optional opaque backing color (e.g. tinted card fill) used to verify rest/hover/press contrast. */
  backdrop?: string;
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
  surface: ControlSurface;
  minHeight: number;
  paddingHorizontal: number;
  paddingVertical: number;
  borderRadius: number;
  backgroundColor: string | undefined;
  hoverBackgroundColor: string | undefined;
  pressBackgroundColor: string | undefined;
  terminalFocusBackgroundColor: string;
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
  minRatioOverride?: number,
): string {
  const minContrast = minRatioOverride ?? (theme.highContrast ? 7.0 : 4.5);
  const worst = (fg: string) =>
    surfaceBackgrounds.reduce(
      (acc, bg) => Math.min(acc, contrast(fg, bg)),
      Number.POSITIVE_INFINITY,
    );
  if (worst(toneColor) >= minContrast) return toneColor;
  const towardLight = '#ffffff';
  const towardDark = '#0d1016';
  const primaryToward = theme.dark ? towardLight : towardDark;
  const secondaryToward = theme.dark ? towardDark : towardLight;
  for (const toward of [primaryToward, secondaryToward]) {
    for (let step = 1; step <= 25; step += 1) {
      const candidate = mix(toneColor, toward, step * 0.04);
      if (worst(candidate) >= minContrast) return candidate;
    }
  }
  return worst(towardLight) >= worst(towardDark) ? towardLight : towardDark;
}

/** Ensures a semantic text color (e.g. danger label) stays legible on a given opaque surface. */
export function resolveReadableToneForeground(
  toneColor: string,
  surfaceBackground: string,
  theme: Pick<ResolvedTheme, 'dark' | 'highContrast'>,
  minRatioOverride?: number,
): string {
  const effectiveDark = darkBackground(surfaceBackground);
  return resolveReadableToneAcross(
    toneColor,
    [surfaceBackground],
    { dark: effectiveDark, highContrast: theme.highContrast },
    minRatioOverride,
  );
}

export type SemanticStatusTone = 'success' | 'warning' | 'danger';

/**
 * Resolves a semantic status foreground color (`success` | `warning` | `danger`) against
 * the actual backing surface (`panel`, `group`, `sheet`, `canvas`, etc.), guaranteeing
 * WCAG AA (>= 4.5:1) in standard contrast and AAA (>= 7.0:1) in high contrast across all Looks.
 */
export function resolveSurfaceStatusForeground(
  theme: ResolvedTheme,
  surface: SurfaceLevel,
  tone: SemanticStatusTone,
): string {
  return resolveReadableToneForeground(
    theme.colors[tone],
    theme.surfaces[surface].background,
    theme,
  );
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
  const surface: ControlSurface = input.surface ?? 'panel';
  const terminal = theme.terminal;
  const disabled = Boolean(input.disabled);
  const loading = Boolean(input.loading);
  const selected = Boolean(input.selected);
  const iconOnly = Boolean(input.iconOnly);
  const c = theme.colors;
  const surfaceRecipe = theme.surfaces[surface];
  const actualBackdrop = input.backdrop ?? surfaceRecipe.background;
  const hasExplicitBackdrop = Boolean(input.backdrop);
  const surfaceDark = darkBackground(actualBackdrop);
  const surfaceFg = surfaceRecipe.foregrounds;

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
      : resolveThemeCornerRadius(theme, { kind: 'control' });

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
      const rawHover = layeredColor(
        solid.fill,
        solid.foreground,
        'hover',
        theme.dark,
        theme.highContrast,
      );
      const hoverBg =
        contrast(solid.foreground, rawHover) >= minRatio
          ? rawHover
          : mix(
              solid.fill,
              contrast(solid.foreground, '#000000') >= contrast(solid.foreground, '#ffffff')
                ? '#000000'
                : '#ffffff',
              theme.highContrast ? 0.14 : 0.1,
            );
      const pressBg = actionPressColorOf(hoverBg, solid.foreground, theme.dark, minRatio);
      const fg = primaryDisabledTerminal ? c.muted : solid.foreground;
      return {
        emphasis,
        tone,
        size,
        surface,
        minHeight,
        paddingHorizontal,
        paddingVertical,
        borderRadius,
        backgroundColor: primaryDisabledTerminal ? c.raised : solid.fill,
        hoverBackgroundColor: primaryDisabledTerminal ? c.raised : hoverBg,
        pressBackgroundColor: primaryDisabledTerminal ? c.raised : pressBg,
        terminalFocusBackgroundColor: primaryDisabledTerminal ? c.raised : hoverBg,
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
                theme.highContrast,
              ) ?? undefined)
            : undefined,
        focusRingColor,
        focusBorderColor,
        pressScale,
        fontWeight: '500',
      };
    }

    const minTextRatio = theme.highContrast ? 7.0 : 4.5;
    const minUiRatio = theme.highContrast ? 4.5 : 3.0;
    const needsInvertedCanvasPrimary =
      !terminal &&
      !primaryDisabledTerminal &&
      surface === 'canvas' &&
      contrast(c.action, actualBackdrop) < minUiRatio;

    if (needsInvertedCanvasPrimary) {
      const targetDark = darkBackground(actualBackdrop);
      const fillCandidate = resolveReadableToneAcross(
        surfaceRecipe.foregrounds.text,
        [actualBackdrop],
        { dark: targetDark, highContrast: theme.highContrast },
        minUiRatio,
      );
      const solid = resolveOnSolidColor(fillCandidate, theme);
      const solidDark = darkBackground(solid.fill);
      const rawHover = layeredColor(
        solid.fill,
        solid.foreground,
        'hover',
        solidDark,
        theme.highContrast,
      );
      const hoverBg =
        contrast(solid.foreground, rawHover) >= minTextRatio &&
        contrast(rawHover, actualBackdrop) >= minUiRatio
          ? rawHover
          : mix(solid.fill, solid.foreground, theme.highContrast ? 0.14 : 0.1);
      const pressBg = actionPressColorOf(hoverBg, solid.foreground, solidDark, minTextRatio);
      return {
        emphasis,
        tone,
        size,
        surface,
        minHeight,
        paddingHorizontal,
        paddingVertical,
        borderRadius,
        backgroundColor: solid.fill,
        hoverBackgroundColor: hoverBg,
        pressBackgroundColor: pressBg,
        terminalFocusBackgroundColor: hoverBg,
        borderColor: undefined,
        borderWidth: 0,
        foregroundColor: solid.foreground,
        iconColor: solid.foreground,
        boxShadow:
          resolveElevationShadow(
            1,
            theme.isCustomLook ? theme.look : null,
            c,
            theme.dark,
            false,
            theme.highContrast,
          ) ?? undefined,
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
      surface,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: primaryDisabledTerminal ? c.raised : c.action,
      hoverBackgroundColor: primaryDisabledTerminal ? c.raised : c.actionHover,
      pressBackgroundColor: primaryDisabledTerminal ? c.raised : c.actionPress,
      terminalFocusBackgroundColor: primaryDisabledTerminal ? c.raised : c.actionHover,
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
              theme.highContrast,
            ) ?? undefined)
          : undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: '500',
    };
  }

  if (emphasis === 'default') {
    const baseFill =
      input.fill ??
      (surface === 'canvas' ? surfaceRecipe.states.hover : theme.surfaces.inline.background);
    const baseDark = darkBackground(baseFill);
    const selectedBg =
      surface === 'canvas'
        ? surfaceRecipe.states.selected
        : !terminal
          ? theme.surfaces.sheet.background
          : baseFill;
    const hoverBg = terminal
      ? c.pressed
      : layeredColor(
          baseFill,
          tone === 'danger' ? c.danger : surfaceFg.text,
          'hover',
          baseDark,
          theme.highContrast,
        );
    const pressBg = terminal
      ? c.pressed
      : layeredColor(
          baseFill,
          tone === 'danger' ? c.danger : surfaceFg.text,
          'press',
          baseDark,
          theme.highContrast,
        );
    const terminalFocusBg =
      surface === 'canvas' || hasExplicitBackdrop
        ? resolveOpaqueLayer(selectedBg, actualBackdrop)
        : c.pressed;
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(
              c.danger,
              [baseFill, selectedBg, hoverBg, pressBg, terminalFocusBg],
              {
                dark: baseDark,
                highContrast: theme.highContrast,
              },
            )
          : surface === 'canvas'
            ? surfaceFg.text
            : c.text;
    return {
      emphasis,
      tone,
      size,
      surface,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : baseFill,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      terminalFocusBackgroundColor: terminalFocusBg,
      borderColor:
        tone === 'danger'
          ? withAlpha(c.danger, theme.highContrast ? 0.8 : 0.35)
          : surface === 'canvas'
            ? withAlpha(surfaceFg.text, theme.highContrast ? 0.35 : 0.16)
            : c.lineSoft,
      borderWidth: terminal ? 0 : theme.geometry.lineWidth,
      foregroundColor: fg,
      iconColor: tone === 'danger' ? fg : surface === 'canvas' ? surfaceFg.secondary : c.secondary,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  if (emphasis === 'subtle') {
    const restBg = actualBackdrop;
    const groupBg =
      hasExplicitBackdrop || surface === 'canvas'
        ? actualBackdrop
        : theme.surfaces.group.background;
    const selectedBg =
      surface === 'canvas' ? surfaceRecipe.states.selected : theme.surfaces.group.states.selected;
    const clampTintedState = (candidate: string, state: 'hover' | 'press'): string => {
      if (!hasExplicitBackdrop || terminal) return candidate;
      const minRatio = theme.highContrast ? 7.0 : 4.5;
      const opaque = resolveOpaqueLayer(candidate, restBg);
      if (Math.max(contrast('#ffffff', opaque), contrast('#0d1016', opaque)) >= minRatio) {
        return candidate;
      }
      const toward = surfaceDark ? '#000000' : '#ffffff';
      return mix(restBg, toward, state === 'press' ? 0.18 : 0.1);
    };
    const hoverBg = clampTintedState(
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, surfaceDark ? 0.12 : 0.08)
        : surface === 'canvas'
          ? surfaceRecipe.states.quiet
          : theme.states.quiet,
      'hover',
    );
    const pressBg = clampTintedState(
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, surfaceDark ? 0.18 : 0.13)
        : surface === 'canvas'
          ? surfaceRecipe.states.press
          : theme.states.press,
      'press',
    );
    const sheetBg =
      hasExplicitBackdrop || surface === 'canvas'
        ? actualBackdrop
        : theme.surfaces.sheet.background;
    const terminalFocusBg =
      surface === 'canvas' || hasExplicitBackdrop
        ? resolveOpaqueLayer(selectedBg, restBg)
        : c.raised;
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(
              c.danger,
              [
                restBg,
                groupBg,
                sheetBg,
                terminalFocusBg,
                resolveOpaqueLayer(selectedBg, groupBg),
                ...(hasExplicitBackdrop || surface === 'canvas'
                  ? []
                  : [
                      resolveOpaqueLayer(theme.surfaces.group.states.hover, groupBg),
                      resolveOpaqueLayer(theme.surfaces.group.states.press, groupBg),
                    ]),
                resolveOpaqueLayer(hoverBg, restBg),
                resolveOpaqueLayer(pressBg, restBg),
                resolveOpaqueLayer(hoverBg, groupBg),
                resolveOpaqueLayer(pressBg, groupBg),
              ],
              { dark: surfaceDark, highContrast: theme.highContrast },
            )
          : hasExplicitBackdrop
            ? resolveReadableToneAcross(
                surfaceFg.text,
                [
                  restBg,
                  terminalFocusBg,
                  resolveOpaqueLayer(selectedBg, restBg),
                  resolveOpaqueLayer(hoverBg, restBg),
                  resolveOpaqueLayer(pressBg, restBg),
                ],
                { dark: surfaceDark, highContrast: theme.highContrast },
              )
            : surfaceFg.text;
    return {
      emphasis,
      tone,
      size,
      surface,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : undefined,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      terminalFocusBackgroundColor: terminalFocusBg,
      borderColor: undefined,
      borderWidth: 0,
      foregroundColor: fg,
      iconColor: tone === 'danger' ? fg : selected ? surfaceFg.accentText : surfaceFg.secondary,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  if (emphasis === 'quiet') {
    const restBg = actualBackdrop;
    const groupBg =
      hasExplicitBackdrop || surface === 'canvas'
        ? actualBackdrop
        : theme.surfaces.group.background;
    const selectedBg = surface === 'canvas' ? surfaceRecipe.states.selected : theme.states.selected;
    const clampTintedState = (candidate: string, state: 'hover' | 'press'): string => {
      if (!hasExplicitBackdrop || terminal) return candidate;
      const minRatio = theme.highContrast ? 7.0 : 4.5;
      const opaque = resolveOpaqueLayer(candidate, restBg);
      if (Math.max(contrast('#ffffff', opaque), contrast('#0d1016', opaque)) >= minRatio) {
        return candidate;
      }
      const toward = surfaceDark ? '#000000' : '#ffffff';
      return mix(restBg, toward, state === 'press' ? 0.18 : 0.1);
    };
    const hoverBg = clampTintedState(
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, surfaceDark ? 0.12 : 0.08)
        : surface === 'canvas'
          ? surfaceRecipe.states.hover
          : theme.states.hover,
      'hover',
    );
    const pressBg = clampTintedState(
      tone === 'danger' && !terminal
        ? withAlpha(c.danger, surfaceDark ? 0.18 : 0.13)
        : surface === 'canvas'
          ? surfaceRecipe.states.press
          : theme.states.press,
      'press',
    );
    const terminalFocusBg =
      surface === 'canvas' || hasExplicitBackdrop
        ? resolveOpaqueLayer(selectedBg, restBg)
        : c.raised;
    const fg =
      terminal && disabled
        ? c.muted
        : tone === 'danger'
          ? resolveReadableToneAcross(
              c.danger,
              [
                restBg,
                groupBg,
                terminalFocusBg,
                resolveOpaqueLayer(selectedBg, restBg),
                resolveOpaqueLayer(selectedBg, groupBg),
                resolveOpaqueLayer(hoverBg, restBg),
                resolveOpaqueLayer(pressBg, restBg),
                resolveOpaqueLayer(hoverBg, groupBg),
                resolveOpaqueLayer(pressBg, groupBg),
              ],
              { dark: surfaceDark, highContrast: theme.highContrast },
            )
          : selected
            ? resolveReadableToneAcross(
                surfaceFg.accentText,
                [
                  restBg,
                  terminalFocusBg,
                  resolveOpaqueLayer(selectedBg, restBg),
                  resolveOpaqueLayer(hoverBg, restBg),
                  resolveOpaqueLayer(pressBg, restBg),
                ],
                { dark: surfaceDark, highContrast: theme.highContrast },
              )
            : hasExplicitBackdrop
              ? resolveReadableToneAcross(
                  surfaceFg.secondary,
                  [
                    restBg,
                    terminalFocusBg,
                    resolveOpaqueLayer(hoverBg, restBg),
                    resolveOpaqueLayer(pressBg, restBg),
                  ],
                  { dark: surfaceDark, highContrast: theme.highContrast },
                )
              : surfaceFg.secondary;
    return {
      emphasis,
      tone,
      size,
      surface,
      minHeight,
      paddingHorizontal,
      paddingVertical,
      borderRadius,
      backgroundColor: selected ? selectedBg : undefined,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      terminalFocusBackgroundColor: terminalFocusBg,
      borderColor: undefined,
      borderWidth: 0,
      foregroundColor: fg,
      iconColor: tone === 'danger' || selected ? fg : surfaceFg.muted,
      boxShadow: undefined,
      focusRingColor,
      focusBorderColor,
      pressScale,
      fontWeight: selected ? '500' : '400',
    };
  }

  // emphasis === 'bare'
  const terminalFocusBg =
    surface === 'canvas' || hasExplicitBackdrop
      ? resolveOpaqueLayer(surfaceRecipe.states.selected, actualBackdrop)
      : c.raised;
  const bareBackdrops = hasExplicitBackdrop
    ? [actualBackdrop, terminalFocusBg]
    : surface === 'canvas'
      ? [surfaceRecipe.background, terminalFocusBg]
      : [
          theme.surfaces.panel.background,
          theme.surfaces.group.background,
          theme.surfaces.sheet.background,
          terminalFocusBg,
        ];
  const fg =
    terminal && disabled
      ? c.muted
      : tone === 'danger'
        ? resolveReadableToneAcross(c.danger, bareBackdrops, {
            dark: surfaceDark,
            highContrast: theme.highContrast,
          })
        : surfaceFg.text;
  return {
    emphasis,
    tone,
    size,
    surface,
    minHeight: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    borderRadius: 0,
    backgroundColor: undefined,
    hoverBackgroundColor: undefined,
    pressBackgroundColor: undefined,
    terminalFocusBackgroundColor: terminalFocusBg,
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
  hoverBackgroundColor: string;
  pressBackgroundColor: string;
  borderColor: string;
  borderWidth: number;
  foregroundColor: string;
  dotColor: string;
};

export function resolvePillRecipe(
  theme: ResolvedTheme,
  options: { tone?: PillTone; selected?: boolean; size?: 'sm' | 'md'; surface?: SurfaceLevel } = {},
): PillRecipe {
  const tone: PillTone = options.tone ?? 'neutral';
  const size = options.size ?? 'md';
  const surface: SurfaceLevel = options.surface ?? 'panel';
  const height = size === 'sm' ? 20 : 24;
  const borderRadius = theme.terminal || isSharpCornerLook(theme.look) ? 0 : capsuleRadius(height);
  const c = theme.colors;
  const isCanvas = surface === 'canvas';
  const canvasSurface = theme.surfaces.canvas;
  const backingBg = isCanvas ? canvasSurface.background : theme.surfaces.panel.background;
  const effectiveDark = isCanvas ? darkBackground(backingBg) : theme.dark;
  const effectiveTheme = { dark: effectiveDark, highContrast: theme.highContrast };
  const inkForLayers = isCanvas ? canvasSurface.foregrounds.text : c.text;
  const statusMap: Record<Exclude<PillTone, 'neutral'>, StatusDotTone> = {
    accent: 'accent',
    success: 'success',
    warning: 'warning',
    danger: 'danger',
  };

  if (tone === 'neutral') {
    const minRatio = theme.highContrast ? 7.0 : 4.5;
    const rawBg = isCanvas
      ? resolveOpaqueLayer(
          options.selected
            ? theme.highContrast && effectiveDark
              ? withAlpha(canvasSurface.foregrounds.text, 0.1)
              : canvasSurface.states.selected
            : withAlpha(canvasSurface.foregrounds.text, effectiveDark ? 0.08 : 0.06),
          backingBg,
        )
      : options.selected
        ? theme.surfaces.sheet.background
        : theme.surfaces.inline.background;
    const clampForContrast = (candidate: string, step: number): string =>
      theme.terminal ||
      Math.max(contrast('#ffffff', candidate), contrast('#0d1016', candidate)) >= minRatio
        ? candidate
        : mix(candidate, effectiveDark ? '#000000' : '#ffffff', step);
    const bg = clampForContrast(rawBg, 0.25);
    const hoverBg = theme.terminal
      ? c.pressed
      : clampForContrast(
          layeredColor(bg, inkForLayers, 'hover', effectiveDark, theme.highContrast),
          0.3,
        );
    const pressBg = theme.terminal
      ? c.pressed
      : clampForContrast(
          layeredColor(bg, inkForLayers, 'press', effectiveDark, theme.highContrast),
          0.4,
        );
    const baseFg = isCanvas
      ? options.selected
        ? canvasSurface.foregrounds.text
        : canvasSurface.foregrounds.secondary
      : options.selected
        ? c.text
        : c.secondary;
    const fg = resolveReadableToneAcross(baseFg, [bg, hoverBg, pressBg], effectiveTheme);
    const dotColor = resolveStatusDotColor(theme, 'muted', surface, bg);
    return {
      height,
      borderRadius,
      paddingHorizontal: size === 'sm' ? 7 : 9,
      backgroundColor: bg,
      hoverBackgroundColor: hoverBg,
      pressBackgroundColor: pressBg,
      borderColor: isCanvas
        ? resolveDividerColor(theme, { surface: 'canvas', strong: Boolean(options.selected) })
        : options.selected
          ? c.line
          : c.lineSoft,
      borderWidth: theme.terminal ? 0 : theme.geometry.lineWidth,
      foregroundColor: fg,
      dotColor,
    };
  }

  const dot = resolveStatusDot(statusMap[tone], c);
  const tintAlpha = effectiveDark
    ? options.selected
      ? theme.highContrast
        ? 0.12
        : 0.22
      : theme.highContrast
        ? 0.08
        : 0.16
    : options.selected
      ? theme.highContrast
        ? 0.12
        : 0.16
      : 0.1;
  const bg = theme.terminal ? c.raised : mix(backingBg, dot.color, tintAlpha);
  const hoverBg = theme.terminal
    ? c.pressed
    : layeredColor(bg, inkForLayers, 'hover', effectiveDark, theme.highContrast);
  const rawPress = theme.terminal
    ? c.pressed
    : layeredColor(bg, inkForLayers, 'press', effectiveDark, theme.highContrast);
  const minRatio = theme.highContrast ? 7.0 : 4.5;
  const pressBg =
    theme.terminal ||
    Math.max(contrast('#ffffff', rawPress), contrast('#0d1016', rawPress)) >= minRatio
      ? rawPress
      : mix(bg, effectiveDark ? '#000000' : '#ffffff', theme.highContrast ? 0.16 : 0.12);
  const fg = resolveReadableToneAcross(
    tone === 'accent'
      ? isCanvas
        ? canvasSurface.foregrounds.accentText
        : c.accentText
      : dot.color,
    [bg, hoverBg, pressBg],
    effectiveTheme,
  );
  const dotColor = resolveStatusDotColor(theme, statusMap[tone], surface, bg);
  return {
    height,
    borderRadius,
    paddingHorizontal: size === 'sm' ? 7 : 9,
    backgroundColor: bg,
    hoverBackgroundColor: hoverBg,
    pressBackgroundColor: pressBg,
    borderColor: theme.terminal
      ? c.line
      : resolveOpaqueLayer(withAlpha(dotColor, options.selected ? 0.45 : 0.28), backingBg),
    borderWidth: theme.terminal ? 0 : theme.geometry.lineWidth,
    foregroundColor: fg,
    dotColor,
  };
}

export type SegmentedRecipe = {
  wellPadding: number;
  wellBackgroundColor: string;
  wellBorderColor: string | undefined;
  wellBorderWidth: number;
  wellBoxShadow: string | undefined;
  wellRadius: number;
  segmentRadius: number;
  segmentMinHeight: number;
  /** Dedicated selected thumb surface, strictly distinct from `hoverBackgroundColor`. */
  selectedBackgroundColor: string;
  selectedBoxShadow: string | undefined;
  selectedForegroundColor: string;
  unselectedForegroundColor: string;
  countColor: string;
  hoverBackgroundColor: string;
  pressBackgroundColor: string;
};

/** Computes the elevated thumb shadow/ring for `SegmentedControl`. */
export function resolveSegmentedThumbShadow(theme: ResolvedTheme): string | undefined {
  if (theme.terminal) return undefined;
  const c = theme.colors;
  const high = theme.highContrast || lookChoice(theme.look, 'contrast') === 'high';
  const inkRing = `inset 0 0 0 1px ${high ? c.line : withAlpha(c.text, 0.07)}`;
  const lifted = theme.geometry.elevation === 'lifted';
  if (!lifted) return inkRing;
  if (high) {
    return `${inkRing}, 0 1px 2px ${theme.dark ? '#0000004d' : withAlpha(c.text, 0.06)}`;
  }
  return theme.dark
    ? `inset 0 1px 0 ${c.highlight}, ${inkRing}, 0 1px 2px #0000004d`
    : `0 1px 2px ${withAlpha(c.text, 0.045)}`;
}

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
  const segmentRadius = terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'control' });
  const wellRadius = terminal ? 0 : outerConcentricRadius(segmentRadius, wellPadding);
  const well = resolveSurfaceStyle(theme, {
    level: resolveWellSurfaceLevel(theme),
    variant: 'well',
    bordered: true,
    radius: wellRadius,
  });
  const selectedBackgroundColor = terminal
    ? c.raised
    : theme.dark
      ? theme.surfaces.inline.background
      : theme.surfaces.sheet.background;
  const hoverLayer = theme.states.hover;
  const pressLayer = theme.states.press;
  const wellBg = well.backgroundColor;
  const hoverBg = terminal ? c.raised : resolveOpaqueLayer(hoverLayer, wellBg);
  const pressBg = terminal ? c.pressed : resolveOpaqueLayer(pressLayer, wellBg);
  const contrastCtx = { dark: theme.dark, highContrast: theme.highContrast };
  const selectedForegroundColor = resolveReadableToneAcross(
    c.text,
    [selectedBackgroundColor],
    contrastCtx,
  );
  const unselectedForegroundColor = resolveReadableToneAcross(
    c.secondary,
    [wellBg, hoverBg, pressBg],
    contrastCtx,
  );
  const countColor = resolveReadableToneAcross(
    c.muted,
    [wellBg, selectedBackgroundColor, hoverBg, pressBg],
    contrastCtx,
  );

  return {
    wellPadding,
    wellBackgroundColor: wellBg,
    wellBorderColor: well.borderColor,
    wellBorderWidth: well.borderWidth,
    wellBoxShadow: well.boxShadow,
    wellRadius,
    segmentRadius,
    segmentMinHeight: terminal ? 22 : size === 'sm' ? 24 : 28,
    selectedBackgroundColor,
    selectedBoxShadow: resolveSegmentedThumbShadow(theme),
    selectedForegroundColor,
    unselectedForegroundColor,
    countColor,
    hoverBackgroundColor: hoverLayer,
    pressBackgroundColor: pressLayer,
  };
}

export type TabVariant = 'underline' | 'pill' | 'segmented' | 'strip';

export type TabRecipe = {
  variant: TabVariant;
  surface: SurfaceLevel;
  trackPadding: number;
  trackGap: number;
  trackRadius: number;
  trackBackgroundColor: string;
  trackBorderColor: string | undefined;
  trackBorderWidth: number;
  trackBoxShadow: string | undefined;
  tabRadius: number;
  tabMinHeight: number;
  tabPaddingHorizontal: number;
  indicatorRadius: number;
  indicatorBackgroundColor: string;
  indicatorBoxShadow: string | undefined;
  indicatorBorderColor: string | undefined;
  indicatorBorderWidth: number;
  selectedTextColor: string;
  unselectedTextColor: string;
  disabledTextColor: string;
  hoverBackgroundColor: string;
  pressBackgroundColor: string;
};

/**
 * Resolves composable `Tabs` / `Tab` recipes across all four canonical tab presentations
 * (`underline`, `pill`, `segmented`, `strip`) with WCAG AA/AAA foreground contrast,
 * dedicated `selected` surfaces distinct from hover, and sharp 0px corner enforcement on
 * `bauhaus` / zero-radius / terminal looks.
 */
export function resolveTabRecipe(
  theme: ResolvedTheme,
  options: {
    variant?: TabVariant;
    surface?: SurfaceLevel;
    size?: 'sm' | 'md';
  } = {},
): TabRecipe {
  const variant = options.variant ?? 'pill';
  const surface = options.surface ?? 'panel';
  const size = options.size ?? 'md';
  const terminal = theme.terminal;
  const sharp = terminal || isSharpCornerLook(theme.look);
  const c = theme.colors;
  const hostTier = theme.surfaces[surface];
  const hostBg = hostTier.background;
  const contrastCtx = { dark: darkBackground(hostBg), highContrast: theme.highContrast };

  const tabMinHeight = terminal ? 22 : size === 'sm' ? 26 : 30;
  const tabPaddingHorizontal = terminal ? 6 : size === 'sm' ? 8 : 10;

  if (variant === 'segmented') {
    const seg = resolveSegmentedRecipe(theme, { size });
    const disabledTextColor = resolveReadableToneAcross(
      c.muted,
      [seg.wellBackgroundColor],
      contrastCtx,
    );
    return {
      variant,
      surface,
      trackPadding: seg.wellPadding,
      trackGap: 2,
      trackRadius: sharp ? 0 : seg.wellRadius,
      trackBackgroundColor: seg.wellBackgroundColor,
      trackBorderColor: seg.wellBorderColor,
      trackBorderWidth: seg.wellBorderWidth,
      trackBoxShadow: seg.wellBoxShadow,
      tabRadius: sharp ? 0 : seg.segmentRadius,
      tabMinHeight: seg.segmentMinHeight,
      tabPaddingHorizontal,
      indicatorRadius: sharp ? 0 : seg.segmentRadius,
      indicatorBackgroundColor: seg.selectedBackgroundColor,
      indicatorBoxShadow: seg.selectedBoxShadow,
      indicatorBorderColor: theme.highContrast && !terminal ? c.line : undefined,
      indicatorBorderWidth: theme.highContrast && !terminal ? theme.geometry.lineWidth : 0,
      selectedTextColor: seg.selectedForegroundColor,
      unselectedTextColor: seg.unselectedForegroundColor,
      disabledTextColor,
      hoverBackgroundColor: seg.hoverBackgroundColor,
      pressBackgroundColor: seg.pressBackgroundColor,
    };
  }

  const hoverLayer = hostTier.states.hover;
  const pressLayer = hostTier.states.press;
  const hoverBg = terminal ? c.raised : resolveOpaqueLayer(hoverLayer, hostBg);
  const pressBg = terminal ? c.pressed : resolveOpaqueLayer(pressLayer, hostBg);

  if (variant === 'underline') {
    const indicatorColor = resolveReadableToneAcross(
      c.accent,
      [hostBg],
      contrastCtx,
      theme.highContrast ? 4.5 : 3.0,
    );
    const selectedTextColor = resolveReadableToneAcross(
      c.accentText,
      [hostBg, hoverBg, pressBg],
      contrastCtx,
    );
    const unselectedTextColor = resolveReadableToneAcross(
      hostTier.foregrounds.secondary,
      [hostBg, hoverBg, pressBg],
      contrastCtx,
    );
    const disabledTextColor = resolveReadableToneAcross(
      hostTier.foregrounds.muted,
      [hostBg],
      contrastCtx,
    );
    return {
      variant,
      surface,
      trackPadding: 0,
      trackGap: 2,
      trackRadius: 0,
      trackBackgroundColor: 'transparent',
      trackBorderColor: c.lineSoft,
      trackBorderWidth: theme.geometry.lineWidth,
      trackBoxShadow: undefined,
      tabRadius: 0,
      tabMinHeight,
      tabPaddingHorizontal,
      indicatorRadius: sharp ? 0 : 1,
      indicatorBackgroundColor: indicatorColor,
      indicatorBoxShadow: undefined,
      indicatorBorderColor: undefined,
      indicatorBorderWidth: 0,
      selectedTextColor,
      unselectedTextColor,
      disabledTextColor,
      hoverBackgroundColor: hoverLayer,
      pressBackgroundColor: pressLayer,
    };
  }

  // 'pill' and 'strip' share host-surface selected indicator and concentric control radius.
  const tabRadius = sharp ? 0 : resolveThemeCornerRadius(theme, { kind: 'control' });
  const selectedLayer = terminal ? c.raised : hostTier.states.selected;
  const selectedBg = terminal ? c.raised : resolveOpaqueLayer(selectedLayer, hostBg);
  const selectedTextColor = resolveReadableToneAcross(
    hostTier.foregrounds.text,
    [selectedBg],
    contrastCtx,
  );
  const unselectedTextColor = resolveReadableToneAcross(
    hostTier.foregrounds.secondary,
    [hostBg, hoverBg, pressBg],
    contrastCtx,
  );
  const disabledTextColor = resolveReadableToneAcross(
    hostTier.foregrounds.muted,
    [hostBg],
    contrastCtx,
  );

  return {
    variant,
    surface,
    trackPadding: 0,
    trackGap: variant === 'strip' ? 2 : 4,
    trackRadius: 0,
    trackBackgroundColor: 'transparent',
    trackBorderColor: undefined,
    trackBorderWidth: 0,
    trackBoxShadow: undefined,
    tabRadius,
    tabMinHeight,
    tabPaddingHorizontal,
    indicatorRadius: tabRadius,
    indicatorBackgroundColor: selectedLayer,
    indicatorBoxShadow: undefined,
    indicatorBorderColor: theme.highContrast && !terminal ? c.line : undefined,
    indicatorBorderWidth: theme.highContrast && !terminal ? theme.geometry.lineWidth : 0,
    selectedTextColor,
    unselectedTextColor,
    disabledTextColor,
    hoverBackgroundColor: hoverLayer,
    pressBackgroundColor: pressLayer,
  };
}

export type SurfaceStyleOptions = {
  level: SurfaceLevel;
  variant?: SurfaceVariant;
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
  const variant: SurfaceVariant = options.variant ?? 'default';
  const recipe = theme.surfaces[options.level];
  const bordered =
    options.bordered ??
    (variant !== 'default' || (options.level !== 'canvas' && options.level !== 'panel'));
  const radiusRole: CornerRadiusRole =
    typeof options.radius === 'number'
      ? { kind: 'concentric', outer: options.radius, inset: 0 }
      : (options.radius ??
        (options.level === 'modal'
          ? { kind: 'modal', terminal: theme.terminal }
          : DEFAULT_SURFACE_RADIUS_ROLE[options.level]));
  const borderRadius =
    typeof options.radius === 'number'
      ? resolveThemeNominalRadius(theme, options.radius)
      : theme.terminal && options.level !== 'modal'
        ? 0
        : resolveThemeCornerRadius(theme, radiusRole);

  let boxShadow: string | undefined = recipe.boxShadow ?? undefined;
  if (variant === 'well' || variant === 'tile') {
    boxShadow =
      resolveSurfaceLightingShadow(
        variant,
        theme.isCustomLook ? theme.look : null,
        theme.colors,
        theme.dark,
        theme.highContrast,
        theme.terminal,
      ) ?? undefined;
  } else if (options.level === 'sheet' && options.lifted && !theme.terminal) {
    boxShadow =
      resolveElevationShadow(
        1,
        theme.isCustomLook ? theme.look : null,
        theme.colors,
        theme.dark,
        false,
        theme.highContrast,
      ) ?? undefined;
  }

  const borderColor = bordered
    ? variant !== 'default' && theme.highContrast
      ? theme.colors.line
      : recipe.border
    : undefined;

  return {
    backgroundColor: recipe.background,
    borderColor,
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
  errorTextColor: string;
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
  const errorTextColor = resolveReadableToneAcross(
    c.danger,
    [
      theme.surfaces.panel.background,
      theme.surfaces.group.background,
      theme.surfaces.sheet.background,
    ],
    theme,
  );
  return {
    backgroundColor: baseBg,
    borderColor,
    borderWidth: theme.geometry.lineWidth,
    borderRadius: theme.terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'row' }),
    textColor: options.disabled ? c.muted : c.text,
    placeholderColor: c.muted,
    errorTextColor,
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
  trackBorderColor: string | undefined;
  thumbSize: number;
  thumbRadius: number;
  thumbBackgroundColor: string;
  /** Horizontal thumb offset in points (0 unchecked, +/-travel checked for LTR/RTL). */
  thumbTranslateX: number;
};

/**
 * Resolves `Switch` geometry, thumb displacement, and contrast-verified track/thumb colors.
 * Guarantees >= 3.0:1 non-text contrast (WCAG 1.4.11) between thumb and track in both
 * checked and unchecked states across all light and dark Looks.
 */
export function resolveSwitchRecipe(
  theme: ResolvedTheme,
  options: { checked: boolean; disabled?: boolean; rtl?: boolean; touch?: boolean },
): SwitchRecipe {
  const touch = Boolean(options.touch) && !theme.terminal;
  const trackWidth = touch ? 44 : 32;
  const trackHeight = touch ? 26 : 16;
  const trackPadding = touch ? 2 : 3;
  const thumbSize = trackHeight - trackPadding * 2;
  const travel = trackWidth - trackPadding * 2 - thumbSize;
  const thumbTranslateX = options.checked ? (options.rtl ? -travel : travel) : 0;
  const sharp = theme.terminal || isSharpCornerLook(theme.look);
  const trackRadius = sharp ? 0 : capsuleRadius(trackHeight);
  const thumbRadius = sharp
    ? 0
    : concentricRadius(capsuleRadius(trackHeight), trackPadding, capsuleRadius(thumbSize));
  const c = theme.colors;
  const panelBg = theme.surfaces.panel.background;
  const groupBg = theme.surfaces.group.background;

  const boundaryMin = theme.highContrast ? 4.5 : 3.0;

  if (options.checked) {
    const thumbColor =
      contrast(c.onAccent, c.accent) >= 3.0
        ? c.onAccent
        : resolveOnSolidColor(c.accent, theme).foreground;
    const needsTrackBorder =
      theme.highContrast ||
      Math.min(contrast(c.accent, panelBg), contrast(c.accent, groupBg)) < boundaryMin;
    const trackBorderColor = needsTrackBorder
      ? resolveReadableToneAcross(c.line, [panelBg, groupBg], theme, boundaryMin)
      : undefined;
    return {
      trackWidth,
      trackHeight,
      trackPadding,
      trackRadius,
      trackBackgroundColor: c.accent,
      trackBorderColor,
      thumbSize,
      thumbRadius,
      thumbBackgroundColor: thumbColor,
      thumbTranslateX,
    };
  }

  // Unchecked state: ensure thumb vs composited track >= 3.0:1 and track boundary >= 3.0:1
  // (>= 4.5:1 in highContrast) on both panel and group surfaces across all 36 built-in themes.
  const trackAlpha = theme.dark
    ? theme.highContrast
      ? 0.34
      : 0.26
    : theme.highContrast
      ? 0.44
      : 0.36;
  const trackBg = withAlpha(c.text, trackAlpha);
  const opaqueOnPanel = compositeOver(trackBg, panelBg);
  const opaqueOnGroup = compositeOver(trackBg, groupBg);
  const preferredThumb = theme.dark ? c.text : '#ffffff';
  const thumbColor = resolveReadableToneAcross(
    preferredThumb,
    [opaqueOnPanel, opaqueOnGroup],
    theme,
    3.0,
  );
  const needsTrackBorder =
    theme.highContrast ||
    Math.min(contrast(opaqueOnPanel, panelBg), contrast(opaqueOnGroup, groupBg)) < boundaryMin;
  const trackBorderColor = needsTrackBorder
    ? resolveReadableToneAcross(c.line, [panelBg, groupBg], theme, boundaryMin)
    : undefined;

  return {
    trackWidth,
    trackHeight,
    trackPadding,
    trackRadius,
    trackBackgroundColor: trackBg,
    trackBorderColor,
    thumbSize,
    thumbRadius,
    thumbBackgroundColor: thumbColor,
    thumbTranslateX,
  };
}

export type ListRowDangerRecipe = {
  foregroundColor: string;
};

/**
 * Resolves danger text/icon color for `ListRow` and sheet-hosted error titles by delegating
 * directly to the hosting `Button(emphasis="subtle", tone="danger")` recipe so static and
 * interactive rows share a single contrast-verified derivation across panel, group, and sheet.
 */
export function resolveListRowDangerRecipe(
  theme: ResolvedTheme,
  options: { selected?: boolean; disabled?: boolean } = {},
): ListRowDangerRecipe {
  const button = resolveButtonRecipe(theme, {
    emphasis: 'subtle',
    tone: 'danger',
    selected: options.selected,
    disabled: options.disabled,
  });
  return { foregroundColor: button.foregroundColor };
}

export type MenuItemRecipe = {
  hoverBackgroundColor: string;
  pressBackgroundColor: string;
  labelColor: string;
  iconColor: string;
  rowRadius: number;
};

/** Solves `MenuItem` colors and concentric row radius on `surfaces.floating`. */
export function resolveMenuItemRecipe(
  theme: ResolvedTheme,
  options: { destructive?: boolean; disabled?: boolean; popupPadding?: number } = {},
): MenuItemRecipe {
  const floating = theme.surfaces.floating;
  const floatingDark = darkBackground(floating.background);
  const c = theme.colors;
  const destructive = Boolean(options.destructive);
  const hoverBg =
    destructive && !theme.terminal
      ? withAlpha(c.danger, floatingDark ? 0.12 : 0.08)
      : floating.states.hover;
  const pressBg =
    destructive && !theme.terminal
      ? withAlpha(c.danger, floatingDark ? 0.18 : 0.13)
      : floating.states.press;
  const dangerFg = resolveReadableToneAcross(
    c.danger,
    [
      floating.background,
      resolveOpaqueLayer(hoverBg, floating.background),
      resolveOpaqueLayer(pressBg, floating.background),
    ],
    { dark: floatingDark, highContrast: theme.highContrast },
  );
  const popupOuterRadius = theme.terminal
    ? 0
    : resolveThemeCornerRadius(theme, { kind: 'floating' });
  const rowRadius = theme.terminal
    ? 0
    : concentricRadius(popupOuterRadius, options.popupPadding ?? 4, 4);

  return {
    hoverBackgroundColor: hoverBg,
    pressBackgroundColor: pressBg,
    labelColor: options.disabled
      ? floating.foregrounds.muted
      : destructive
        ? dangerFg
        : floating.foregrounds.text,
    iconColor: options.disabled
      ? floating.foregrounds.muted
      : destructive
        ? dangerFg
        : floating.foregrounds.secondary,
    rowRadius,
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
  titleColor: string;
  detailColor: string;
  iconBoxBackgroundColor: string;
  iconBoxBorderColor: string;
  defaultIcon: string;
};

export function resolveCalloutRecipe(
  theme: ResolvedTheme,
  options: { tone?: CalloutTone; surface?: 'panel' | 'canvas' } = {},
): CalloutRecipe {
  const tone: CalloutTone = options.tone ?? 'info';
  const surface = options.surface ?? 'panel';
  const c = theme.colors;
  const isCanvas = surface === 'canvas';
  const hostSurface = isCanvas ? theme.surfaces.canvas : theme.surfaces.panel;
  const surfaceDark = darkBackground(hostSurface.background);
  const baseBg = isCanvas ? hostSurface.states.quiet : theme.surfaces.group.background;
  const iconBoxBg = isCanvas ? hostSurface.states.hover : theme.surfaces.group.background;

  const toneInfo: Record<CalloutTone, { accent: string; icon: string }> = {
    info: { accent: isCanvas ? hostSurface.foregrounds.accentText : c.accentText, icon: 'info' },
    warning: { accent: c.warning, icon: 'warning' },
    danger: { accent: c.danger, icon: 'warning' },
    success: { accent: c.success, icon: 'check' },
    neutral: { accent: hostSurface.foregrounds.secondary, icon: 'info' },
  };
  const chosen = toneInfo[tone];
  const bg =
    tone === 'neutral' || theme.terminal
      ? baseBg
      : mix(baseBg, chosen.accent, surfaceDark ? 0.14 : 0.08);
  const bgDark = darkBackground(bg);
  const readableAccent =
    tone === 'neutral'
      ? hostSurface.foregrounds.secondary
      : resolveReadableToneAcross(chosen.accent, [bg, iconBoxBg, hostSurface.background], {
          dark: bgDark,
          highContrast: theme.highContrast,
        });
  const textColor = tone === 'neutral' ? hostSurface.foregrounds.text : readableAccent;
  const titleColor = resolveReadableToneAcross(
    hostSurface.foregrounds.text,
    [bg, hostSurface.background],
    { dark: bgDark, highContrast: theme.highContrast },
  );
  const detailColor = resolveReadableToneAcross(
    hostSurface.foregrounds.muted,
    [bg, hostSurface.background],
    { dark: bgDark, highContrast: theme.highContrast },
  );

  return {
    backgroundColor: bg,
    borderColor:
      tone === 'neutral'
        ? isCanvas
          ? withAlpha(hostSurface.foregrounds.text, theme.highContrast ? 0.35 : 0.14)
          : c.lineSoft
        : withAlpha(readableAccent, theme.highContrast ? 0.8 : 0.32),
    borderWidth: theme.geometry.lineWidth,
    borderRadius: theme.terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'row' }),
    accentColor: readableAccent,
    textColor,
    titleColor,
    detailColor,
    iconBoxBackgroundColor: iconBoxBg,
    iconBoxBorderColor: isCanvas
      ? withAlpha(hostSurface.foregrounds.text, theme.highContrast ? 0.35 : 0.14)
      : c.lineSoft,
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

/**
 * Resolves a WCAG-verified `StatusDot` color against the actual backing surface (or an explicit
 * opaque background), guaranteeing >= 3.0:1 UI contrast (>= 4.5:1 under high contrast) across
 * all 36 built-in themes and mixed-polarity dark sidebars (`surface="canvas"`).
 */
export function resolveStatusDotColor(
  theme: ResolvedTheme,
  tone: StatusDotTone = 'muted',
  surface: SurfaceLevel = 'panel',
  backgroundOverride?: string,
): string {
  const baseColor = resolveStatusDot(tone, theme.colors).color;
  const backdrop = backgroundOverride ?? theme.surfaces[surface].background;
  const minUiContrast = theme.highContrast ? 4.5 : 3.0;
  return resolveReadableToneAcross(
    baseColor,
    [backdrop],
    { dark: darkBackground(backdrop), highContrast: theme.highContrast },
    minUiContrast,
  );
}

/**
 * Resolves a semantic hairline divider color scoped to `surface`, preventing light-theme opaque
 * hairlines (e.g. Paper Light `#e5ddcc`) from flaring harshly on dark `canvas` sidebars.
 */
export function resolveDividerColor(
  theme: ResolvedTheme,
  options: { readonly surface?: SurfaceLevel; readonly strong?: boolean } = {},
): string {
  const surface = options.surface ?? 'panel';
  if (surface === 'canvas') {
    const canvas = theme.surfaces.canvas;
    const isDark = darkBackground(canvas.background);
    const alpha = isDark ? (options.strong ? 0.24 : 0.14) : options.strong ? 0.18 : 0.1;
    return resolveOpaqueLayer(withAlpha(canvas.foregrounds.text, alpha), canvas.background);
  }
  return options.strong ? theme.colors.line : theme.colors.lineSoft;
}

export type FocusRingStyle =
  | { readonly backgroundColor: string }
  | {
      readonly outlineStyle: 'solid';
      readonly outlineWidth: number;
      readonly outlineColor: string;
      readonly outlineOffset: number;
    };

/**
 * Canonical inset focus ring for quiet/bare controls and interactive rows.
 * Terminal mode uses a solid raised surface highlight instead of CSS outlines.
 */
export function resolveFocusRingStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'colors' | 'states'>,
  options: { readonly offset?: number; readonly width?: number; readonly color?: string } = {},
): FocusRingStyle {
  if (theme.terminal) return { backgroundColor: theme.colors.raised };
  return {
    outlineStyle: 'solid',
    outlineWidth: options.width ?? 2,
    outlineColor: options.color ?? theme.states.focusRing,
    outlineOffset: options.offset ?? -2,
  };
}

/**
 * Canonical focus style for bordered controls and text inputs (accent border + subtle hover tint;
 * solid raised fill in terminal mode).
 */
export function resolveControlFocusStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'colors' | 'states'>,
): { readonly backgroundColor: string; readonly borderColor?: string } {
  if (theme.terminal) return { backgroundColor: theme.colors.raised };
  return {
    backgroundColor: theme.states.hover,
    borderColor: theme.colors.accent,
  };
}

/**
 * Canonical disabled style (50% opacity in GUI; flat background fill in terminal mode).
 */
export function resolveDisabledStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'colors'>,
): { readonly backgroundColor: string } | { readonly opacity: number } {
  return theme.terminal ? { backgroundColor: theme.colors.background } : { opacity: 0.5 };
}

/**
 * Canonical hover-out color/opacity transition for interactive controls.
 * Omitted cleanly in terminal mode and when reduced motion is active.
 */
export function resolveInteractiveTransition(
  theme: Pick<ResolvedTheme, 'terminal' | 'reducedMotion' | 'motion'>,
): { readonly transition?: string } {
  return theme.terminal || theme.reducedMotion
    ? {}
    : {
        transition: `colors ${theme.motion.hoverOut}ms ${theme.motion.easeOut}, opacity ${theme.motion.hoverOut}ms ${theme.motion.easeOut}`,
      };
}

/**
 * Pure floating popup surface recipe shared by popovers, menus, and custom select dropdowns.
 */
export function resolveFloatingSurfaceStyle(
  theme: ResolvedTheme,
  options: { readonly padding?: number; readonly maxWidth?: number | '100%' } = {},
): {
  readonly padding: number;
  readonly minHeight: number;
  readonly maxWidth?: number | '100%';
  readonly backgroundColor: string;
  readonly borderWidth: number;
  readonly borderColor: string;
  readonly borderRadius: number;
  readonly boxShadow?: string;
} {
  return {
    padding: options.padding ?? 4,
    minHeight: 0,
    ...(options.maxWidth !== undefined ? { maxWidth: options.maxWidth } : {}),
    backgroundColor: theme.surfaces.floating.background,
    borderWidth: theme.geometry.lineWidth,
    borderColor:
      theme.highContrast || theme.geometry.lineWidth > 1
        ? theme.surfaces.floating.border
        : theme.colors.lineSoft,
    borderRadius: theme.terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'floating' }),
    ...(theme.terminal || !theme.surfaces.floating.boxShadow
      ? {}
      : { boxShadow: theme.surfaces.floating.boxShadow }),
  };
}

/**
 * Canonical row geometry for items inside floating menus and custom select popovers.
 */
export function resolveMenuRowStyle(theme: ResolvedTheme): {
  readonly minHeight: number;
  readonly paddingHorizontal: number;
  readonly paddingVertical: number;
  readonly borderRadius: number;
  readonly flexDirection: 'row';
  readonly alignItems: 'center';
  readonly justifyContent: 'flex-start';
  readonly gap: number;
} {
  return {
    minHeight: 32,
    paddingHorizontal: 8,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: theme.terminal ? 0 : resolveThemeCornerRadius(theme, { kind: 'row' }),
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'flex-start',
    gap: 8,
  };
}

/**
 * Canonical raised segmented-control active thumb style (sheet surface + look shadow + HC border).
 */
export function resolveSegmentedThumbStyle(theme: ResolvedTheme): {
  readonly backgroundColor: string;
  readonly boxShadow?: string;
  readonly borderWidth?: number;
  readonly borderColor?: string;
} {
  const shadow = resolveSegmentedThumbShadow(theme);
  return {
    backgroundColor: theme.surfaces.sheet.background,
    ...(shadow ? { boxShadow: shadow } : {}),
    ...(theme.highContrast
      ? { borderWidth: theme.geometry.lineWidth, borderColor: theme.colors.line }
      : {}),
  };
}

/**
 * Canonical pill/rounded control geometry shared by standalone toolbar/chip controls.
 */
export function resolveControlStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'look'>,
  options: { readonly touch?: boolean; readonly radius?: number } = {},
): {
  readonly minHeight: number;
  readonly paddingHorizontal: number;
  readonly paddingVertical: number;
  readonly borderRadius: number;
  readonly justifyContent: 'center';
} {
  return {
    minHeight: options.touch ? 36 : 32,
    paddingHorizontal: 10,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: theme.terminal ? 0 : lookRadius(theme.look, options.radius ?? PILL),
    justifyContent: 'center',
  };
}

/**
 * Canonical surface-aware selected row fill (solid `raised` fill in terminal mode).
 */
export function resolveSelectedRowStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'colors' | 'surfaces'>,
  surface: SurfaceLevel = 'panel',
): { readonly backgroundColor: string } {
  return {
    backgroundColor: theme.terminal ? theme.colors.raised : theme.surfaces[surface].states.selected,
  };
}

/**
 * Pure sheet card/container surface recipe shared by panels, bubble menus, storage cards,
 * and editor blocks. Omits `boxShadow` in terminal mode and when `lifted` is false.
 */
export function resolveSheetStyle(
  theme: ResolvedTheme,
  options: { readonly radius?: number; readonly lifted?: boolean } = {},
): {
  readonly backgroundColor: string;
  readonly borderWidth: number;
  readonly borderColor: string;
  readonly borderRadius: number;
  readonly boxShadow?: string;
} {
  const surface = resolveSurfaceStyle(theme, {
    level: 'sheet',
    radius: options.radius ?? 12,
    lifted: options.lifted ?? false,
    bordered: true,
  });
  return {
    backgroundColor: surface.backgroundColor,
    borderWidth: surface.borderWidth,
    borderColor: surface.borderColor ?? theme.colors.lineSoft,
    borderRadius: surface.borderRadius,
    ...(surface.boxShadow ? { boxShadow: surface.boxShadow } : {}),
  };
}

/**
 * Canonical horizontal hairline separator inside floating menus and action popovers.
 */
export function resolveMenuSeparatorStyle(theme: Pick<ResolvedTheme, 'colors'>): {
  readonly height: number;
  readonly backgroundColor: string;
  readonly marginVertical: number;
  readonly marginHorizontal: number;
} {
  return {
    height: 1,
    backgroundColor: theme.colors.lineSoft,
    marginVertical: 4,
    marginHorizontal: 8,
  };
}

/**
 * Canonical bordered field box recipe for search boxes and inline inputs (flat in terminal mode).
 */
export function resolveFieldBoxStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'geometry' | 'colors'>,
): {
  readonly borderWidth?: number;
  readonly borderColor?: string;
  readonly backgroundColor?: string;
} {
  if (theme.terminal) return {};
  return {
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.line,
    backgroundColor: theme.colors.background,
  };
}

/**
 * Canonical conversation reading/body text recipe combining chat line spacing and look tracking.
 */
export function resolveReadingTextStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'typography'>,
  options: {
    readonly chatLineSpacing?: 'standard' | 'comfortable' | 'compact';
    readonly includeLetterSpacing?: boolean;
  } = {},
): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly fontWeight?: '400';
  readonly letterSpacing?: number;
} {
  const base = theme.terminal
    ? { fontSize: FONT_SIZES.body, lineHeight: proportionalLineHeight(FONT_SIZES.body, true) }
    : {
        fontSize: FONT_SIZES.body,
        fontWeight: FONT_WEIGHTS.regular,
        lineHeight:
          options.chatLineSpacing === 'compact'
            ? proportionalLineHeight(FONT_SIZES.body, false)
            : Math.round(FONT_SIZES.body * 1.6 * 10) / 10,
      };
  const spacing = options.includeLetterSpacing === false ? 0 : theme.typography.letterSpacing;
  return spacing ? { ...base, letterSpacing: spacing } : base;
}

/**
 * Pure composer/selection-bar sheet field recipe with focus ring, high-contrast border fallback,
 * lifted top highlight or standalone sheet elevation, and terminal-safe zero-shadow degradation.
 */
export function resolveComposerFieldStyle(
  theme: ResolvedTheme,
  options: { readonly focused?: boolean; readonly standalone?: boolean } = {},
): {
  readonly backgroundColor: string;
  readonly borderWidth: number;
  readonly borderColor: string;
  readonly boxShadow?: string;
} {
  const focused = Boolean(options.focused);
  const standalone = Boolean(options.standalone);
  const lineW = theme.geometry.lineWidth;
  const borderStyle =
    lineW > 1 || theme.highContrast
      ? {
          borderWidth: standalone ? lineW : 1,
          borderColor: focused
            ? theme.states.focusRing
            : standalone
              ? theme.colors.lineSoft
              : 'transparent',
        }
      : {
          borderWidth: lineW,
          borderColor: focused ? theme.states.focusRing : theme.colors.lineSoft,
        };
  let boxShadow: string | undefined;
  if (!theme.terminal) {
    if (standalone) {
      boxShadow =
        resolveElevationShadow(
          1,
          theme.look,
          theme.colors,
          theme.dark,
          false,
          theme.highContrast,
        ) ?? undefined;
    } else if (theme.geometry.elevation === 'lifted' && !theme.highContrast) {
      const highlight = darkBackground(theme.colors.background)
        ? withAlpha('#ffffff', 0.05)
        : theme.colors.highlight;
      if (highlight) boxShadow = `inset 0 1px 0 ${highlight}`;
    }
  }
  return {
    backgroundColor: theme.surfaces.sheet.background,
    ...borderStyle,
    ...(boxShadow ? { boxShadow } : {}),
  };
}

export type TooltipBodyKind = 'empty' | 'text' | 'element';

/**
 * Classifies `Tooltip` `children` / `content` so string `children` receive the same
 * theme-aware `<Text>` styling as string `content`, and empty strings stay disabled.
 */
export function resolveTooltipBody(input: {
  readonly content?: unknown;
  readonly children?: unknown;
}): { readonly kind: TooltipBodyKind; readonly text?: string } {
  const body = input.children !== undefined ? input.children : input.content;
  if (body === undefined || body === null) return { kind: 'empty' };
  if (typeof body === 'string') {
    return body.length === 0 ? { kind: 'empty' } : { kind: 'text', text: body };
  }
  return { kind: 'element' };
}

/**
 * Minimum luminance contrast between `sheet` and `canvas` required to render a selected sidebar
 * row with `surfaces.sheet.background` instead of a translucent selection layer.
 */
export const SIDEBAR_SHEET_MIN_CONTRAST = 1.07;

/**
 * Whether the active theme uses `surfaces.sheet.background` (vs a translucent `canvas` selection
 * layer) for selected sidebar rows. Always `false` in terminal mode.
 */
export function sidebarSelectedUsesSheet(
  theme: Pick<ResolvedTheme, 'terminal' | 'surfaces'>,
): boolean {
  return (
    !theme.terminal &&
    contrast(theme.surfaces.sheet.background, theme.surfaces.canvas.background) >=
      SIDEBAR_SHEET_MIN_CONTRAST
  );
}

/**
 * Pure selected sidebar row style resting on `surfaces.canvas` (sidebar chrome).
 * Falls back to a flat `colors.raised` fill in terminal mode, uses `surfaces.canvas.states.selected`
 * when sheet and canvas lack luminance separation, and adds explicit borders in high-contrast themes.
 */
export function resolveSidebarSelectedRowStyle(theme: ResolvedTheme): {
  readonly backgroundColor: string;
  readonly boxShadow?: string;
  readonly borderWidth?: number;
  readonly borderColor?: string;
} {
  if (theme.terminal) {
    return { backgroundColor: theme.colors.raised };
  }
  const high = theme.highContrast || lookChoice(theme.look, 'contrast') === 'high';
  const hcBorder = high
    ? { borderWidth: theme.geometry.lineWidth, borderColor: theme.colors.line }
    : {};
  if (!sidebarSelectedUsesSheet(theme)) {
    const canvasDark = darkBackground(theme.surfaces.canvas.background);
    const subtleRing = `inset 0 0 0 1px ${withAlpha(
      theme.surfaces.canvas.foregrounds.text,
      canvasDark ? 0.06 : 0.055,
    )}`;
    return {
      backgroundColor: theme.surfaces.canvas.states.selected,
      ...(high ? hcBorder : { boxShadow: subtleRing }),
    };
  }
  const sheetDark = darkBackground(theme.surfaces.sheet.background);
  const ring = `inset 0 0 0 1px ${
    high ? theme.colors.line : withAlpha(theme.colors.text, sheetDark ? 0.09 : 0.05)
  }`;
  const lifted = theme.geometry.elevation === 'lifted';
  const level1Shadow =
    lifted && !high
      ? resolveElevationShadow(1, theme.look, theme.colors, theme.dark, false, theme.highContrast)
      : undefined;
  let boxShadow: string;
  if (lifted && sheetDark && !high) {
    boxShadow = `inset 0 1px 0 ${theme.colors.highlight}, ${ring}`;
  } else if (level1Shadow) {
    boxShadow = `${ring}, ${level1Shadow}`;
  } else {
    boxShadow = ring;
  }
  return {
    backgroundColor: theme.surfaces.sheet.background,
    ...hcBorder,
    boxShadow,
  };
}

/**
 * Pure compact toolbar control geometry shared by composer pickers and chips.
 * Keeps a 28pt height on desktop and degrades cleanly to terminal cell padding.
 */
export function resolveComposerToolbarControlStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'look'>,
  options: { readonly touch?: boolean; readonly radius?: number } = {},
): {
  readonly minHeight: number;
  readonly height?: number;
  readonly paddingHorizontal: number;
  readonly paddingVertical: number;
  readonly borderRadius: number;
  readonly justifyContent: 'center';
} {
  const base = resolveControlStyle(theme, options);
  if (theme.terminal) {
    return { ...base, paddingHorizontal: 12 };
  }
  return {
    ...base,
    minHeight: options.touch ? 36 : 28,
    height: options.touch ? 36 : 28,
    paddingHorizontal: 6,
    paddingVertical: 0,
  };
}

/**
 * Pure 28pt header control geometry shared by pane/capsule header actions.
 */
export function resolveHeaderControlStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'look'>,
  options: { readonly touch?: boolean; readonly radius?: number } = {},
): {
  readonly minHeight: number;
  readonly height?: number;
  readonly paddingHorizontal: number;
  readonly paddingVertical: number;
  readonly borderRadius: number;
  readonly justifyContent: 'center';
} {
  const base = resolveControlStyle(theme, options);
  if (theme.terminal) {
    return { ...base, paddingHorizontal: 12 };
  }
  return {
    ...base,
    minHeight: options.touch ? 36 : 28,
    height: options.touch ? 36 : 28,
    paddingHorizontal: 8,
    paddingVertical: 0,
  };
}

/**
 * Canonical floating menu section label style with WCAG-verified foreground on `surfaces.floating`.
 */
export function resolveMenuLabelStyle(
  theme: Pick<ResolvedTheme, 'surfaces' | 'dark' | 'highContrast'> & {
    readonly terminal?: boolean;
  },
): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly fontWeight: '500';
  readonly color: string;
  readonly paddingHorizontal: number;
  readonly paddingTop: number;
  readonly paddingBottom: number;
} {
  return {
    fontSize: FONT_SIZES.small,
    lineHeight: proportionalLineHeight(FONT_SIZES.small, Boolean(theme.terminal)),
    fontWeight: FONT_WEIGHTS.medium,
    color: resolveReadableToneForeground(
      theme.surfaces.floating.foregrounds.muted,
      theme.surfaces.floating.background,
      theme,
    ),
    paddingHorizontal: 8,
    paddingTop: 8,
    paddingBottom: 4,
  };
}

/**
 * Canonical section header text style solved for readability against its host surface.
 */
export function resolveSectionHeaderStyle(
  theme: Pick<ResolvedTheme, 'surfaces' | 'dark' | 'highContrast'> & {
    readonly terminal?: boolean;
  },
  surface: SurfaceLevel = 'panel',
): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly fontWeight: '500';
  readonly color: string;
} {
  const bg = theme.surfaces[surface].background;
  return {
    fontSize: FONT_SIZES.small,
    lineHeight: proportionalLineHeight(FONT_SIZES.small, Boolean(theme.terminal)),
    fontWeight: FONT_WEIGHTS.medium,
    color: resolveReadableToneForeground(theme.surfaces[surface].foregrounds.muted, bg, {
      dark: darkBackground(bg),
      highContrast: theme.highContrast,
    }),
  };
}

/**
 * Canonical compact secondary/detail text geometry inside menus, popovers, and cards.
 */
export function resolveMenuDetailTextStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
} {
  return {
    fontSize: FONT_SIZES.small,
    lineHeight: proportionalLineHeight(FONT_SIZES.small, theme.terminal),
  };
}

/**
 * Level-2 elevation shadow for floating overlays; returns `undefined` in terminal or flat looks.
 */
export function resolveFloatingElevation(theme: ResolvedTheme): string | undefined {
  if (theme.terminal) return undefined;
  return theme.surfaces.floating.boxShadow ?? undefined;
}

/**
 * Keyboard focus treatment for filled/action buttons: an outside accent ring on graphical
 * surfaces so label contrast on the filled button stays untouched, and a flat actionHover fill
 * in terminal mode.
 */
export function resolveActionFocusStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'colors' | 'states'>,
): {
  readonly backgroundColor?: string;
  readonly outlineStyle?: 'solid';
  readonly outlineWidth?: number;
  readonly outlineColor?: string;
  readonly outlineOffset?: number;
} {
  if (theme.terminal) {
    return { backgroundColor: theme.colors.actionHover };
  }
  return {
    outlineStyle: 'solid',
    outlineWidth: 2,
    outlineColor: theme.states.focusRing,
    outlineOffset: 2,
  };
}

/**
 * Optical text style for single-line sidebar and panel header labels.
 */
export function resolveSidebarLabelStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
  transform?: Array<{ translateY: number }>;
} {
  if (theme.terminal) {
    return {
      fontSize: FONT_SIZES.secondary,
      lineHeight: proportionalLineHeight(FONT_SIZES.secondary, true),
    };
  }
  return {
    fontSize: FONT_SIZES.secondary,
    lineHeight: proportionalLineHeight(FONT_SIZES.secondary, false),
    transform: [{ translateY: -0.5 }],
  };
}

/**
 * Canonical input corner radius (flat 0 in terminal mode to prevent cell raster clipping).
 */
export function resolveInputBorderRadius(theme: Pick<ResolvedTheme, 'terminal' | 'look'>): number {
  return theme.terminal ? 0 : lookRadius(theme.look, 8);
}

/**
 * Canonical modal/panel title text geometry.
 */
export function resolveTitleTextStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly letterSpacing: number;
  readonly fontWeight: '600';
} {
  return {
    fontSize: FONT_SIZES.title,
    lineHeight: proportionalLineHeight(FONT_SIZES.title, theme.terminal),
    letterSpacing: -0.2,
    fontWeight: FONT_WEIGHTS.semibold,
  };
}

/**
 * Canonical secondary body/label text geometry (16pt cell line height in terminal mode).
 */
export function resolveSecondaryTextStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
} {
  return {
    fontSize: FONT_SIZES.secondary,
    lineHeight: proportionalLineHeight(FONT_SIZES.secondary, theme.terminal),
  };
}

/**
 * Canonical square icon slot geometry for compact composer toolbar controls.
 */
export function resolveComposerIconSlotStyle(
  theme: Pick<ResolvedTheme, 'terminal'>,
  options: { readonly touch?: boolean } = {},
): {
  readonly width: number;
  readonly height: number;
  readonly flexShrink: 0;
  readonly alignItems: 'center';
  readonly justifyContent: 'center';
} {
  const size = theme.terminal ? 32 : options.touch ? 34 : 28;
  return {
    width: size,
    height: size,
    flexShrink: 0,
    alignItems: 'center',
    justifyContent: 'center',
  };
}

/**
 * Canonical icon and chevron dimensions for composer toolbar controls across idioms.
 */
export function resolveComposerToolbarMetrics(
  theme: Pick<ResolvedTheme, 'terminal'>,
  options: { readonly touch?: boolean } = {},
): { readonly iconSize: number; readonly chevronSize: number } {
  return {
    iconSize: theme.terminal ? 16 : options.touch ? 16 : 14,
    chevronSize: theme.terminal ? 16 : 12,
  };
}

/** Nominal corner radius for the chat/room composer sheet field. */
export const COMPOSER_CORNER = 18;

/** Concentric tray inset framing the composer shelf and field. */
export const COMPOSER_TRAY_INSET = 4;

/**
 * Pure composer tray outer band recipe framing the composer shelf and field.
 * Returns an empty style in terminal mode or when no shelf is docked.
 */
export function resolveComposerTrayStyle(
  theme: ResolvedTheme,
  corner: number = COMPOSER_CORNER,
  hasShelf = true,
): {
  readonly backgroundColor?: string;
  readonly borderWidth?: number;
  readonly borderColor?: string;
  readonly borderRadius?: number;
  readonly padding?: number;
  readonly boxShadow?: string;
} {
  if (theme.terminal || !hasShelf) return {};
  const lineW = theme.geometry.lineWidth;
  const shadow = resolveElevationShadow(
    1,
    theme.look,
    theme.colors,
    theme.dark,
    false,
    theme.highContrast,
  );
  const trayBg =
    darkBackground(theme.surfaces.canvas.background) !== theme.dark
      ? theme.surfaces.group.background
      : theme.surfaces.canvas.background;
  return {
    backgroundColor: trayBg,
    borderWidth: lineW,
    borderColor: theme.highContrast ? theme.colors.line : theme.colors.lineSoft,
    borderRadius: outerConcentricRadius(
      resolveThemeNominalRadius(theme, corner),
      COMPOSER_TRAY_INSET,
    ),
    padding: Math.max(0, COMPOSER_TRAY_INSET - lineW),
    ...(shadow ? { boxShadow: shadow } : {}),
  };
}

/**
 * Pure raised pill/control recipe (sheet fill, subtle ink ring or high-contrast border,
 * and optional level-1 lift). Falls back to a flat raised fill in terminal mode.
 */
export function resolveRaisedControlStyle(theme: ResolvedTheme): {
  readonly backgroundColor: string;
  readonly boxShadow?: string;
  readonly borderWidth?: number;
  readonly borderColor?: string;
} {
  if (theme.terminal) {
    return { backgroundColor: theme.colors.raised };
  }
  const high = theme.highContrast || lookChoice(theme.look, 'contrast') === 'high';
  const sheetBg = theme.surfaces.sheet.background;
  const sheetDark = darkBackground(sheetBg);
  const ring = `inset 0 0 0 1px ${high ? theme.colors.line : withAlpha(theme.colors.text, 0.07)}`;
  const ownShadow = theme.look ? lookShadow(theme.look, theme.dark, 0.5) : null;
  const lifted = theme.geometry.elevation === 'lifted';
  const level1 =
    lifted && !high
      ? resolveElevationShadow(1, theme.look, theme.colors, theme.dark, false, theme.highContrast)
      : undefined;
  let boxShadow: string;
  if (ownShadow) {
    boxShadow = `${ring}, ${ownShadow}`;
  } else if (lifted && sheetDark && !high) {
    boxShadow = `inset 0 1px 0 ${theme.colors.highlight}, ${ring}${level1 ? `, ${level1}` : ''}`;
  } else if (level1) {
    boxShadow = `${ring}, ${level1}`;
  } else {
    boxShadow = ring;
  }
  return {
    backgroundColor: sheetBg,
    ...(high ? { borderWidth: theme.geometry.lineWidth, borderColor: theme.colors.line } : {}),
    boxShadow,
  };
}

/**
 * Pure look-owned shadow style for buttons/controls (scale 0.5) or raised cards (scale 1).
 * Always empty in terminal mode.
 */
export function resolveControlShadowStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'look' | 'dark'>,
  scale = 0.5,
): { readonly boxShadow?: string } {
  if (theme.terminal || !theme.look) return {};
  const shadow = lookShadow(theme.look, theme.dark, scale);
  return shadow ? { boxShadow: shadow } : {};
}

/**
 * Canonical display headline text geometry (16pt cell line height in terminal mode).
 */
export function resolveDisplayTextStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly fontWeight?: '600';
  readonly letterSpacing?: number;
} {
  if (theme.terminal) {
    return {
      fontSize: FONT_SIZES.body,
      lineHeight: 16,
    };
  }
  return {
    fontSize: FONT_SIZES.display,
    lineHeight: proportionalLineHeight(FONT_SIZES.display, false),
    fontWeight: FONT_WEIGHTS.semibold,
    letterSpacing: -0.2,
  };
}

/**
 * Pure rich tooltip bubble style (10pt padding, 8pt gap, level-2 elevation on desktop,
 * flat zero-radius in terminal mode).
 */
export function resolveRichTooltipStyle(
  theme: ResolvedTheme,
  options: { readonly padding?: number; readonly maxWidth?: number } = {},
): {
  readonly borderRadius: number;
  readonly padding: number;
  readonly gap: number;
  readonly backgroundColor: string;
  readonly borderWidth: number;
  readonly borderColor: string;
  readonly maxWidth: number;
  readonly boxShadow?: string;
} {
  const floating = resolveFloatingSurfaceStyle(theme, {
    padding: options.padding ?? 10,
    maxWidth: options.maxWidth ?? 280,
  });
  return {
    borderRadius: theme.terminal ? 0 : resolveThemeNominalRadius(theme, 8),
    padding: floating.padding,
    gap: 8,
    backgroundColor: floating.backgroundColor,
    borderWidth: floating.borderWidth,
    borderColor: theme.colors.line,
    maxWidth: options.maxWidth ?? 280,
    ...(floating.boxShadow ? { boxShadow: floating.boxShadow } : {}),
  };
}

/**
 * Semantic 6-series categorical chart palette derived purely from theme tokens (zero hex
 * literals) and solved to at least 3:1 graphical contrast on the target surface.
 */
export function resolveChartSeriesColors(
  theme: ResolvedTheme,
  surface: SurfaceLevel = 'sheet',
): readonly [string, string, string, string, string, string] {
  const backdrop = theme.surfaces[surface].background;
  const surfaceDark = darkBackground(backdrop);
  const ctx = { dark: surfaceDark, highContrast: theme.highContrast };
  const c = theme.colors;
  const raw: readonly [string, string, string, string, string, string] = [
    c.accent,
    c.success,
    mix(c.accent, c.danger, 0.48),
    c.warning,
    c.danger,
    c.secondary,
  ];
  return [
    resolveReadableToneForeground(raw[0], backdrop, ctx, 3.0),
    resolveReadableToneForeground(raw[1], backdrop, ctx, 3.0),
    resolveReadableToneForeground(raw[2], backdrop, ctx, 3.0),
    resolveReadableToneForeground(raw[3], backdrop, ctx, 3.0),
    resolveReadableToneForeground(raw[4], backdrop, ctx, 3.0),
    resolveReadableToneForeground(raw[5], backdrop, ctx, 3.0),
  ];
}

export type SidebarSelectedRowInteractiveColors = {
  readonly usesSheet: boolean;
  readonly restBg: string;
  readonly hoverBg: string;
  readonly pressBg: string;
  readonly textColor: string;
  readonly secondaryColor: string;
  readonly mutedColor: string;
  readonly accentColor: string;
  readonly warningColor: string;
  readonly dangerColor: string;
  readonly successColor: string;
};

/**
 * Solves opaque rest/hover/press backgrounds and WCAG-verified foregrounds for a selected row
 * resting on the sidebar chrome. On mixed-polarity dark sidebars (e.g. Paper Light #101010),
 * hover and press stay opaque light layers derived from `surfaces.sheet` rather than falling back
 * to dark `canvas.states` overlays.
 */
const sidebarSelectedRowColorsCache = new WeakMap<
  ResolvedTheme,
  SidebarSelectedRowInteractiveColors
>();

export function resolveSidebarSelectedRowInteractiveColors(
  theme: ResolvedTheme,
): SidebarSelectedRowInteractiveColors {
  const cached = sidebarSelectedRowColorsCache.get(theme);
  if (cached) return cached;
  const usesSheet = sidebarSelectedUsesSheet(theme);
  let result: SidebarSelectedRowInteractiveColors;
  if (usesSheet) {
    const sheet = theme.surfaces.sheet;
    const restBg = sheet.background;
    const hoverBg = resolveOpaqueLayer(sheet.states.hover, restBg);
    const pressBg = resolveOpaqueLayer(sheet.states.press, restBg);
    const bgs = [restBg, hoverBg, pressBg];
    const ctx = { dark: darkBackground(restBg), highContrast: theme.highContrast };
    result = {
      usesSheet: true,
      restBg,
      hoverBg,
      pressBg,
      textColor: resolveReadableToneAcross(sheet.foregrounds.text, bgs, ctx),
      secondaryColor: resolveReadableToneAcross(sheet.foregrounds.secondary, bgs, ctx),
      mutedColor: resolveReadableToneAcross(sheet.foregrounds.muted, bgs, ctx),
      accentColor: resolveReadableToneAcross(sheet.foregrounds.accentText, bgs, ctx),
      warningColor: resolveReadableToneAcross(theme.colors.warning, bgs, ctx),
      dangerColor: resolveReadableToneAcross(theme.colors.danger, bgs, ctx),
      successColor: resolveReadableToneAcross(theme.colors.success, bgs, ctx),
    };
  } else {
    const canvas = theme.surfaces.canvas;
    const restBg = theme.terminal
      ? theme.colors.raised
      : resolveOpaqueLayer(canvas.states.selected, canvas.background);
    const hoverBg = theme.terminal
      ? theme.colors.pressed
      : resolveOpaqueLayer(canvas.states.hover, restBg);
    const pressBg = theme.terminal
      ? theme.colors.pressed
      : resolveOpaqueLayer(canvas.states.press, restBg);
    const bgs = [restBg, hoverBg, pressBg];
    const ctx = { dark: darkBackground(restBg), highContrast: theme.highContrast };
    result = {
      usesSheet: false,
      restBg,
      hoverBg,
      pressBg,
      textColor: resolveReadableToneAcross(canvas.foregrounds.text, bgs, ctx),
      secondaryColor: resolveReadableToneAcross(canvas.foregrounds.secondary, bgs, ctx),
      mutedColor: resolveReadableToneAcross(canvas.foregrounds.muted, bgs, ctx),
      accentColor: resolveReadableToneAcross(canvas.foregrounds.accentText, bgs, ctx),
      warningColor: resolveReadableToneAcross(theme.colors.warning, bgs, ctx),
      dangerColor: resolveReadableToneAcross(theme.colors.danger, bgs, ctx),
      successColor: resolveReadableToneAcross(theme.colors.success, bgs, ctx),
    };
  }
  sidebarSelectedRowColorsCache.set(theme, result);
  return result;
}

/**
 * Shared desktop hover/focus reveal utility classes for message action bars.
 * Always visible on terminal or touch idioms; animates opacity unless reducedMotion is enabled.
 */
export function resolveHoverRevealClass(
  theme: Pick<ResolvedTheme, 'terminal' | 'reducedMotion'>,
  options: { readonly keepVisible?: boolean; readonly touch?: boolean } = {},
): string | undefined {
  if (theme.terminal || options.touch) return undefined;
  const transition = theme.reducedMotion
    ? ''
    : ` transition-opacity duration-200 ${MOTION_TW.easeOut}`;
  if (options.keepVisible) return `opacity-100${transition}`;
  return `opacity-0 group-hover:opacity-100 group-focus-within:opacity-100${transition}`;
}

/**
 * Shared inspector slide/scale Presence classes (omitted in terminal or reducedMotion mode).
 */
export function resolveInspectorPanelMotion(
  theme: Pick<ResolvedTheme, 'terminal' | 'reducedMotion' | 'motion'>,
  variant: 'docked' | 'floating' = 'docked',
): {
  readonly class?: string;
  readonly startingClass?: string;
  readonly endingClass?: string;
} {
  if (theme.terminal || theme.reducedMotion) return {};
  const m = theme.motion;
  const easeTw = MOTION_TW.easeStandard;
  if (variant === 'floating') {
    return {
      class: `transition-[opacity,transform] duration-${m.overlayEnter} ${easeTw}`,
      startingClass: `opacity-0 translate-x-[16px] scale-[${m.scaleTooltip}]`,
      endingClass: `opacity-0 translate-x-[10px] scale-[${m.scaleDropdownOut}] duration-${m.overlayExit}`,
    };
  }
  return {
    class: `transition-[opacity,transform] duration-${m.panelEnter} ${easeTw}`,
    startingClass: 'opacity-0 translate-x-[12px]',
    endingClass: `opacity-0 translate-x-[8px] duration-${m.panelExit}`,
  };
}

/**
 * Shared LayoutAnimation bezier descriptor for docked inspector open/close transitions.
 */
export function resolveInspectorLayoutTransition(
  theme: Pick<ResolvedTheme, 'motion'>,
  opening: boolean,
): {
  readonly type: 'bezier';
  readonly bezier: [number, number, number, number];
  readonly duration: number;
} {
  return {
    type: 'bezier',
    bezier: [...theme.motion.easeCurve] as [number, number, number, number],
    duration: opening ? theme.motion.panelEnter : theme.motion.panelExit,
  };
}

/**
 * Pure 1-point top-edge inset highlight for frameless floating popups (e.g. QuickLauncher)
 * whose outer drop shadow is rendered by the host OS window.
 * Returns an empty object in terminal mode, high-contrast mode, or flat/non-lifted looks.
 */
export function resolveTopHighlightStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'highContrast' | 'geometry' | 'colors'>,
): { readonly boxShadow?: string } {
  if (theme.terminal || theme.highContrast || theme.geometry.elevation !== 'lifted') return {};
  return { boxShadow: `inset 0 1px 0 ${theme.colors.highlight}` };
}

export type FeedbackSurfaceKind = 'panel' | 'chrome' | 'floating';
export type FeedbackToneKind = 'info' | 'warning' | 'danger';

export type FeedbackSurfaceRecipe = {
  readonly hostSurface: 'panel' | 'canvas' | 'floating';
  readonly oppositePolarity: boolean;
  readonly containerBg: string;
  readonly borderColor: string;
  readonly hostTextColor: string;
  readonly hostMutedColor: string;
  readonly textColor: string;
  readonly iconColor: string;
  readonly messageColor: string;
  readonly detailColor: string;
  readonly actionPrimaryColor: string;
  readonly actionSecondaryColor: string;
  readonly dismissColor: string;
  readonly hoverBackgroundColor: string;
  readonly pressBackgroundColor: string;
};

/**
 * Pure surface-aware feedback recipe for toasts, floating notice capsules, empty-error states,
 * and inline callout strips. Isolates opposite-polarity dark chrome sidebars (such as Paper Light
 * #101010 / #333333) and solves all text, icon, and action foregrounds across actual composited
 * rest/hover/press backgrounds.
 */
export function resolveFeedbackSurfaceRecipe(
  theme: ResolvedTheme,
  surface: FeedbackSurfaceKind = 'panel',
  tone: FeedbackToneKind = 'info',
): FeedbackSurfaceRecipe {
  const hostSurface =
    surface === 'chrome' ? 'canvas' : surface === 'floating' ? 'floating' : 'panel';
  const host = theme.surfaces[hostSurface];
  const oppositePolarity =
    surface === 'chrome' && darkBackground(theme.surfaces.canvas.background) !== theme.dark;

  const containerBg =
    surface === 'floating'
      ? theme.surfaces.floating.background
      : surface === 'chrome'
        ? theme.terminal
          ? theme.colors.raised
          : oppositePolarity
            ? resolveOpaqueLayer(
                theme.surfaces.canvas.states.selected,
                theme.surfaces.canvas.background,
              )
            : theme.colors.raised
        : theme.terminal
          ? theme.colors.surface
          : theme.surfaces.group.background;

  const borderColor = oppositePolarity
    ? theme.surfaces.canvas.border
    : theme.highContrast
      ? theme.colors.line
      : theme.colors.lineSoft;

  const hoverLayer = theme.terminal ? theme.colors.raised : host.states.hover;
  const pressLayer = theme.terminal ? theme.colors.pressed : host.states.press;
  const hoverBg = theme.terminal
    ? theme.colors.raised
    : resolveOpaqueLayer(hoverLayer, containerBg);
  const pressBg = theme.terminal
    ? theme.colors.pressed
    : resolveOpaqueLayer(pressLayer, containerBg);

  const containerCtx = {
    dark: darkBackground(containerBg),
    highContrast: theme.highContrast,
  };
  const bgs = [containerBg, hoverBg, pressBg];

  const rawIcon =
    tone === 'danger'
      ? theme.colors.danger
      : tone === 'warning'
        ? theme.colors.warning
        : host.foregrounds.muted;
  const rawMessage =
    tone === 'danger'
      ? theme.colors.danger
      : tone === 'warning'
        ? theme.colors.warning
        : host.foregrounds.secondary;

  return {
    hostSurface,
    oppositePolarity,
    containerBg,
    borderColor,
    hostTextColor: host.foregrounds.text,
    hostMutedColor: host.foregrounds.muted,
    textColor: resolveReadableToneAcross(host.foregrounds.text, bgs, containerCtx),
    iconColor: resolveReadableToneForeground(rawIcon, containerBg, containerCtx),
    messageColor: resolveReadableToneForeground(rawMessage, containerBg, containerCtx),
    detailColor: resolveReadableToneForeground(host.foregrounds.muted, containerBg, containerCtx),
    actionPrimaryColor: resolveReadableToneAcross(host.foregrounds.accentText, bgs, containerCtx),
    actionSecondaryColor: resolveReadableToneAcross(host.foregrounds.secondary, bgs, containerCtx),
    dismissColor: resolveReadableToneAcross(host.foregrounds.muted, bgs, containerCtx),
    hoverBackgroundColor: hoverLayer,
    pressBackgroundColor: pressLayer,
  };
}

export type InteractiveSurfaceTextColors = {
  readonly restBg: string;
  readonly hoverBg: string;
  readonly pressBg: string;
  readonly selectedBg: string;
  readonly text: string;
  readonly secondary: string;
  readonly muted: string;
  readonly accent: string;
  readonly danger: string;
  readonly warning: string;
  readonly success: string;
};

/**
 * Solves primary, secondary, muted, accent, and status foregrounds across the actual composited
 * rest/hover/press (and optional selected) backgrounds of an interactive row or card on `surface`.
 */
const interactiveSurfaceTextCache = new WeakMap<
  ResolvedTheme,
  Map<string, InteractiveSurfaceTextColors>
>();

export function resolveInteractiveSurfaceTextColors(
  theme: ResolvedTheme,
  surface: SurfaceLevel = 'panel',
  options: { readonly includeSelected?: boolean; readonly backdrop?: string } = {},
): InteractiveSurfaceTextColors {
  const cacheKey = `${surface}|${options.includeSelected ? 1 : 0}|${options.backdrop ?? ''}`;
  let byKey = interactiveSurfaceTextCache.get(theme);
  const cached = byKey?.get(cacheKey);
  if (cached) return cached;
  const host = theme.surfaces[surface];
  const restBg =
    options.backdrop !== undefined
      ? resolveOpaqueLayer(options.backdrop, host.background)
      : host.background;
  const restDark = darkBackground(restBg);
  const hasExplicitBackdrop = options.backdrop !== undefined && !theme.terminal;

  let hoverBg: string;
  let pressBg: string;
  let selectedBg: string;
  const bgs: string[] = [restBg];

  if (theme.terminal) {
    hoverBg = theme.colors.raised;
    pressBg = theme.colors.pressed;
    selectedBg = theme.colors.raised;
    bgs.push(hoverBg, pressBg);
    if (options.includeSelected) bgs.push(selectedBg);
  } else if (hasExplicitBackdrop) {
    // host.states.{hover,press,selected} are 6-digit opaque hexes pre-composited onto
    // host.background, so resolveOpaqueLayer(host.states.*, restBg) would ignore options.backdrop.
    // Composite translucent theme.states.* overlays (mirroring resolveButtonRecipe's tinted-state
    // clamp) and default+fill layeredColor states directly onto restBg so every real Button
    // emphasis path (subtle, quiet, default+fill) is covered.
    const minRatio = theme.highContrast ? 7.0 : 4.5;
    const clampBackdropState = (candidate: string, state: 'hover' | 'press'): string => {
      const opaque = resolveOpaqueLayer(candidate, restBg);
      if (Math.max(contrast('#ffffff', opaque), contrast('#0d1016', opaque)) >= minRatio) {
        return opaque;
      }
      const toward = restDark ? '#000000' : '#ffffff';
      return mix(restBg, toward, state === 'press' ? 0.18 : 0.1);
    };
    const quietOnBackdrop = clampBackdropState(theme.states.quiet, 'hover');
    const hoverOnBackdrop = clampBackdropState(theme.states.hover, 'hover');
    const pressOnBackdrop = clampBackdropState(theme.states.press, 'press');
    const selectedOnBackdrop = clampBackdropState(theme.states.selected, 'hover');
    const layeredHover = layeredColor(
      restBg,
      host.foregrounds.text,
      'hover',
      restDark,
      theme.highContrast,
    );
    const layeredPress = layeredColor(
      restBg,
      host.foregrounds.text,
      'press',
      restDark,
      theme.highContrast,
    );
    hoverBg = hoverOnBackdrop;
    pressBg = pressOnBackdrop;
    selectedBg = selectedOnBackdrop;
    bgs.push(quietOnBackdrop, hoverOnBackdrop, pressOnBackdrop, layeredHover, layeredPress);
    if (options.includeSelected) {
      bgs.push(selectedOnBackdrop);
      if (darkBackground(host.states.selected) === restDark) {
        bgs.push(host.states.selected);
      }
      if (darkBackground(theme.surfaces.group.states.selected) === restDark) {
        bgs.push(theme.surfaces.group.states.selected);
      }
    }
  } else {
    hoverBg = resolveOpaqueLayer(host.states.hover, restBg);
    pressBg = resolveOpaqueLayer(host.states.press, restBg);
    selectedBg = resolveOpaqueLayer(host.states.selected, restBg);
    bgs.push(hoverBg, pressBg);
    if (options.includeSelected) bgs.push(selectedBg);
  }

  const ctx = { dark: restDark, highContrast: theme.highContrast };

  const result: InteractiveSurfaceTextColors = {
    restBg,
    hoverBg,
    pressBg,
    selectedBg,
    text: resolveReadableToneAcross(host.foregrounds.text, bgs, ctx),
    secondary: resolveReadableToneAcross(host.foregrounds.secondary, bgs, ctx),
    muted: resolveReadableToneAcross(host.foregrounds.muted, bgs, ctx),
    accent: resolveReadableToneAcross(host.foregrounds.accentText, bgs, ctx),
    danger: resolveReadableToneAcross(theme.colors.danger, bgs, ctx),
    warning: resolveReadableToneAcross(theme.colors.warning, bgs, ctx),
    success: resolveReadableToneAcross(theme.colors.success, bgs, ctx),
  };
  if (!byKey) {
    byKey = new Map();
    interactiveSurfaceTextCache.set(theme, byKey);
  }
  byKey.set(cacheKey, result);
  return result;
}

/**
 * Inset panel shadow framing the primary content panel inside the desktop chrome.
 */
export function resolveInsetPanelShadow(
  theme: Pick<ResolvedTheme, 'dark'> & Partial<Pick<ResolvedTheme, 'highContrast' | 'geometry'>>,
): string {
  if (!theme.dark) return '0 1px 2px #0c121c0e';
  const suppressTop =
    Boolean(theme.highContrast) ||
    (theme.geometry !== undefined && theme.geometry.elevation !== 'lifted');
  return suppressTop ? '0 2px 8px #00000038' : 'inset 0 1px 0 #ffffff0d, 0 2px 8px #00000038';
}

/**
 * Shared transition classes for toggling conversation reading modes (Chat vs Trajectory).
 */
export function resolveReadingMotion(theme: Pick<ResolvedTheme, 'terminal' | 'motion'>): {
  readonly class?: string;
  readonly startingClass?: string;
  readonly endingClass?: string;
} {
  if (theme.terminal) return {};
  const ease = `${MOTION_TW.ease} ${MOTION_TW.reduce}`;
  return {
    class: `transition-[opacity,transform] duration-${theme.motion.overlayEnter} ${ease}`,
    startingClass: 'opacity-0 -translate-y-[4px]',
    endingClass: `opacity-0 duration-${theme.motion.overlayExit}`,
  };
}

/**
 * Compact toolbar tab/control geometry derived from resolveControlStyle.
 */
export function resolveToolbarControlStyle(
  theme: Pick<ResolvedTheme, 'terminal' | 'look'>,
  options: { readonly touch?: boolean; readonly radius?: number } = {},
): {
  readonly minHeight: number;
  readonly paddingHorizontal: number;
  readonly paddingVertical: number;
  readonly borderRadius: number;
  readonly justifyContent: 'center';
} {
  return {
    ...resolveControlStyle(theme, options),
    paddingHorizontal: theme.terminal ? 12 : 8,
  };
}

/** Leading icon/mark/chevron slot width shared by desktop stream disclosure rows. */
export const DISCLOSURE_LEADING_SLOT = 16;
/** Horizontal gap between the leading slot and label lane on desktop stream disclosure rows. */
export const DISCLOSURE_GAP = 8;

/**
 * Horizontal padding of disclosure rows in a turn (status, process group, thinking, tool).
 */
export function resolveDisclosureInset(
  theme: Pick<ResolvedTheme, 'terminal'>,
  terminalInset = 0,
): number {
  return theme.terminal ? terminalInset : 8;
}

/**
 * Where a disclosure row's text starts, past its 16-point glyph and gap.
 */
export function resolveDisclosureContentInset(
  theme: Pick<ResolvedTheme, 'terminal'>,
  terminalInset = 0,
): number {
  return theme.terminal ? terminalInset : DISCLOSURE_LEADING_SLOT + DISCLOSURE_GAP;
}

/**
 * Flex title text style shared by disclosure headers.
 */
export function resolveDisclosureTitleStyle(theme: Pick<ResolvedTheme, 'terminal'>): {
  readonly fontSize: number;
  readonly lineHeight: number;
  readonly flex: 1;
  readonly minWidth: 0;
} {
  return {
    fontSize: FONT_SIZES.secondary,
    lineHeight: proportionalLineHeight(FONT_SIZES.secondary, theme.terminal),
    flex: 1,
    minWidth: 0,
  };
}

export type ViewSegmentRecipe = {
  readonly trackBackgroundColor: string;
  readonly trackBorderRadius: number;
  readonly thumbBackgroundColor: string;
  readonly thumbStyle: {
    readonly backgroundColor: string;
    readonly boxShadow?: string;
    readonly borderWidth?: number;
    readonly borderColor?: string;
  };
  readonly segmentBorderRadius: number;
  readonly hoverBackgroundColor: string;
  readonly pressBackgroundColor: string;
  readonly selectedTextColor: string;
  readonly unselectedTextColor: string;
  readonly disabledTextColor: string;
};

/**
 * Pure recipe for horizontal view-segment tracks and tabs (Conversation Chat/Trajectory,
 * SessionInspector Assets/Workspace) with WCAG-verified foregrounds across track/thumb/hover/press.
 */
export function resolveViewSegmentRecipe(
  theme: ResolvedTheme,
  surface: SurfaceLevel = 'panel',
): ViewSegmentRecipe {
  const host = theme.surfaces[surface];
  const trackFill = theme.terminal
    ? theme.colors.background
    : `${host.foregrounds.text}${alphaHex(0.055)}`;
  const trackBg = theme.terminal
    ? theme.colors.background
    : resolveOpaqueLayer(trackFill, host.background);
  const thumb = resolveSegmentedThumbStyle(theme);
  const thumbBg = theme.terminal
    ? theme.colors.raised
    : resolveOpaqueLayer(thumb.backgroundColor, trackBg);
  const hoverLayer = theme.terminal ? theme.colors.raised : host.states.hover;
  const pressLayer = theme.terminal ? theme.colors.pressed : host.states.press;
  const hoverBg = theme.terminal ? theme.colors.raised : resolveOpaqueLayer(hoverLayer, trackBg);
  const pressBg = theme.terminal ? theme.colors.pressed : resolveOpaqueLayer(pressLayer, trackBg);

  const thumbCtx = { dark: darkBackground(thumbBg), highContrast: theme.highContrast };
  const trackCtx = { dark: darkBackground(trackBg), highContrast: theme.highContrast };

  return {
    trackBackgroundColor: trackFill,
    trackBorderRadius: theme.terminal
      ? lookRadius(theme.look, 8)
      : controlWellRadius(lookRadius(theme.look, PILL), 2),
    thumbBackgroundColor: thumbBg,
    thumbStyle: thumb,
    segmentBorderRadius: theme.terminal ? lookRadius(theme.look, 6) : lookRadius(theme.look, PILL),
    hoverBackgroundColor: hoverLayer,
    pressBackgroundColor: pressLayer,
    selectedTextColor: resolveReadableToneAcross(host.foregrounds.text, [thumbBg], thumbCtx),
    unselectedTextColor: resolveReadableToneAcross(
      host.foregrounds.secondary,
      [trackBg, hoverBg, pressBg],
      trackCtx,
    ),
    disabledTextColor: theme.terminal
      ? theme.colors.muted
      : resolveReadableToneAcross(host.foregrounds.muted, [trackBg], trackCtx),
  };
}

/**
 * Resolves tooltip open delay from theme motion tokens with warm-group support.
 * Returns 0ms under reduced motion or during an active warm-group hover sweep; otherwise
 * returns the explicit override or `theme.motion.tooltipDelay` (350ms default).
 */
export function resolveTooltipDelay(
  theme: Pick<ResolvedTheme, 'reducedMotion' | 'motion'>,
  options: { readonly delay?: number; readonly warm?: boolean } = {},
): number {
  if (typeof options.delay === 'number') return options.delay;
  if (theme.reducedMotion || options.warm) return 0;
  return theme.motion.tooltipDelay;
}

export type ScrollFadeAxis = 'horizontal' | 'vertical';
export type ScrollFadeEdges = 'auto' | 'both' | 'start' | 'end' | 'none';
export type ScrollFadeEdgeLength = number | { readonly start?: number; readonly end?: number };

export type ResolveScrollFadeOptions = {
  readonly fadeSize?: number;
  readonly edges?: ScrollFadeEdges;
};

/**
 * Resolves NSH native `<Scroll fadingEdgeLength>` from theme and edge options.
 * Returns `undefined` in terminal mode, when `edges === 'none'`, or when `fadeSize <= 0`.
 */
export function resolveScrollFadeEdgeLength(
  theme: Pick<ResolvedTheme, 'terminal'>,
  options: ResolveScrollFadeOptions = {},
): ScrollFadeEdgeLength | undefined {
  if (theme.terminal) return undefined;
  const edges = options.edges ?? 'auto';
  if (edges === 'none') return undefined;
  const fadeSize = options.fadeSize ?? 24;
  if (fadeSize <= 0) return undefined;
  if (edges === 'start') return { start: fadeSize };
  if (edges === 'end') return { end: fadeSize };
  return fadeSize;
}

export type TabStripRecipe = {
  readonly indicatorColor: string;
  readonly indicatorThickness: number;
  readonly indicatorRadius: number;
};

/**
 * Resolves `TabStrip` indicator color and geometry with >= 3.0:1 WCAG 1.4.11 non-text
 * contrast against both panel and group surfaces across all Looks (and 0px sharp corners
 * in bauhaus, zero-radius, and terminal looks).
 */
export function resolveTabStripRecipe(theme: ResolvedTheme): TabStripRecipe {
  const sharp = theme.terminal || isSharpCornerLook(theme.look);
  const indicatorThickness = theme.terminal ? 1 : 3;
  const indicatorRadius = sharp ? 0 : capsuleRadius(indicatorThickness);
  const indicatorColor = resolveReadableToneAcross(
    theme.colors.accent,
    [theme.surfaces.panel.background, theme.surfaces.group.background],
    theme,
    3.0,
  );
  return {
    indicatorColor,
    indicatorThickness,
    indicatorRadius,
  };
}

export type SheetDialogAnimation = 'slide' | 'fade' | 'none';
export type SheetDialogPresentation = 'auto' | 'fullScreen' | 'pageSheet' | 'formSheet';

/**
 * Resolves native sheet/full-screen dialog animation and iOS zoom-transition options
 * while strictly enforcing reduced-motion accessibility.
 */
export function resolveSheetDialogMotion<TIos extends { zoomTransition?: unknown }>(options: {
  presentation?: SheetDialogPresentation;
  animation?: SheetDialogAnimation;
  ios?: TIos;
  reducedMotion: boolean;
}): {
  animation: SheetDialogAnimation;
  ios: TIos | undefined;
} {
  if (options.reducedMotion) {
    const ios = options.ios
      ? options.ios.zoomTransition !== undefined
        ? { ...options.ios, zoomTransition: undefined }
        : options.ios
      : undefined;
    return { animation: 'none', ios };
  }
  const defaultAnimation: SheetDialogAnimation =
    options.presentation === 'fullScreen' ? 'fade' : 'slide';
  return {
    animation: options.animation ?? defaultAnimation,
    ios: options.ios,
  };
}

export { STATUS_DOT_RADIUS, STATUS_DOT_SIZE, alphaHex };
