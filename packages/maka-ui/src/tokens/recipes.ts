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
  compositeOver,
  compositeSurfaceState,
  darkBackground,
  mix,
  readableAcross,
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

export type ElevationLevel = 0 | 1 | 2 | 3;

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
  states: SurfaceStateColors;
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

function liftedShadow(
  level: 1 | 2 | 3,
  tokens: Pick<LookTokens, 'background' | 'text' | 'highlight'>,
  elevation: Elevation,
): string {
  const darkInk = darkBackground(tokens.background);
  const lit = elevation === 'lifted';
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
): string | null {
  if (terminal || level === 0) return null;
  const elevation = lookElevation(look);
  if (level === 1) {
    const own = look ? lookShadow(look, dark, 1) : null;
    if (own) return own;
    return elevation === 'lifted' ? liftedShadow(1, tokens, elevation) : null;
  }
  const own = look ? lookShadow(look, dark, 2) : null;
  return own ?? liftedShadow(level, tokens, elevation);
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
  const boxShadow = resolveElevationShadow(elevation, options.look, tokens, options.dark, terminal);
  const lit = !terminal && lookElevation(options.look) === 'lifted';
  const topHighlight = lit && elevation >= 1 ? `inset 0 1px 0 ${tokens.highlight}` : null;

  const stateColor = (state: StateOverlay): string => {
    if (terminal) return state === 'press' ? tokens.pressed : tokens.raised;
    return compositeSurfaceState(
      background,
      tokens.text,
      state,
      options.dark,
      options.highContrast,
    );
  };

  return {
    level,
    background,
    border,
    borderWidth,
    elevation,
    boxShadow,
    topHighlight,
    states: {
      rest: background,
      quiet: stateColor('quiet'),
      hover: stateColor('hover'),
      selected: stateColor('selected'),
      press: stateColor('press'),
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
  | { kind: 'modal' }
  | { kind: 'composer' }
  | { kind: 'concentric'; outer: number; inset: number; minRadius?: number }
  | { kind: 'outerConcentric'; inner: number; inset: number }
  | { kind: 'capsule'; height: number };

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
      return lookRadius(look, 14);
    case 'composer':
      return lookRadius(look, 18);
    case 'concentric':
      return concentricRadius(role.outer, role.inset, role.minRadius);
    case 'outerConcentric':
      return outerConcentricRadius(role.inner, role.inset);
    case 'capsule':
      return capsuleRadius(role.height);
  }
}

export const TOPBAR_SLOT_HEIGHT = 36;
export const TOPBAR_CONTROL_SIZE = 28;
export const TOPBAR_SLOT_INSET = (TOPBAR_SLOT_HEIGHT - TOPBAR_CONTROL_SIZE) / 2;
export const TOPBAR_CONTROL_PADDING_X = 8;

export type TopbarGeometry = {
  slotHeight: number;
  controlSize: number;
  controlHeight: number;
  verticalInset: number;
  controlPaddingX: number;
  controlRadius: number;
  slotRadius: number;
};

export function resolveTopbarGeometry(look: Look, terminal = false): TopbarGeometry {
  const controlRadius = terminal ? 8 : lookRadius(look, PILL);
  return {
    slotHeight: TOPBAR_SLOT_HEIGHT,
    controlSize: TOPBAR_CONTROL_SIZE,
    controlHeight: TOPBAR_CONTROL_SIZE,
    verticalInset: TOPBAR_SLOT_INSET,
    controlPaddingX: terminal ? 12 : TOPBAR_CONTROL_PADDING_X,
    controlRadius,
    slotRadius: terminal ? 8 : outerConcentricRadius(controlRadius, TOPBAR_SLOT_INSET),
  };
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

export type CapsuleTintRecipe = {
  tint: string;
  hoverTint: string;
  activeTint: string;
  border: string;
  hoverBorder: string;
  activeBorder: string;
  highlight: string;
  text: string;
};

/**
 * Derives a Look-harmonious translucent glass capsule palette guaranteed to meet WCAG contrast
 * (>= 4.5:1 standard, >= 7:1 high contrast) over the look's canvas, surfaces, blurred ink, and
 * extreme light/dark backdrops.
 */
export function resolveCapsuleTint(input: {
  background: string;
  surface: string;
  text: string;
  dark: boolean;
  highContrast?: boolean;
}): CapsuleTintRecipe {
  const { background, surface, text, dark } = input;
  const high = Boolean(input.highContrast);
  const pole = dark ? '#0a0b0e' : '#ffffff';
  const restBase = mix(dark ? background : surface, pole, dark ? 0.55 : 0.72);
  const hoverBase = mix(surface, pole, dark ? 0.35 : 0.55);
  const activeBase = mix(dark ? surface : mix(surface, text, 0.06), pole, dark ? 0.22 : 0.42);

  const alphaRest = high ? (dark ? 0.78 : 0.74) : dark ? 0.62 : 0.56;
  const alphaHover = high ? (dark ? 0.84 : 0.8) : dark ? 0.68 : 0.64;
  const alphaActive = high ? (dark ? 0.88 : 0.84) : dark ? 0.72 : 0.7;

  const tint = withAlpha(restBase, alphaRest);
  const hoverTint = withAlpha(hoverBase, alphaHover);
  const activeTint = withAlpha(activeBase, alphaActive);

  const minRatio = high ? 7 : 4.5;
  const backdrops = [
    background,
    surface,
    compositeOver(withAlpha(text, 0.5), background),
    text,
    dark ? '#ffffff' : '#000000',
  ];
  const compositedGlass = [tint, hoverTint, activeTint].flatMap((layer) =>
    backdrops.map((backdrop) => compositeOver(layer, backdrop)),
  );
  const capsuleText = readableAcross(text, compositedGlass, minRatio);

  const edgePole = dark ? '#ffffff' : '#000000';
  return {
    tint,
    hoverTint,
    activeTint,
    border: withAlpha(edgePole, high ? (dark ? 0.32 : 0.24) : dark ? 0.1 : 0.06),
    hoverBorder: withAlpha(edgePole, high ? (dark ? 0.45 : 0.36) : dark ? 0.18 : 0.12),
    activeBorder: withAlpha(edgePole, high ? (dark ? 0.55 : 0.44) : dark ? 0.23 : 0.16),
    highlight: withAlpha('#ffffff', dark ? 0.14 : 0.55),
    text: capsuleText,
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
