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

import { contrast, darkBackground } from './color.ts';
import {
  PILL,
  defaultRuntimePalette,
  lookChoice,
  lookElevation,
  lookRadius,
  lookTokens,
  presetLooks,
  resolveSansFont,
  shapeValue,
  unchanged,
  type Elevation,
  type Look,
  type LookColors,
  type LookTokens,
} from './look.ts';
import {
  resolveCapsuleTint,
  resolveStateLayers,
  resolveStatusDot,
  resolveSurfaceHierarchy,
  resolveTopbarGeometry,
  type CapsuleTintRecipe,
  type StatusDotRecipe,
  type StatusDotTone,
  type SurfaceHierarchy,
  type TopbarGeometry,
} from './recipes.ts';

export type ThemeAppearance = 'light' | 'dark';
export type ThemeColorPreference = 'system' | ThemeAppearance;
export type ThemePlatformIdiom = 'desktop' | 'web' | 'mobile' | 'terminal';
export type ThemePlatformOs = 'macos' | 'windows' | 'linux' | 'ios' | 'android' | 'web';

export const DEFAULT_TEXT_SIZE = 14;
export const MIN_TEXT_SIZE = 12;
export const MAX_TEXT_SIZE = 18;
export const MIN_UI_SCALE = MIN_TEXT_SIZE / DEFAULT_TEXT_SIZE;
export const MAX_UI_SCALE = 1.3;

export const DEFAULT_FONT_WEIGHT = 400;
export const MIN_FONT_WEIGHT = 200;
export const MAX_FONT_WEIGHT = 600;
export const FONT_WEIGHT_STEP = 100;

export const FONT_SIZES = {
  micro: 10,
  caption: 11,
  small: 12,
  secondary: 13,
  body: 14,
  subtitle: 15,
  title: 16,
  section: 18,
  heading: 20,
  display: 24,
} as const;

export const FONT_WEIGHTS = {
  regular: '400',
  medium: '500',
  semibold: '600',
  bold: '700',
} as const;

export const MOTION_TOKENS = {
  overlayEnter: 150,
  overlayExit: 100,
  surface: 180,
  distanceEnter: 4,
  scaleDropdownIn: 0.96,
  scaleDropdownOut: 0.98,
} as const;

export type SemanticPalette = LookTokens & {
  success: string;
  warning: string;
  danger: string;
  added: string;
  removed: string;
  scrim: string;
  shadow: string;
};

const DEFAULT_STATUS_DARK = {
  success: '#4ade80',
  warning: '#fbbf24',
  danger: '#f87171',
  added: '#1a3326',
  removed: '#3a2228',
  scrim: '#00000099',
  shadow: '#00000099',
} as const;

const DEFAULT_STATUS_LIGHT = {
  success: '#15803d',
  warning: '#b45309',
  danger: '#b91c1c',
  added: '#e2f3e6',
  removed: '#fbe7e8',
  scrim: '#0c121c40',
  shadow: '#0c121c24',
} as const;

export const DEFAULT_PALETTE_DARK: SemanticPalette = {
  ...defaultRuntimePalette.dark,
  accentHover: '#93c5fd',
  onAccent: '#0d1016',
  action: '#eceff5',
  actionHover: '#d5dce7',
  onAction: '#11151d',
  brand: '#60a5fa',
  line: '#eceff51c',
  lineSoft: '#eceff511',
  pressed: '#2b3344',
  highlight: '#ffffff0e',
  ...DEFAULT_STATUS_DARK,
};

export const DEFAULT_PALETTE_LIGHT: SemanticPalette = {
  ...defaultRuntimePalette.light,
  accentHover: '#1d4ed8',
  onAccent: '#ffffff',
  action: '#141820',
  actionHover: '#2a3140',
  onAction: '#ffffff',
  brand: '#2563eb',
  line: '#1418201a',
  lineSoft: '#14182010',
  pressed: '#dfe4eb',
  highlight: '#ffffff',
  ...DEFAULT_STATUS_LIGHT,
};

export const defaultPaletteColors = (dark: boolean): SemanticPalette =>
  dark ? DEFAULT_PALETTE_DARK : DEFAULT_PALETTE_LIGHT;

export type ThemeEnvironment = {
  systemColorScheme: ThemeAppearance;
  colorSchemePreference?: ThemeColorPreference;
  os?: ThemePlatformOs | string;
  idiom?: ThemePlatformIdiom | string;
};

export type ThemeAccessibility = {
  highContrast?: boolean;
  reducedMotion?: boolean;
  uiScale?: number;
  fontWeight?: number;
};

export type ResolveThemeInput = {
  look?: Look | null;
  environment?: Partial<ThemeEnvironment>;
  accessibility?: ThemeAccessibility;
};

export type NshCssVars = {
  background: string;
  foreground: string;
  card: string;
  'card-foreground': string;
  popover: string;
  'popover-foreground': string;
  primary: string;
  'primary-foreground': string;
  secondary: string;
  'secondary-foreground': string;
  muted: string;
  'muted-foreground': string;
  accent: string;
  'accent-foreground': string;
  border: string;
  input: string;
  ring: string;
};

export type NshThemePayload = {
  cssVars: {
    light: NshCssVars;
    dark: NshCssVars;
    theme?: { 'font-sans': string };
  };
};

export type ResolvedTheme = {
  look: Look;
  isCustomLook: boolean;
  appearance: ThemeAppearance;
  dark: boolean;
  terminal: boolean;
  highContrast: boolean;
  reducedMotion: boolean;
  uiScale: number;
  fontWeight: number;
  fontFamily: string | undefined;
  colors: SemanticPalette;
  surfaces: SurfaceHierarchy;
  states: {
    quiet: string;
    hover: string;
    selected: string;
    press: string;
    focusRing: string;
  };
  motion: {
    overlayEnter: number;
    overlayExit: number;
    surface: number;
    distanceEnter: number;
    scaleDropdownIn: number;
    scaleDropdownOut: number;
  };
  typography: {
    fontSizes: Record<keyof typeof FONT_SIZES, number>;
    baseFontWeight: number;
    letterSpacing: number;
  };
  geometry: {
    elevation: Elevation;
    controlRadius: number;
    lineWidth: number;
    topbar: TopbarGeometry;
    statusDots: Record<StatusDotTone, StatusDotRecipe>;
    capsule: CapsuleTintRecipe;
  };
  nshTheme: NshThemePayload | null;
};

function clampUiScale(scale: number | undefined): number {
  if (typeof scale !== 'number' || !Number.isFinite(scale)) return 1;
  return Math.min(MAX_UI_SCALE, Math.max(MIN_UI_SCALE, scale));
}

function clampFontWeight(weight: number | undefined): number {
  if (typeof weight !== 'number' || !Number.isFinite(weight)) return DEFAULT_FONT_WEIGHT;
  const clamped = Math.min(MAX_FONT_WEIGHT, Math.max(MIN_FONT_WEIGHT, weight));
  return Math.round(clamped / FONT_WEIGHT_STEP) * FONT_WEIGHT_STEP;
}

export function resolveNshCssVars(
  colors: LookColors,
  look: Look,
  highContrast = false,
): NshCssVars {
  const t = lookTokens(colors, look, { highContrast });
  const primary = t.accentText;
  const primaryForeground =
    contrast('#ffffff', primary) >= contrast('#111111', primary) ? '#ffffff' : '#111111';
  return {
    background: t.background,
    foreground: t.text,
    card: t.surface,
    'card-foreground': t.text,
    popover: t.surface,
    'popover-foreground': t.text,
    primary,
    'primary-foreground': primaryForeground,
    secondary: t.raised,
    'secondary-foreground': t.secondary,
    muted: t.raised,
    'muted-foreground': t.muted,
    accent: t.pressed,
    'accent-foreground': t.text,
    border: t.line,
    input: t.line,
    ring: primary,
  };
}

export function resolveNshThemePayload(
  look: Look | null,
  environment: Pick<ThemeEnvironment, 'os' | 'idiom'>,
  accessibility?: Pick<ThemeAccessibility, 'highContrast'>,
): NshThemePayload | null {
  const normalizedLook = look && look.base === 'default' && unchanged(look) ? null : look;
  const font = resolveSansFont(
    normalizedLook,
    environment.os ?? 'macos',
    environment.idiom ?? 'desktop',
  );
  const forceHigh = Boolean(accessibility?.highContrast);
  if (!normalizedLook && !font && !forceHigh) return null;
  const effective = normalizedLook ?? presetLooks.default;
  return {
    cssVars: {
      light: resolveNshCssVars(effective.cssVars.light, effective, forceHigh),
      dark: resolveNshCssVars(effective.cssVars.dark, effective, forceHigh),
      ...(font ? { theme: { 'font-sans': font } } : {}),
    },
  };
}

/**
 * Pure semantic theme derivation: `Look + system environment + accessibility -> ResolvedTheme`.
 * Holds zero persistence, signal, or host runtime state.
 */
export function resolveTheme(input: ResolveThemeInput = {}): ResolvedTheme {
  const env: ThemeEnvironment = {
    systemColorScheme: input.environment?.systemColorScheme ?? 'light',
    colorSchemePreference: input.environment?.colorSchemePreference ?? 'system',
    os: input.environment?.os ?? 'macos',
    idiom: input.environment?.idiom ?? 'desktop',
  };
  const terminal = env.idiom === 'terminal';
  const rawLook = input.look ?? null;
  const normalizedLook =
    terminal || !rawLook || (rawLook.base === 'default' && unchanged(rawLook)) ? null : rawLook;
  const isCustomLook = normalizedLook !== null;
  const effectiveLook = normalizedLook ?? presetLooks.default;

  const requestedAppearance: ThemeAppearance = terminal
    ? 'dark'
    : env.colorSchemePreference && env.colorSchemePreference !== 'system'
      ? env.colorSchemePreference
      : env.systemColorScheme;

  const picked = effectiveLook.cssVars[requestedAppearance];
  const dark = terminal
    ? true
    : isCustomLook
      ? darkBackground(picked.background)
      : requestedAppearance === 'dark';
  const appearance: ThemeAppearance = dark ? 'dark' : 'light';

  const forceHigh = Boolean(input.accessibility?.highContrast);
  const highContrast = !terminal && (forceHigh || lookChoice(effectiveLook, 'contrast') === 'high');
  const reducedMotion = Boolean(input.accessibility?.reducedMotion);
  const uiScale = clampUiScale(input.accessibility?.uiScale);
  const fontWeight = clampFontWeight(input.accessibility?.fontWeight);
  const fontFamily = resolveSansFont(normalizedLook, env.os ?? 'macos', env.idiom ?? 'desktop');

  const statusTokens = dark ? DEFAULT_STATUS_DARK : DEFAULT_STATUS_LIGHT;
  // Unchanged default in standard mode uses hand-tuned defaultPaletteColors; any custom look or
  // high-contrast override derives tokens through lookTokens so surface/state contracts hold.
  const colors: SemanticPalette =
    !isCustomLook && !highContrast
      ? defaultPaletteColors(dark)
      : {
          ...lookTokens(picked, effectiveLook, { highContrast }),
          ...statusTokens,
        };

  const surfaces = resolveSurfaceHierarchy(colors, {
    look: normalizedLook,
    dark,
    highContrast,
    terminal,
  });

  const states = resolveStateLayers(colors, dark, highContrast, terminal);

  const motion = reducedMotion
    ? {
        overlayEnter: 0,
        overlayExit: 0,
        surface: 0,
        distanceEnter: 0,
        scaleDropdownIn: 1,
        scaleDropdownOut: 1,
      }
    : { ...MOTION_TOKENS };

  const scaledFontSizes = Object.fromEntries(
    Object.entries(FONT_SIZES).map(([key, size]) => [key, Math.round(size * uiScale * 100) / 100]),
  ) as Record<keyof typeof FONT_SIZES, number>;

  const statusDots = {
    accent: resolveStatusDot('accent', colors),
    success: resolveStatusDot('success', colors),
    warning: resolveStatusDot('warning', colors),
    danger: resolveStatusDot('danger', colors),
    muted: resolveStatusDot('muted', colors),
  };

  const capsule = resolveCapsuleTint({
    background: colors.background,
    surface: colors.surface,
    text: colors.text,
    dark,
    highContrast,
  });

  return {
    look: effectiveLook,
    isCustomLook,
    appearance,
    dark,
    terminal,
    highContrast,
    reducedMotion,
    uiScale,
    fontWeight,
    fontFamily,
    colors,
    surfaces,
    states,
    motion,
    typography: {
      fontSizes: scaledFontSizes,
      baseFontWeight: fontWeight,
      letterSpacing: terminal ? 0 : shapeValue(effectiveLook, 'letter-spacing'),
    },
    geometry: {
      elevation: terminal ? 'flat' : lookElevation(normalizedLook),
      controlRadius: terminal ? 8 : lookRadius(effectiveLook, PILL),
      lineWidth: terminal ? 1 : shapeValue(effectiveLook, 'border-width'),
      topbar: resolveTopbarGeometry(effectiveLook, terminal),
      statusDots,
      capsule,
    },
    nshTheme: terminal
      ? null
      : resolveNshThemePayload(normalizedLook, env, { highContrast: forceHigh }),
  };
}
