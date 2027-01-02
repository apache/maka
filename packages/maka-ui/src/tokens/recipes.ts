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
  alphaHex,
  compositeSurfaceState,
  darkBackground,
  layeredColor,
  stateOverlayColor,
  withAlpha,
  type StateOverlay,
} from './color.ts';
import {
  PILL,
  lookChoice,
  lookElevation,
  lookRadius,
  lookShadow,
  shapeValue,
  type Elevation,
  type Look,
  type LookTokens,
} from './look.ts';

/** Seven semantic surface tiers from window backdrop to modal layer. */
export const SURFACE_LEVELS = [
  'canvas',
  'panel',
  'group',
  'sheet',
  'inline',
  'floating',
  'modal',
] as const;

export type SurfaceLevel = (typeof SURFACE_LEVELS)[number];

/** Lit surface treatment: default flat/elevated tier, recessed well groove, or top-lit tile card. */
export type SurfaceVariant = 'default' | 'well' | 'tile';

export type ElevationLevel = 0 | 1 | 2 | 3;

export type SurfaceForegrounds = {
  text: string;
  secondary: string;
  muted: string;
  accentText: string;
};

export type SurfaceStateColors = {
  rest: string;
  quiet: string;
  hover: string;
  selected: string;
  press: string;
};

export type SurfaceRecipe = {
  level: SurfaceLevel;
  background: string;
  border: string;
  borderWidth: number;
  elevation: ElevationLevel;
  boxShadow: string | null;
  topHighlight: string | null;
  foregrounds: SurfaceForegrounds;
  states: SurfaceStateColors;
  filledStates: {
    rest: string;
    hover: string;
    press: string;
  };
};

export type SurfaceHierarchy = Record<SurfaceLevel, SurfaceRecipe>;

export type SurfaceColorSource = Pick<
  LookTokens,
  | 'background'
  | 'sidebar'
  | 'surface'
  | 'raised'
  | 'pressed'
  | 'line'
  | 'lineSoft'
  | 'text'
  | 'secondary'
  | 'muted'
  | 'accentText'
  | 'sidebarText'
  | 'sidebarSecondary'
  | 'sidebarMuted'
  | 'sidebarAccentText'
  | 'highlight'
>;

export type ResolveSurfaceOptions = {
  look: Look | null;
  dark: boolean;
  highContrast: boolean;
  terminal?: boolean;
  liftedSheet?: boolean;
};

export const SURFACE_ELEVATION_LEVEL: Record<SurfaceLevel, ElevationLevel> = {
  canvas: 0,
  panel: 0,
  group: 0,
  sheet: 0,
  inline: 0,
  floating: 2,
  modal: 3,
};

export const MODAL_RADIUS = 24;
export const MODAL_TERMINAL_RADIUS = 12;

function liftedShadow(
  level: 1 | 2 | 3,
  tokens: Pick<LookTokens, 'background' | 'text' | 'highlight'>,
  elevation: Elevation,
  highContrast = false,
): string {
  const darkInk = darkBackground(tokens.background);
  const lit = elevation === 'lifted' && !highContrast;
  const shade = (alpha: number) =>
    darkInk ? `#000000${alphaHex(Math.min(1, alpha * 6))}` : withAlpha(tokens.text, alpha);
  const [big, small]: [[number, number, number], [number, number, number]] =
    level === 1
      ? [
          [14, 34, -10],
          [2, 6, -1],
        ]
      : level === 2
        ? [
            [14, 36, -4],
            [4, 12, -2],
          ]
        : [
            [24, 56, -12],
            [6, 16, -4],
          ];
  const top = lit ? `inset 0 1px 0 ${tokens.highlight}, ` : '';
  return `${top}0 ${big[0]}px ${big[1]}px ${big[2]}px ${shade(0.06)}, 0 ${small[0]}px ${small[1]}px ${small[2]}px ${shade(0.03)}`;
}

export function resolveElevationShadow(
  level: ElevationLevel,
  look: Look | null,
  tokens: Pick<LookTokens, 'background' | 'text' | 'highlight'>,
  dark: boolean,
  terminal = false,
  highContrast = false,
): string | null {
  if (terminal || level === 0) return null;
  const elevation = lookElevation(look);
  if (level === 1) {
    const own = look ? lookShadow(look, dark, 1) : null;
    if (own) return own;
    return elevation === 'lifted' ? liftedShadow(1, tokens, elevation, highContrast) : null;
  }
  const own = look ? lookShadow(look, dark, 2) : null;
  return own ?? liftedShadow(level, tokens, elevation, highContrast);
}

/**
 * Resolves lit surface box-shadow for semantic Surface variants (`well` recessed groove or
 * `tile` 1px top-highlight lifted card). Degrades cleanly to border-only in terminal,
 * high-contrast, and flat/sharp looks (such as bauhaus).
 */
export function resolveSurfaceLightingShadow(
  variant: Exclude<SurfaceVariant, 'default'>,
  look: Look | null,
  tokens: Pick<LookTokens, 'background' | 'text' | 'highlight'>,
  dark: boolean,
  highContrast: boolean,
  terminal = false,
): string | null {
  if (terminal || highContrast) return null;
  const elevation = lookElevation(look);
  if (variant === 'well') {
    if (elevation !== 'lifted') return null;
    return dark
      ? `inset 0 1px 2px #00000040, inset 0 -1px 0 ${tokens.highlight}`
      : `inset 0 1px 2px ${withAlpha(tokens.text, 0.06)}, inset 0 -1px 0 ${tokens.highlight}`;
  }
  const own = look ? lookShadow(look, dark, 0.5) : null;
  if (own) return own;
  if (elevation !== 'lifted') return null;
  return dark
    ? `inset 0 1px 0 ${tokens.highlight}, 0 1px 2px #00000048`
    : `inset 0 1px 0 ${tokens.highlight}, 0 1px 2px ${withAlpha(tokens.text, 0.05)}`;
}

/**
 * Canonical recessed surface tier for `Surface(variant="well")` and `SegmentedControl` tracks.
 * Uses `panel` (deepest background) in dark looks so wells sit darker than `sheet`, `inline`
 * (tinted recess) in light looks, and `group` in terminal mode.
 */
export function resolveWellSurfaceLevel(theme: {
  readonly terminal: boolean;
  readonly dark: boolean;
}): SurfaceLevel {
  return theme.terminal ? 'group' : theme.dark ? 'panel' : 'inline';
}

export function surfaceFillForLevel(
  level: SurfaceLevel,
  tokens: Pick<SurfaceColorSource, 'background' | 'sidebar' | 'surface' | 'raised'>,
  dark: boolean,
  terminal = false,
): string {
  const steppedDark = dark && !terminal;
  switch (level) {
    case 'canvas':
      return tokens.sidebar;
    case 'panel':
      return tokens.background;
    case 'group':
      return tokens.surface;
    case 'sheet':
      return steppedDark ? tokens.surface : tokens.background;
    case 'inline':
      return steppedDark ? tokens.raised : tokens.surface;
    case 'floating':
      return steppedDark ? tokens.surface : tokens.background;
    case 'modal':
      return steppedDark ? tokens.surface : tokens.background;
  }
}

export function resolveSurfaceRecipe(
  level: SurfaceLevel,
  tokens: SurfaceColorSource,
  options: ResolveSurfaceOptions,
): SurfaceRecipe {
  const terminal = Boolean(options.terminal);
  const background = surfaceFillForLevel(level, tokens, options.dark, terminal);
  const border =
    level === 'group' || level === 'sheet' || level === 'inline' ? tokens.lineSoft : tokens.line;
  const borderWidth = terminal ? 1 : options.look ? shapeValue(options.look, 'border-width') : 1;
  const elevation: ElevationLevel =
    level === 'sheet' && options.liftedSheet ? 1 : SURFACE_ELEVATION_LEVEL[level];
  const boxShadow = resolveElevationShadow(
    elevation,
    options.look,
    tokens,
    options.dark,
    terminal,
    options.highContrast,
  );
  const lit = !terminal && !options.highContrast && lookElevation(options.look) === 'lifted';
  const topHighlight = lit && elevation >= 1 ? `inset 0 1px 0 ${tokens.highlight}` : null;

  const isCanvas = level === 'canvas';
  const foregrounds: SurfaceForegrounds = isCanvas
    ? {
        text: tokens.sidebarText,
        secondary: tokens.sidebarSecondary,
        muted: tokens.sidebarMuted,
        accentText: tokens.sidebarAccentText,
      }
    : {
        text: tokens.text,
        secondary: tokens.secondary,
        muted: tokens.muted,
        accentText: tokens.accentText,
      };
  const surfaceDark = isCanvas ? darkBackground(background) : options.dark;

  const stateColor = (state: StateOverlay): string => {
    if (terminal) return state === 'press' ? tokens.pressed : tokens.raised;
    return compositeSurfaceState(
      background,
      foregrounds.text,
      state,
      surfaceDark,
      options.highContrast,
    );
  };

  const filledColor = (state: 'hover' | 'press'): string => {
    if (terminal) return state === 'press' ? tokens.pressed : tokens.raised;
    return layeredColor(background, foregrounds.text, state, surfaceDark, options.highContrast);
  };

  return {
    level,
    background,
    border,
    borderWidth,
    elevation,
    boxShadow,
    topHighlight,
    foregrounds,
    states: {
      rest: background,
      quiet: stateColor('quiet'),
      hover: stateColor('hover'),
      selected: stateColor('selected'),
      press: stateColor('press'),
    },
    filledStates: {
      rest: background,
      hover: filledColor('hover'),
      press: filledColor('press'),
    },
  };
}

export function resolveSurfaceHierarchy(
  tokens: SurfaceColorSource,
  options: ResolveSurfaceOptions,
): SurfaceHierarchy {
  return {
    canvas: resolveSurfaceRecipe('canvas', tokens, options),
    panel: resolveSurfaceRecipe('panel', tokens, options),
    group: resolveSurfaceRecipe('group', tokens, options),
    sheet: resolveSurfaceRecipe('sheet', tokens, options),
    inline: resolveSurfaceRecipe('inline', tokens, options),
    floating: resolveSurfaceRecipe('floating', tokens, options),
    modal: resolveSurfaceRecipe('modal', tokens, options),
  };
}

/** Concentric inner corner radius (`outer - inset`); preserves sharp `0` and `PILL`. */
export function concentricRadius(outerRadius: number, inset: number, minRadius = 0): number {
  if (outerRadius <= 0) return 0;
  if (outerRadius >= PILL) return PILL;
  return Math.max(minRadius, Math.round(outerRadius - inset));
}

/** Concentric outer corner radius (`inner + inset`); preserves sharp `0` and `PILL`. */
export function outerConcentricRadius(innerRadius: number, inset: number): number {
  if (innerRadius >= PILL) return PILL;
  if (innerRadius <= 0) return 0;
  return Math.round(innerRadius + inset);
}

/** Half-height capsule radius for tracks, progress bars, and circular indicators (e.g. 12pt -> 6pt). */
export function capsuleRadius(height: number): number {
  if (height <= 0) return 0;
  return Math.round(height / 2);
}

export type CornerRadiusRole =
  | { kind: 'control' }
  | { kind: 'tooltip' }
  | { kind: 'row' }
  | { kind: 'group' }
  | { kind: 'sheet' }
  | { kind: 'floating' }
  | { kind: 'modal'; terminal?: boolean }
  | { kind: 'composer' }
  | { kind: 'concentric'; outer: number; inset: number; minRadius?: number }
  | { kind: 'outerConcentric'; inner: number; inset: number }
  | { kind: 'capsule'; height: number };

export function isSharpCornerLook(look: Look): boolean {
  return shapeValue(look, 'radius') <= 0;
}

export function resolveCornerRadius(look: Look, role: CornerRadiusRole): number {
  switch (role.kind) {
    case 'control':
      return lookRadius(look, PILL);
    case 'tooltip':
      return lookRadius(look, 6);
    case 'row':
      return lookRadius(look, 8);
    case 'group':
      return lookRadius(look, 12);
    case 'sheet':
      return lookRadius(look, 12);
    case 'floating':
      return lookRadius(look, 12);
    case 'modal':
      return lookRadius(look, role.terminal ? MODAL_TERMINAL_RADIUS : MODAL_RADIUS);
    case 'composer':
      return lookRadius(look, 18);
    case 'concentric':
      return concentricRadius(role.outer, role.inset, role.minRadius);
    case 'outerConcentric':
      return outerConcentricRadius(role.inner, role.inset);
    case 'capsule':
      return isSharpCornerLook(look) ? 0 : capsuleRadius(role.height);
  }
}

export const STATUS_DOT_SIZE = 6;
export const STATUS_DOT_RADIUS = capsuleRadius(STATUS_DOT_SIZE);

export type StatusDotTone = 'accent' | 'success' | 'warning' | 'danger' | 'muted';

export type StatusDotRecipe = {
  size: number;
  radius: number;
  tone: StatusDotTone;
  color: string;
};

export type StatusTonePalette = {
  accent: string;
  success: string;
  warning: string;
  danger: string;
  muted: string;
};

export function resolveStatusDot(tone: StatusDotTone, palette: StatusTonePalette): StatusDotRecipe {
  return {
    size: STATUS_DOT_SIZE,
    radius: STATUS_DOT_RADIUS,
    tone,
    color: palette[tone],
  };
}

export function resolveStateLayers(
  tokens: Pick<LookTokens, 'text' | 'raised' | 'pressed' | 'accent'>,
  dark: boolean,
  highContrast: boolean,
  terminal = false,
) {
  const layer = (state: StateOverlay): string =>
    terminal
      ? state === 'press'
        ? tokens.pressed
        : tokens.raised
      : stateOverlayColor(tokens.text, state, dark, highContrast);
  return {
    quiet: layer('quiet'),
    hover: layer('hover'),
    selected: layer('selected'),
    press: layer('press'),
    focusRing: terminal || highContrast ? tokens.accent : withAlpha(tokens.accent, 0.55),
  };
}

export function resolveHighContrast(look: Look | null, forceHighContrast = false): boolean {
  return forceHighContrast || (!!look && lookChoice(look, 'contrast') === 'high');
}
