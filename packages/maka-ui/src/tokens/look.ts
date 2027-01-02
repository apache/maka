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
  actionPressColorOf,
  compositeOver,
  compositeSurfaceState,
  contrast,
  darkBackground,
  layeredColor,
  lighten,
  mix,
  paletteTokens,
  readable,
  readableAcross,
  toOklab,
  type PaletteRecipe,
} from './color.ts';

export type LookId =
  | 'default'
  | 'mono'
  | 'paper'
  | 'morandi'
  | 'terminal'
  | 'blueprint'
  | 'bauhaus'
  | 'brutalist'
  | 'contrast';

export const lookIds: LookId[] = [
  'default',
  'mono',
  'paper',
  'morandi',
  'terminal',
  'blueprint',
  'bauhaus',
  'brutalist',
  'contrast',
];

export type LookColors = {
  background: string;
  foreground: string;
  primary: string;
  card?: string;
  border?: string;
  'muted-foreground'?: string;
  'shadow-color'?: string;
};

export type LookColor = Exclude<keyof LookColors, 'shadow-color'>;
export const pickedColors: LookColor[] = ['background', 'foreground', 'primary'];
export const derivedColors: LookColor[] = ['card', 'border', 'muted-foreground'];

export type LookShape = {
  radius?: number;
  'border-width'?: number;
  'letter-spacing'?: number;
  'shadow-x'?: number;
  'shadow-y'?: number;
  'shadow-blur'?: number;
  'shadow-spread'?: number;
  'shadow-opacity'?: number;
};

export type ShapeKey = keyof LookShape;

export const defaultShape: Required<LookShape> = {
  radius: 8,
  'border-width': 1,
  'letter-spacing': 0,
  'shadow-x': 0,
  'shadow-y': 0,
  'shadow-blur': 0,
  'shadow-spread': 0,
  'shadow-opacity': 0,
};

const shapeKeys = Object.keys(defaultShape) as ShapeKey[];

export const shapeLimits: Record<ShapeKey, [min: number, max: number]> = {
  radius: [0, 20],
  'border-width': [1, 3],
  'letter-spacing': [-0.5, 1.5],
  'shadow-x': [-12, 12],
  'shadow-y': [-12, 12],
  'shadow-blur': [0, 32],
  'shadow-spread': [-8, 8],
  'shadow-opacity': [0, 1],
};

export const shapeValue = (look: Look, key: ShapeKey): number =>
  look.cssVars.theme[key] ?? defaultShape[key];

export type Depth = 'flat' | 'lifted';
export const depths: Depth[] = ['flat', 'lifted'];

export type ControlShape = 'pill' | 'rounded';
export const controlShapes: ControlShape[] = ['pill', 'rounded'];

export type Contrast = 'standard' | 'high';
export const contrasts: Contrast[] = ['standard', 'high'];

export type ButtonFill = 'ink' | 'accent';
export const buttonFills: ButtonFill[] = ['ink', 'accent'];

const choiceKeys = {
  depth: [depths, 'lifted'],
  'control-shape': [controlShapes, 'pill'],
  contrast: [contrasts, 'standard'],
  'button-fill': [buttonFills, 'ink'],
} as const;

type ChoiceKey = keyof typeof choiceKeys;
type Choices = {
  depth?: Depth;
  'control-shape'?: ControlShape;
  contrast?: Contrast;
  'button-fill'?: ButtonFill;
};

export const lookChoice = <K extends ChoiceKey>(look: Look, key: K): NonNullable<Choices[K]> =>
  (look.cssVars.theme[key] ?? choiceKeys[key][1]) as NonNullable<Choices[K]>;

const validChoice = (key: ChoiceKey, value: unknown): boolean =>
  (choiceKeys[key][0] as readonly unknown[]).includes(value);

export type Look = {
  base: LookId;
  cssVars: {
    light: LookColors;
    dark: LookColors;
    theme: { 'font-sans'?: string | null } & Choices & LookShape;
  };
};

export type Elevation = 'own' | Depth;

export const lookElevation = (look: Look | null): Elevation =>
  !look ? 'lifted' : shapeValue(look, 'shadow-opacity') > 0 ? 'own' : lookChoice(look, 'depth');

export type FontChoice = 'system' | 'serif' | 'mono' | 'geometric';
export const fontChoices: FontChoice[] = ['system', 'serif', 'mono', 'geometric'];

export const WINDOWS_DEFAULT_SANS_FONT = '"Noto Sans SC", "Microsoft YaHei", sans-serif';

export const resolveSansFont = (
  look: Look | null,
  os: string,
  idiom: string,
): string | undefined => {
  const font = look?.cssVars.theme['font-sans'];
  if (font === null) return undefined;
  return font ?? (os === 'windows' && idiom !== 'terminal' ? WINDOWS_DEFAULT_SANS_FONT : undefined);
};

export const fontFamilies: Record<Exclude<FontChoice, 'system'>, string> = {
  serif: 'Georgia, "Songti SC", "Noto Serif CJK SC", serif',
  mono: 'Menlo, Consolas, "PingFang SC", monospace',
  geometric: 'Futura, "Century Gothic", "PingFang SC", sans-serif',
};

export const fontChoice = (family: string | null | undefined): FontChoice | null =>
  family === undefined || family === null
    ? 'system'
    : ((Object.entries(fontFamilies).find(([, value]) => value === family)?.[0] as FontChoice) ??
      null);

const makeLook = (
  base: LookId,
  light: LookColors,
  dark: LookColors,
  font?: Exclude<FontChoice, 'system'>,
  shape: LookShape & Choices = {},
): Look => ({
  base,
  cssVars: {
    light,
    dark,
    theme: { ...(font ? { 'font-sans': fontFamilies[font] } : {}), ...shape },
  },
});

export const hardShadow = {
  'shadow-x': 4,
  'shadow-y': 4,
  'shadow-opacity': 1,
} satisfies LookShape;

export const defaultRuntimePalette = {
  light: {
    background: '#ffffff',
    surface: '#f3f5f8',
    raised: '#eaeef3',
    sidebar: '#f0f2f5',
    text: '#1a1c1f',
    secondary: '#3b4250',
    muted: '#57606f',
    accent: '#2563eb',
    accentText: '#2563eb',
  },
  dark: {
    background: '#141922',
    surface: '#1c222e',
    raised: '#242b38',
    sidebar: '#0b0e14',
    text: '#eceff5',
    secondary: '#c0c8d4',
    muted: '#939eb0',
    accent: '#60a5fa',
    accentText: '#60a5fa',
  },
};

export const presetLooks: Record<LookId, Look> = {
  default: makeLook(
    'default',
    {
      background: defaultRuntimePalette.light.background,
      foreground: defaultRuntimePalette.light.text,
      primary: defaultRuntimePalette.light.accent,
      card: defaultRuntimePalette.light.sidebar,
      border: '#dfe4ec',
      'muted-foreground': defaultRuntimePalette.light.muted,
    },
    {
      background: defaultRuntimePalette.dark.background,
      foreground: defaultRuntimePalette.dark.text,
      primary: defaultRuntimePalette.dark.accent,
      card: defaultRuntimePalette.dark.sidebar,
      border: '#252c3b',
      'muted-foreground': defaultRuntimePalette.dark.muted,
    },
    undefined,
    { 'control-shape': 'rounded' },
  ),
  mono: makeLook(
    'mono',
    { background: '#ffffff', foreground: '#0a0a0a', primary: '#0a0a0a', border: '#e5e5e5' },
    {
      background: '#0a0a0a',
      card: '#000000',
      foreground: '#ededed',
      primary: '#ededed',
      border: '#2a2a2a',
    },
    undefined,
    { radius: 6, depth: 'flat' },
  ),
  paper: makeLook(
    'paper',
    { background: '#f6f1e5', foreground: '#23201c', primary: '#b5392a', border: '#d9d0bc' },
    { background: '#1d1b18', foreground: '#e9e2d2', primary: '#d4574a', border: '#3a362f' },
    'serif',
    { radius: 2, 'letter-spacing': 0.5, depth: 'flat', 'control-shape': 'rounded' },
  ),
  morandi: makeLook(
    'morandi',
    { background: '#f1efec', foreground: '#3f3d3b', primary: '#7d8f8a', border: '#ddd9d4' },
    { background: '#2b2a2c', foreground: '#e4e0dc', primary: '#a9bab5', border: '#454347' },
    undefined,
    { radius: 12 },
  ),
  terminal: makeLook(
    'terminal',
    {
      background: '#efebdd',
      foreground: '#1f3a22',
      primary: '#a85a00',
      border: '#c9c3ae',
      'shadow-color': '#7ce38b',
    },
    {
      background: '#0c0f0a',
      foreground: '#b8f5b0',
      primary: '#ffb000',
      border: '#1f3a22',
      'shadow-color': '#7ce38b',
    },
    'mono',
    {
      radius: 0,
      'shadow-blur': 8,
      'shadow-opacity': 0.25,
      depth: 'flat',
      'control-shape': 'rounded',
    },
  ),
  blueprint: makeLook(
    'blueprint',
    { background: '#f7fafd', foreground: '#123a6b', primary: '#1f5fa8', border: '#9db7d6' },
    { background: '#123a6b', foreground: '#eaf2fb', primary: '#9fd3ff', border: '#5c86b8' },
    'mono',
    { radius: 2, 'letter-spacing': 0.5, depth: 'flat', 'control-shape': 'rounded' },
  ),
  bauhaus: makeLook(
    'bauhaus',
    { background: '#f4f1ea', foreground: '#111111', primary: '#d62b1f', border: '#111111' },
    { background: '#141414', foreground: '#f2efe8', primary: '#f2c12e', border: '#5a5a5a' },
    'geometric',
    {
      radius: 0,
      'border-width': 2,
      'letter-spacing': 0.3,
      depth: 'flat',
      'control-shape': 'rounded',
      'button-fill': 'accent',
    },
  ),
  brutalist: makeLook(
    'brutalist',
    {
      background: '#fff8e7',
      foreground: '#000000',
      primary: '#ffd60a',
      border: '#000000',
      'shadow-color': '#000000',
    },
    {
      background: '#16161a',
      foreground: '#ffffff',
      primary: '#ffd60a',
      border: '#b9b9c0',
      'shadow-color': '#55555e',
    },
    undefined,
    {
      radius: 6,
      'border-width': 2,
      ...hardShadow,
      depth: 'flat',
      'control-shape': 'rounded',
      'button-fill': 'accent',
    },
  ),
  contrast: makeLook(
    'contrast',
    {
      background: '#ffffff',
      foreground: '#000000',
      primary: '#0040c0',
      card: '#ffffff',
      border: '#3d3d3d',
      'muted-foreground': '#333333',
    },
    {
      background: '#000000',
      foreground: '#ffffff',
      primary: '#7cc4ff',
      card: '#000000',
      border: '#8c8c8c',
      'muted-foreground': '#d6d6d6',
    },
    undefined,
    { depth: 'flat', contrast: 'high' },
  ),
};

const colorKeys: LookColor[] = [...pickedColors, ...derivedColors];
const optionalColors = [...derivedColors, 'shadow-color'] as const;
const blockColorKeys = [...pickedColors, ...optionalColors];
const sameColors = (a: LookColors, b: LookColors): boolean =>
  colorKeys.every((key) => a[key] === b[key]);
const outlineKeys = shapeKeys.filter((key) => !key.startsWith('shadow-'));

export const sameAppearance = (a: Look, b: Look): boolean =>
  sameColors(a.cssVars.light, b.cssVars.light) &&
  sameColors(a.cssVars.dark, b.cssVars.dark) &&
  a.cssVars.theme['font-sans'] === b.cssVars.theme['font-sans'] &&
  outlineKeys.every((key) => shapeValue(a, key) === shapeValue(b, key)) &&
  lookShadow(a, false) === lookShadow(b, false) &&
  lookShadow(a, true) === lookShadow(b, true) &&
  lookElevation(a) === lookElevation(b) &&
  lookChoice(a, 'control-shape') === lookChoice(b, 'control-shape') &&
  lookChoice(a, 'contrast') === lookChoice(b, 'contrast') &&
  lookChoice(a, 'button-fill') === lookChoice(b, 'button-fill');

export const sameLookColors = (a: Look, b: Look): boolean =>
  sameColors(a.cssVars.light, b.cssVars.light) &&
  sameColors(a.cssVars.dark, b.cssVars.dark) &&
  lookChoice(a, 'contrast') === lookChoice(b, 'contrast') &&
  lookChoice(a, 'button-fill') === lookChoice(b, 'button-fill');

export const sameLook = (a: Look | null, b: Look | null): boolean =>
  a === b || (!!a && !!b && a.base === b.base && sameAppearance(a, b));

export const unchanged = (value: Look): boolean => sameAppearance(value, presetLooks[value.base]);

const hex = (value: unknown): value is string =>
  typeof value === 'string' && /^#[0-9a-f]{6}$/.test(value);

const validColors = (value: unknown): value is LookColors => {
  const colors = value as Record<string, unknown> | null;
  return (
    !!colors &&
    typeof colors === 'object' &&
    pickedColors.every((key) => hex(colors[key])) &&
    optionalColors.every((key) => colors[key] === undefined || hex(colors[key]))
  );
};

const readShape = (theme: Record<string, unknown> | undefined): LookShape =>
  Object.fromEntries(
    shapeKeys.flatMap((key) => {
      const value = theme?.[key];
      const [min, max] = shapeLimits[key];
      return typeof value === 'number' && value >= min && value <= max ? [[key, value]] : [];
    }),
  );

export function readLook(value: unknown): Look | null {
  const saved = value as Look | null;
  if (
    !saved ||
    typeof saved !== 'object' ||
    !lookIds.includes(saved.base) ||
    !validColors(saved.cssVars?.light) ||
    !validColors(saved.cssVars?.dark)
  )
    return null;
  const font = saved.cssVars.theme?.['font-sans'];
  const choices = Object.fromEntries(
    (Object.keys(choiceKeys) as ChoiceKey[]).flatMap((key) => {
      const choice = validChoice(key, saved.cssVars.theme?.[key])
        ? saved.cssVars.theme[key]
        : presetLooks[saved.base].cssVars.theme[key];
      return choice === undefined ? [] : [[key, choice]];
    }),
  );
  return {
    base: saved.base,
    cssVars: {
      light: { ...saved.cssVars.light },
      dark: { ...saved.cssVars.dark },
      theme: {
        ...(font === null
          ? { 'font-sans': null }
          : typeof font === 'string' && font.trim()
            ? { 'font-sans': font }
            : {}),
        ...choices,
        ...readShape(saved.cssVars.theme),
      },
    },
  };
}

export type ThemeBlock = { look: Look; name: string | null; ignored: number };
const blockName = 40;
const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

const DEFAULT_SANS_BLOCK_VALUE = 'default';

export function readThemeBlock(value: unknown): ThemeBlock | null {
  if (!isRecord(value) || !isRecord(value.cssVars) || !lookIds.includes(value.base as LookId))
    return null;
  const preset = presetLooks[value.base as LookId];
  const { light, dark, theme: fields } = value.cssVars;
  if (
    (light !== undefined && !isRecord(light)) ||
    (dark !== undefined && !isRecord(dark)) ||
    (fields !== undefined && !isRecord(fields))
  )
    return null;

  let ignored = 0;
  const colors = (base: LookColors, overridesInput: Record<string, unknown> = {}): LookColors => {
    const overrides: Partial<Record<keyof LookColors, string | null>> = {};
    for (const [name, color] of Object.entries(overridesInput)) {
      const key = name as keyof LookColors;
      const normalized = typeof color === 'string' ? color.toLowerCase() : color;
      if (blockColorKeys.includes(key) && hex(normalized)) overrides[key] = normalized;
      else if (optionalColors.includes(key) && color === null) overrides[key] = null;
      else ignored++;
    }
    const out = { ...base, ...overrides };
    const changed = pickedColors.some((key) => out[key] !== base[key]);
    for (const key of optionalColors) {
      if (overrides[key] === null || (changed && overrides[key] === undefined)) delete out[key];
    }
    return out as LookColors;
  };

  const theme: Record<string, unknown> = { ...preset.cssVars.theme };
  for (const [key, field] of Object.entries(fields ?? {})) {
    const limits = Object.hasOwn(shapeLimits, key) ? shapeLimits[key as ShapeKey] : undefined;
    const choice = Object.hasOwn(choiceKeys, key) ? (key as ChoiceKey) : undefined;
    if (field === null && choice) theme[key] = choiceKeys[choice][1];
    else if (field === null && key === 'font-sans') theme[key] = null;
    else if (key === 'font-sans' && field === DEFAULT_SANS_BLOCK_VALUE) delete theme[key];
    else if (field === null && limits) delete theme[key];
    else if (key === 'font-sans' && typeof field === 'string' && field.trim()) theme[key] = field;
    else if (choice && validChoice(choice, field)) theme[key] = field;
    else if (limits && typeof field === 'number' && field >= limits[0] && field <= limits[1])
      theme[key] = field;
    else ignored++;
  }
  const name = typeof value.name === 'string' ? value.name.trim().slice(0, blockName) : '';
  return {
    look: {
      base: preset.base,
      cssVars: {
        light: colors(preset.cssVars.light, light),
        dark: colors(preset.cssVars.dark, dark),
        theme: theme as Look['cssVars']['theme'],
      },
    },
    name: name || null,
    ignored,
  };
}

export function writeThemeBlock(look: Look): string {
  const preset = presetLooks[look.base].cssVars;
  const part = (key: keyof Look['cssVars']) => ({
    ...Object.fromEntries(
      Object.keys(preset[key]).map((name) => [
        name,
        key === 'theme' && name === 'font-sans' ? DEFAULT_SANS_BLOCK_VALUE : null,
      ]),
    ),
    ...Object.fromEntries(
      Object.entries(look.cssVars[key]).filter(([, value]) => value !== undefined),
    ),
  });
  return JSON.stringify(
    {
      base: look.base,
      cssVars: { light: part('light'), dark: part('dark'), theme: part('theme') },
    },
    null,
    2,
  );
}

export const minimumContrast: Partial<Record<LookColor, number>> = {
  foreground: 4.5,
  'muted-foreground': 4.5,
};

/** Worst contrast of a picked text color across `background` and `surface` (shared by `hardToRead` and `ThemeEditor`). */
export function pickedColorContrast(
  look: Look,
  mode: 'light' | 'dark',
  key: LookColor,
): { ratio: number; surfaces: readonly [string, string] } {
  const colors = look.cssVars[mode];
  const tokens = lookTokens(colors, look);
  const surfaces: readonly [string, string] = [tokens.background, tokens.surface];
  const color = colors[key];
  if (color === undefined) return { ratio: Number.POSITIVE_INFINITY, surfaces };
  return {
    ratio: Math.min(contrast(color, surfaces[0]), contrast(color, surfaces[1])),
    surfaces,
  };
}

/** Shifts a picked text color minimally to meet `minimum` on both `background` and `surface`. */
export function fixPickedColor(
  look: Look,
  mode: 'light' | 'dark',
  key: LookColor,
  minimum: number,
): string {
  const colors = look.cssVars[mode];
  const color = colors[key] ?? colors.foreground;
  if (key !== 'foreground') {
    const { surfaces } = pickedColorContrast(look, mode, key);
    return readableAcross(color, surfaces, minimum);
  }

  // Changing `foreground` also shifts the derived `surface` (mixed from `background` and
  // `foreground`), so each candidate re-derives its own `background` and `surface` before testing.
  const evaluate = (candidate: string) => {
    const derived = lookTokens({ ...colors, foreground: candidate }, look);
    return Math.min(contrast(candidate, derived.background), contrast(candidate, derived.surface));
  };
  if (evaluate(color) >= minimum) return color;
  const target = evaluate('#ffffff') >= evaluate('#000000') ? '#ffffff' : '#000000';
  let [low, high] = [0, 1];
  for (let i = 0; i < 20; i++) {
    const middle = (low + high) / 2;
    if (evaluate(mix(color, target, middle)) >= minimum) high = middle;
    else low = middle;
  }
  return mix(color, target, high);
}

export const hardToRead = (look: Look): boolean =>
  (['light', 'dark'] as const).some((mode) =>
    Object.entries(minimumContrast).some(([key, minimum]) => {
      const color = look.cssVars[mode][key as LookColor];
      if (color === undefined) return false;
      return pickedColorContrast(look, mode, key as LookColor).ratio < minimum!;
    }),
  );

export const scaledRadius = (n: number, r: number): number =>
  Math.min(Math.round((n * r) / defaultShape.radius), Math.max(n, 24));

export const PILL = 999;

export const lookRadius = (look: Look, n: number): number => {
  const r = shapeValue(look, 'radius');
  if (n >= PILL) return lookChoice(look, 'control-shape') === 'rounded' ? r : PILL;
  return scaledRadius(n, r);
};

export const controlWellRadius = (controlRadius: number, inset = 2): number =>
  controlRadius >= PILL ? PILL : controlRadius === 0 ? 0 : controlRadius + inset;

export function lookShadow(value: Look, dark: boolean, scale = 1): string | null {
  const opacity = shapeValue(value, 'shadow-opacity');
  if (opacity <= 0) return null;
  const color = value.cssVars[dark ? 'dark' : 'light']['shadow-color'] ?? '#000000';
  const alpha = Math.round(opacity * 255)
    .toString(16)
    .padStart(2, '0');
  const at = (key: ShapeKey) => shapeValue(value, key) * scale;
  return `${at('shadow-x')}px ${at('shadow-y')}px ${at('shadow-blur')}px ${shapeValue(value, 'shadow-spread')}px ${color}${alpha}`;
}

export function lookFromRecipe(recipe: PaletteRecipe): Look {
  const colors = (dark: boolean): LookColors => {
    const tokens = paletteTokens(recipe, dark);
    return {
      background: dark ? tokens.surface : tokens.background,
      foreground: tokens.text,
      primary: tokens.accent,
      card: dark ? tokens.background : tokens.surface,
      border: tokens.line,
      'muted-foreground': tokens.muted,
    };
  };
  return { base: 'morandi', cssVars: { light: colors(false), dark: colors(true), theme: {} } };
}

export type LookTokens = {
  background: string;
  surface: string;
  raised: string;
  sidebar: string;
  line: string;
  lineSoft: string;
  pressed: string;
  text: string;
  secondary: string;
  muted: string;
  sidebarText: string;
  sidebarSecondary: string;
  sidebarMuted: string;
  sidebarAccentText: string;
  accent: string;
  accentHover: string;
  accentText: string;
  onAccent: string;
  action: string;
  actionHover: string;
  actionPress: string;
  onAction: string;
  brand: string;
  highlight: string;
};

export type LookTokenOptions = {
  highContrast?: boolean;
};

const derived = new Map<string, WeakMap<LookColors, LookTokens>>();

export function lookTokens(
  colors: LookColors,
  look?: Look,
  options?: LookTokenOptions,
): LookTokens {
  const high =
    Boolean(options?.highContrast) || (!!look && lookChoice(look, 'contrast') === 'high');
  const fill = look ? lookChoice(look, 'button-fill') : 'ink';
  const key = `${high}:${fill}`;
  let cache = derived.get(key);
  if (!cache) derived.set(key, (cache = new WeakMap()));
  let tokens = cache.get(colors);
  if (!tokens) cache.set(colors, (tokens = deriveTokens(colors, high, fill)));
  return tokens;
}

const ALL_SURFACE_STATES = ['rest', 'quiet', 'hover', 'selected', 'press'] as const;

function whiteOverlayOn(hex6: string, opacity: number): string {
  return hex6.replace(/[0-9a-f]{2}/gi, (segment) => {
    const channel = Number.parseInt(segment, 16);
    return Math.round(channel + (255 - channel) * opacity)
      .toString(16)
      .padStart(2, '0');
  });
}

// High-contrast mode multiplies state overlays by 1.7x; mid-luminance dark backgrounds such as
// Blueprint navy cannot physically reach 7:1 on raised+press against even pure white unless
// deepened minimally toward the background pole.
function ensureHighContrastHeadroom(content: string, ink: string, dark: boolean): string {
  const pole = dark ? '#ffffff' : '#000000';
  const bgPole = dark ? '#000000' : '#ffffff';
  const hasHeadroom = (bg: string): boolean => {
    const raised = dark ? whiteOverlayOn(bg, 0.045) : mix(bg, ink, 0.06);
    const worstSrgb = compositeSurfaceState(raised, pole, 'press', dark, true);
    const worstOklab = layeredColor(raised, pole, 'press', dark, true);
    return contrast(pole, worstSrgb) >= 7.45 && contrast(pole, worstOklab) >= 7.45;
  };
  if (hasHeadroom(content)) return content;
  let [low, high] = [0, 1];
  for (let i = 0; i < 20; i++) {
    const mid = (low + high) / 2;
    if (hasHeadroom(mix(content, bgPole, mid))) high = mid;
    else low = mid;
  }
  return mix(content, bgPole, high);
}

function deriveTokens(colors: LookColors, high: boolean, fill: ButtonFill): LookTokens {
  const { background: pickedContent, foreground: pickedText, primary: accent } = colors;
  const dark = darkBackground(pickedContent);
  const minimum = high ? 7 : 4.5;
  const content = high
    ? ensureHighContrastHeadroom(pickedContent, pickedText, dark)
    : pickedContent;

  const surface = dark
    ? whiteOverlayOn(content, high ? 0.025 : 0.055)
    : mix(content, pickedText, high ? 0.03 : 0.04);
  const sidebar = colors.card ?? (dark ? mix(content, '#000000', 0.3) : surface);
  const raised = dark
    ? whiteOverlayOn(content, high ? 0.045 : 0.08)
    : mix(content, pickedText, high ? 0.06 : 0.08);
  const pressed = dark
    ? whiteOverlayOn(content, high ? 0.08 : 0.12)
    : mix(content, pickedText, high ? 0.1 : 0.14);

  // Mixed-polarity custom sidebars (e.g. dark sidebar on Paper light) resolve their own chrome
  // foregrounds instead of poisoning panel-wide text contrast.
  const sidebarDark = darkBackground(sidebar);
  const samePolaritySidebar = sidebarDark === dark && contrast(pickedText, sidebar) >= minimum;
  const panelStaticSurfaces = [
    content,
    ...(content !== pickedContent ? [pickedContent] : []),
    surface,
    raised,
    ...(samePolaritySidebar ? [sidebar] : []),
  ];

  const expandPanelInteractive = (ink: string): string[] => [
    ...panelStaticSurfaces.flatMap((bg) =>
      ALL_SURFACE_STATES.map((state) => compositeSurfaceState(bg, ink, state, dark, high)),
    ),
    ...[surface, raised].flatMap((bg) => [
      layeredColor(bg, ink, 'hover', dark, high),
      layeredColor(bg, ink, 'press', dark, high),
    ]),
  ];

  // Iterate until fixed point when high-contrast lifts `text`, since state overlays blend `text`.
  let text = pickedText;
  if (high) {
    for (let pass = 0; pass < 4; pass++) {
      const next = readableAcross(text, expandPanelInteractive(text), minimum);
      if (next === text) break;
      text = next;
    }
  }

  const panelInteractive = expandPanelInteractive(text);
  const pickedMuted = colors['muted-foreground'];
  // Static muted ink must read >= minimum on static surfaces; hover/active raises muted labels to secondary/text.
  const muted =
    pickedMuted && !high
      ? pickedMuted
      : readableAcross(
          pickedMuted ?? mix(text, content, dark ? 0.38 : 0.42),
          panelStaticSurfaces,
          minimum,
        );
  const secondary = readableAcross(mix(text, muted, 0.5), panelInteractive, minimum);
  const accentText = readableAcross(accent, panelStaticSurfaces, minimum);

  let sidebarText: string;
  let sidebarSecondary: string;
  let sidebarMuted: string;
  let sidebarAccentText: string;
  if (
    samePolaritySidebar &&
    contrast(text, sidebar) >= minimum &&
    contrast(muted, sidebar) >= minimum &&
    contrast(accentText, sidebar) >= minimum
  ) {
    sidebarText = text;
    sidebarSecondary = secondary;
    sidebarMuted = muted;
    sidebarAccentText = accentText;
  } else {
    const baseSidebarInk = sidebarDark ? '#f2f2f2' : '#141414';
    const sidebarStates = (ink: string) =>
      ALL_SURFACE_STATES.map((state) =>
        compositeSurfaceState(sidebar, ink, state, sidebarDark, high),
      );
    let resolvedSidebarText = baseSidebarInk;
    for (let pass = 0; pass < 4; pass++) {
      const next = readableAcross(
        resolvedSidebarText,
        sidebarStates(resolvedSidebarText),
        Math.max(minimum, 7),
      );
      if (next === resolvedSidebarText) break;
      resolvedSidebarText = next;
    }
    sidebarText = resolvedSidebarText;
    sidebarMuted = readableAcross(
      mix(sidebarText, sidebar, sidebarDark ? 0.38 : 0.42),
      [sidebar],
      minimum,
    );
    sidebarSecondary = readableAcross(
      mix(sidebarText, sidebarMuted, 0.5),
      sidebarStates(sidebarText),
      minimum,
    );
    sidebarAccentText = readableAcross(accent, [sidebar], minimum);
  }

  const border =
    colors.border && high
      ? readableAcross(
          colors.border,
          content === pickedContent ? [content] : [content, pickedContent],
          Math.max(
            contrast(mix(content, text, 0.55), content),
            contrast(mix(pickedContent, pickedText, 0.55), pickedContent),
          ),
        )
      : colors.border;

  return {
    background: content,
    sidebar,
    surface,
    raised,
    line: border ?? `${text}${high ? '8c' : dark ? '1c' : '17'}`,
    lineSoft: border
      ? mix(content, border, high ? 0.85 : 0.6)
      : `${text}${high ? '4d' : dark ? '12' : '0f'}`,
    pressed,
    text,
    secondary,
    muted,
    sidebarText,
    sidebarSecondary,
    sidebarMuted,
    sidebarAccentText,
    accent,
    accentHover: lighten(accent, dark ? 0.08 : -0.07),
    accentText,
    onAccent: contrast('#ffffff', accent) >= contrast('#111111', accent) ? '#ffffff' : '#111111',
    ...actionTokens(fill === 'accent' ? accent : text, content, dark),
    brand: accent,
    highlight: dark ? '#ffffff18' : mix(content, '#ffffff', 0.6),
  };
}

function actionTokens(fill: string, content: string, dark: boolean) {
  const onAction = [content, '#ffffff', '#111111'].reduce((best, color) =>
    contrast(color, fill) > contrast(best, fill) ? color : best,
  );
  let actionHover = mix(fill, content, 0.16);
  if (contrast(onAction, actionHover) < 4.5) {
    const away =
      contrast(onAction, '#000000') >= contrast(onAction, '#ffffff') ? '#000000' : '#ffffff';
    actionHover = readable(mix(fill, away, 0.16), onAction, 4.5);
  }
  const actionPress = actionPressColorOf(actionHover, onAction, dark, 4.5);
  return { action: fill, actionHover, actionPress, onAction };
}

export type SideMarkPalette = {
  tint: string;
  activeTint: string;
  underline: string;
  activeUnderline: string;
};

export function sideMarkPalette(
  colors: Pick<LookColors, 'background' | 'foreground' | 'primary'>,
  look?: Look | null,
): SideMarkPalette {
  const { background, foreground: text, primary: accent } = colors;
  const dark = darkBackground(background);
  const high = !!look && lookChoice(look, 'contrast') === 'high';
  const minimum = high ? 7 : 4.5;
  const [, aa, ab] = toOklab(accent);
  const [, ba, bb] = toOklab(background);
  const accentChroma = Math.hypot(aa, ab);
  const bgChroma = Math.hypot(ba, bb);

  if (accentChroma < 0.015 && bgChroma < 0.015) {
    const tint = `${text}${high ? '1f' : dark ? '14' : '0f'}`;
    const activeTint = `${text}${high ? '30' : dark ? '24' : '1a'}`;
    const stroke = readable(text, compositeOver(activeTint, background), minimum);
    return {
      tint,
      activeTint,
      underline: `${stroke}${high ? 'e0' : 'a8'}`,
      activeUnderline: stroke,
    };
  }

  const warmYellowAccent = ab > 0.07 && aa > -0.04 && aa < 0.14;
  if (warmYellowAccent) {
    const wash = dark ? '#115e59' : '#99f6e4';
    const tint = `${wash}${high ? (dark ? '38' : '52') : dark ? '29' : '42'}`;
    const activeTint = `${wash}${high ? (dark ? '52' : '7a') : dark ? '40' : '66'}`;
    const stroke = readable(
      dark ? '#2dd4bf' : '#0f766e',
      compositeOver(activeTint, background),
      minimum,
    );
    return {
      tint,
      activeTint,
      underline: `${stroke}${high ? 'e6' : dark ? 'bf' : 'b8'}`,
      activeUnderline: stroke,
    };
  }

  const wash = dark ? '#71300b' : '#fef08a';
  const tint = `${wash}${high ? (dark ? '38' : '5c') : dark ? '29' : '4d'}`;
  const activeTint = `${wash}${high ? (dark ? '52' : '8c') : dark ? '40' : '7a'}`;
  const stroke = readable(
    dark ? '#fbbf24' : '#b45309',
    compositeOver(activeTint, background),
    minimum,
  );
  return {
    tint,
    activeTint,
    underline: `${stroke}${high ? 'e6' : dark ? 'bf' : 'b8'}`,
    activeUnderline: stroke,
  };
}
