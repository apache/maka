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

import { actionPressColorOf, contrast, darkBackground } from './color.ts';
import {
  PILL,
  defaultRuntimePalette,
  lookChoice,
  lookElevation,
  lookRadius,
  lookTokens,
  presetLooks,
  resolveSansFont,
  sameLookColors,
  shapeValue,
  unchanged,
  type Elevation,
  type Look,
  type LookColors,
  type LookTokens,
} from './look.ts';
import {
  resolveCornerRadius,
  resolveStateLayers,
  resolveStatusDot,
  resolveSurfaceHierarchy,
  type StatusDotRecipe,
  type StatusDotTone,
  type SurfaceHierarchy,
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

export type FontSizes = Record<keyof typeof FONT_SIZES, number>;

/**
 * Computes line height proportionally from a base `fontSize` so native host `font_scale`
 * (e.g. 14pt -> 18pt) scales both glyph and line box together without vertical clipping.
 */
export function proportionalLineHeight(fontSize: number, terminal = false): number {
  return terminal ? Math.max(16, Math.round(fontSize * 1.25)) : Math.round(fontSize * 1.4);
}

export const MOTION_TOKENS = {
  hoverIn: 120,
  hoverOut: 200,
  press: 80,
  release: 150,
  pressScale: 0.97,
  pressScaleIcon: 0.95,

  overlayEnter: 250,
  overlayExit: 150,
  panelEnter: 300,
  panelExit: 200,
  sheetEnter: 400,
  sheetExit: 250,
  toastEnter: 350,
  toastExit: 250,
  tooltipDelay: 350,
  tooltipWarmGroupWindow: 300,
  tooltipEnter: 150,

  swapText: 150,
  swapIcon: 250,
  slide: 250,
  collapse: 250,

  listEnter: 250,
  listExit: 150,
  listCollapse: 200,
  stagger: 40,

  indicatorIn: 150,
  indicatorOut: 100,
  feedbackDelay: 300,
  feedbackMin: 500,
  shake: 280,
  spin: 800,
  pulse: 2000,

  weight: { stiffness: 420, damping: 41, mass: 1 },
  toss: { stiffness: 420, damping: 33, mass: 1 },

  /** 120Hz critically-to-lightly damped physics spring presets aligned with NSH motion conventions. */
  springs: {
    move: { stiffness: 380, damping: 36, mass: 1 },
    control: { stiffness: 480, damping: 38, mass: 1 },
    enter: { stiffness: 340, damping: 30, mass: 1 },
  },

  ease: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easeCurve: [0.22, 1, 0.36, 1] as readonly [number, number, number, number],
  easeExit: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easePop: 'cubic-bezier(0.34, 1.36, 0.64, 1)',
  easePopCurve: [0.34, 1.36, 0.64, 1] as readonly [number, number, number, number],
  easeOut: 'ease-out',
  easeSwap: 'ease-in-out',
  easeDrawer: 'cubic-bezier(0.32, 0.72, 0, 1)',

  distanceEnter: 4,
  scaleModal: 0.96,
  scaleDropdownIn: 0.97,
  scaleDropdownOut: 0.99,
  scaleTooltip: 0.98,
} as const;

/** Standardized Tailwind utility curves derived from MOTION_TOKENS for zero ad-hoc cubic-bezier strings. */
export const MOTION_TW = {
  ease: 'ease-[cubic-bezier(0.22,1,0.36,1)]',
  easeOut: 'ease-[cubic-bezier(0,0,0.2,1)]',
  easeStandard: 'ease-[cubic-bezier(0.2,0,0,1)]',
  easePop: 'ease-[cubic-bezier(0.34,1.36,0.64,1)]',
  easeDrawer: 'ease-[cubic-bezier(0.32,0.72,0,1)]',
  reduce: 'motion-reduce:transition-none',
} as const;

export type SpringPreset = {
  readonly stiffness: number;
  readonly damping: number;
  readonly mass: number;
};

export type MotionSprings = {
  readonly move: SpringPreset;
  readonly control: SpringPreset;
  readonly enter: SpringPreset;
};

export type MotionTokens = {
  hoverIn: number;
  hoverOut: number;
  press: number;
  release: number;
  pressScale: number;
  pressScaleIcon: number;
  overlayEnter: number;
  overlayExit: number;
  panelEnter: number;
  panelExit: number;
  sheetEnter: number;
  sheetExit: number;
  toastEnter: number;
  toastExit: number;
  tooltipDelay: number;
  tooltipWarmGroupWindow: number;
  tooltipEnter: number;
  swapText: number;
  swapIcon: number;
  slide: number;
  collapse: number;
  listEnter: number;
  listExit: number;
  listCollapse: number;
  stagger: number;
  indicatorIn: number;
  indicatorOut: number;
  feedbackDelay: number;
  feedbackMin: number;
  shake: number;
  spin: number;
  pulse: number;
  weight: SpringPreset;
  toss: SpringPreset;
  springs: MotionSprings;
  ease: string;
  easeCurve: readonly [number, number, number, number];
  easeExit: string;
  easePop: string;
  easePopCurve: readonly [number, number, number, number];
  easeOut: string;
  easeSwap: string;
  easeDrawer: string;
  distanceEnter: number;
  scaleModal: number;
  scaleDropdownIn: number;
  scaleDropdownOut: number;
  scaleTooltip: number;
};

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
  sidebarText: defaultRuntimePalette.dark.text,
  sidebarSecondary: defaultRuntimePalette.dark.secondary,
  sidebarMuted: defaultRuntimePalette.dark.muted,
  sidebarAccentText: defaultRuntimePalette.dark.accentText,
  accentHover: '#93c5fd',
  onAccent: '#0d1016',
  action: '#eceff5',
  actionHover: '#d5dce7',
  actionPress: actionPressColorOf('#d5dce7', '#11151d', true),
  onAction: '#11151d',
  brand: '#60a5fa',
  line: '#eceff51c',
  lineSoft: '#eceff511',
  pressed: '#2b3344',
  highlight: '#ffffff18',
  ...DEFAULT_STATUS_DARK,
};

export const DEFAULT_PALETTE_LIGHT: SemanticPalette = {
  ...defaultRuntimePalette.light,
  sidebarText: defaultRuntimePalette.light.text,
  sidebarSecondary: defaultRuntimePalette.light.secondary,
  sidebarMuted: defaultRuntimePalette.light.muted,
  sidebarAccentText: defaultRuntimePalette.light.accentText,
  accentHover: '#1d4ed8',
  onAccent: '#ffffff',
  action: '#141820',
  actionHover: '#2a3140',
  actionPress: actionPressColorOf('#2a3140', '#ffffff', false),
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
  motion: MotionTokens;
  typography: {
    /** Unscaled base font sizes passed to NSH text nodes (host `set_font_scale` scales rendering). */
    fontSizes: FontSizes;
    /** Pre-scaled font sizes (`FONT_SIZES * uiScale`) for layout calculations or non-NSH targets. */
    scaledFontSizes: FontSizes;
    baseFontWeight: number;
    letterSpacing: number;
  };
  geometry: {
    elevation: Elevation;
    controlRadius: number;
    modalRadius: number;
    lineWidth: number;
    statusDots: Record<StatusDotTone, StatusDotRecipe>;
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
  const effectiveLook = look ?? presetLooks.default;
  const hasCustomColors =
    look !== null && !(look.base === 'default' && sameLookColors(look, presetLooks.default));
  const font = resolveSansFont(look, environment.os ?? 'macos', environment.idiom ?? 'desktop');
  const forceHigh =
    Boolean(accessibility?.highContrast) || lookChoice(effectiveLook, 'contrast') === 'high';
  if (!hasCustomColors && !font && !forceHigh) return null;
  return {
    cssVars: {
      light: resolveNshCssVars(effectiveLook.cssVars.light, effectiveLook, forceHigh),
      dark: resolveNshCssVars(effectiveLook.cssVars.dark, effectiveLook, forceHigh),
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

  // Preserve hand-tuned defaultPaletteColors when only geometry/font changed on default preset so
  // editing radius/border-width/shadow never causes a color jump.
  const usesDefaultPalette =
    !highContrast &&
    (terminal ||
      !normalizedLook ||
      (normalizedLook.base === 'default' && sameLookColors(normalizedLook, presetLooks.default)));

  const statusTokens = dark ? DEFAULT_STATUS_DARK : DEFAULT_STATUS_LIGHT;
  const colors: SemanticPalette = usesDefaultPalette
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

  const motion: MotionTokens = reducedMotion
    ? {
        ...MOTION_TOKENS,
        hoverIn: 0,
        hoverOut: 0,
        press: 0,
        release: 0,
        pressScale: 1,
        pressScaleIcon: 1,
        overlayEnter: 0,
        overlayExit: 0,
        panelEnter: 0,
        panelExit: 0,
        sheetEnter: 0,
        sheetExit: 0,
        toastEnter: 0,
        toastExit: 0,
        tooltipDelay: 0,
        tooltipWarmGroupWindow: 0,
        tooltipEnter: 0,
        swapText: 0,
        swapIcon: 0,
        slide: 0,
        collapse: 0,
        listEnter: 0,
        listExit: 0,
        listCollapse: 0,
        stagger: 0,
        indicatorIn: 0,
        indicatorOut: 0,
        feedbackDelay: 0,
        feedbackMin: 0,
        shake: 0,
        distanceEnter: 0,
        scaleModal: 1,
        scaleDropdownIn: 1,
        scaleDropdownOut: 1,
        scaleTooltip: 1,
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
      fontSizes: { ...FONT_SIZES },
      scaledFontSizes,
      baseFontWeight: fontWeight,
      letterSpacing: terminal ? 0 : shapeValue(effectiveLook, 'letter-spacing'),
    },
    geometry: {
      elevation: terminal ? 'flat' : lookElevation(normalizedLook),
      controlRadius: terminal ? 8 : lookRadius(effectiveLook, PILL),
      modalRadius: resolveCornerRadius(effectiveLook, { kind: 'modal', terminal }),
      lineWidth: terminal ? 1 : shapeValue(effectiveLook, 'border-width'),
      statusDots,
    },
    nshTheme: terminal
      ? null
      : resolveNshThemePayload(normalizedLook, env, { highContrast: forceHigh }),
  };
}
