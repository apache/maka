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

// The desktop window's look (Settings › General › Theme): the colors a person
// picks for each appearance, the font and the shape (corners, lines, shadow,
// letter spacing), kept in the shape of an NSH theme file (`cssVars`, shadcn's
// and tweakcn's names, lengths in points) so it can later be exported as one.
// The colors picked are used as they are; the ones derived from them (steps of
// the surfaces, the accent as text and the text on the accent) are made to
// stay readable.
import { paletteTokens, parseHex, toHex, type PaletteRecipe } from './colorPalette.ts';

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

/** The colors picked for one appearance; the last three are derived while left out. */
export type LookColors = {
  background: string;
  foreground: string;
  primary: string;
  card?: string;
  border?: string;
  'muted-foreground'?: string;
  /** The shadow's color in this appearance, black while left out. */
  'shadow-color'?: string;
};
export type LookColor = Exclude<keyof LookColors, 'shadow-color'>;
export const pickedColors: LookColor[] = ['background', 'foreground', 'primary'];
export const derivedColors: LookColor[] = ['card', 'border', 'muted-foreground'];

/** The shape a look gives the window; each left out is the default's (`defaultShape`). */
export type LookShape = {
  /** A control's corner radius; the window's other corners scale with it. */
  radius?: number;
  /** The width of the line around a control, a field or a card. */
  'border-width'?: number;
  /** Space added between the letters of a conversation's text. */
  'letter-spacing'?: number;
  'shadow-x'?: number;
  'shadow-y'?: number;
  'shadow-blur'?: number;
  'shadow-spread'?: number;
  /** 0: no shadow. */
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
/** The range of each shape value a look may hold. */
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
/** A look's value of `key`, the default's where it has none. */
export const shapeValue = (look: Look, key: ShapeKey) =>
  look.cssVars.theme[key] ?? defaultShape[key];

/** How a look sets what rests on the panel apart when it has no shadow of its own: `lifted`
 * draws the window's own elevation, `flat` its lines alone. */
export type Depth = 'flat' | 'lifted';
export const depths: Depth[] = ['flat', 'lifted'];
/** What a look draws pressed things as (buttons, chips, pickers, fields): pills, or rectangles
 * with its corner radius. */
export type ControlShape = 'pill' | 'rounded';
export const controlShapes: ControlShape[] = ['pill', 'rounded'];
/** How strongly a look draws its lines, state layers and secondary text. */
export type Contrast = 'standard' | 'high';
export const contrasts: Contrast[] = ['standard', 'high'];
/** What a look fills its main buttons with (send, confirm): its ink, or its accent. */
export type ButtonFill = 'ink' | 'accent';
export const buttonFills: ButtonFill[] = ['ink', 'accent'];
/** The keys of a look's theme that name one of a few choices, with the choices and the app's
 * default. */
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
/** A look's choice for `key`, the app's default where it has none. */
export const lookChoice = <K extends ChoiceKey>(look: Look, key: K) =>
  (look.cssVars.theme[key] ?? choiceKeys[key][1]) as NonNullable<Choices[K]>;
const validChoice = (key: ChoiceKey, value: unknown) =>
  (choiceKeys[key][0] as readonly unknown[]).includes(value);

export type Look = {
  /** The preset it started from. */
  base: LookId;
  cssVars: {
    light: LookColors;
    dark: LookColors;
    theme: { 'font-sans'?: string | null } & Choices & LookShape;
  };
};

/** How `look` (null for the default look) raises what rests on the panel: with its own shadow,
 * with the window's elevation, or not at all. */
export type Elevation = 'own' | Depth;
export const lookElevation = (look: Look | null): Elevation =>
  !look ? 'lifted' : shapeValue(look, 'shadow-opacity') > 0 ? 'own' : lookChoice(look, 'depth');

export type FontChoice = 'system' | 'serif' | 'mono' | 'geometric';
export const fontChoices: FontChoice[] = ['system', 'serif', 'mono', 'geometric'];
/** Windows desktop default sans stack when a look omits `font-sans` (preserves CJK optical balance). */
export const WINDOWS_DEFAULT_SANS_FONT = '"Noto Sans SC", "Microsoft YaHei", sans-serif';
/**
 * Resolves the effective sans-serif font stack for `look` on the given platform.
 * Preserves the omitted `font-sans` = platform default contract: non-Windows platforms
 * and terminal surfaces stay `undefined` (native system font / `setTheme(null)`), while
 * Windows graphical surfaces use `WINDOWS_DEFAULT_SANS_FONT` unless the look explicitly
 * sets `'font-sans': null` (native system font) or a custom family.
 */
export const resolveSansFont = (
  look: Look | null,
  os: string,
  idiom: string,
): string | undefined => {
  const font = look?.cssVars.theme['font-sans'];
  if (font === null) return undefined;
  return font ?? (os === 'windows' && idiom !== 'terminal' ? WINDOWS_DEFAULT_SANS_FONT : undefined);
};
// Lists as CSS writes them: each platform draws with the first family it has.
export const fontFamilies: Record<Exclude<FontChoice, 'system'>, string> = {
  serif: 'Georgia, "Songti SC", "Noto Serif CJK SC", serif',
  mono: 'Menlo, Consolas, "PingFang SC", monospace',
  geometric: 'Futura, "Century Gothic", "PingFang SC", sans-serif',
};
/** The choice a font family is, or null for one typed by name. */
export const fontChoice = (family: string | null | undefined): FontChoice | null =>
  family === undefined || family === null
    ? 'system'
    : ((Object.entries(fontFamilies).find(([, value]) => value === family)?.[0] as FontChoice) ??
      null);

const look = (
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
/** The hard shadow the editor offers as a starting point. */
export const hardShadow = {
  'shadow-x': 4,
  'shadow-y': 4,
  'shadow-opacity': 1,
} satisfies LookShape;

/** Runtime surface and muted-ink tokens for the built-in default appearance, shared by `ui.tsx`
 * and verified alongside derived `presetLooks.default` tokens in `look.test.mjs`. */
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

/** Each preset's look; the default is the window's own colors, which `defaultLook` names. */
export const presetLooks: Record<LookId, Look> = {
  default: look(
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
  mono: look(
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
  paper: look(
    'paper',
    { background: '#f6f1e5', foreground: '#23201c', primary: '#b5392a', border: '#d9d0bc' },
    { background: '#1d1b18', foreground: '#e9e2d2', primary: '#d4574a', border: '#3a362f' },
    'serif',
    { radius: 2, 'letter-spacing': 0.5, depth: 'flat', 'control-shape': 'rounded' },
  ),
  morandi: look(
    'morandi',
    { background: '#f1efec', foreground: '#3f3d3b', primary: '#7d8f8a', border: '#ddd9d4' },
    { background: '#2b2a2c', foreground: '#e4e0dc', primary: '#a9bab5', border: '#454347' },
    undefined,
    { radius: 12 },
  ),
  terminal: look(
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
  blueprint: look(
    'blueprint',
    { background: '#f7fafd', foreground: '#123a6b', primary: '#1f5fa8', border: '#9db7d6' },
    { background: '#123a6b', foreground: '#eaf2fb', primary: '#9fd3ff', border: '#5c86b8' },
    'mono',
    { radius: 2, 'letter-spacing': 0.5, depth: 'flat', 'control-shape': 'rounded' },
  ),
  bauhaus: look(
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
  brutalist: look(
    'brutalist',
    {
      background: '#fff8e7',
      foreground: '#000000',
      primary: '#ffd60a',
      border: '#000000',
      'shadow-color': '#000000',
    },
    // On a dark background a light shadow reads as a glow: the lines are a light gray and
    // the shadow a dark one, only a little lighter than the background.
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
  // Text and secondary text at 7:1 or more, lines and state layers drawn strongly.
  contrast: look(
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
const sameColors = (a: LookColors, b: LookColors) => colorKeys.every((key) => a[key] === b[key]);
const outlineKeys = shapeKeys.filter((key) => !key.startsWith('shadow-'));
/** Whether two looks draw alike: the same colors, font, corners, lines, shadow and elevation, from
 * whichever preset. Shadows compare as drawn, so one at no opacity is none. */
export const sameAppearance = (a: Look, b: Look) =>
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
/** Whether two looks, or the absence of one, are the same. */
export const sameLook = (a: Look | null, b: Look | null) =>
  a === b || (!!a && !!b && a.base === b.base && sameAppearance(a, b));
/** Whether a look is its preset unchanged. */
export const unchanged = (value: Look) => sameAppearance(value, presetLooks[value.base]);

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
/** The shape values among `theme` that are numbers in their range. */
const readShape = (theme: Record<string, unknown> | undefined): LookShape =>
  Object.fromEntries(
    shapeKeys.flatMap((key) => {
      const value = theme?.[key];
      const [min, max] = shapeLimits[key];
      return typeof value === 'number' && value >= min && value <= max ? [[key, value]] : [];
    }),
  );
/** A saved look, or null when it is not one. */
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
  // A look saved before a choice was kept has its preset's.
  const choices = Object.fromEntries(
    (Object.keys(choiceKeys) as ChoiceKey[]).flatMap((key) => {
      const value = validChoice(key, saved.cssVars.theme?.[key])
        ? saved.cssVars.theme[key]
        : presetLooks[saved.base].cssVars.theme[key];
      return value === undefined ? [] : [[key, value]];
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

/** What a theme block, written by Maka in a reply or pasted, describes: its preset with the
 * block's values over it, the values that are not valid left out and counted. */
export type ThemeBlock = { look: Look; name: string | null; ignored: number };
const blockName = 40;
const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

const DEFAULT_SANS_BLOCK_VALUE = 'default';

/** Reads a block with a known preset and a cssVars object. */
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
  const colors = (base: LookColors, fields: Record<string, unknown> = {}): LookColors => {
    const overrides: Partial<Record<keyof LookColors, string | null>> = {};
    for (const [name, color] of Object.entries(fields)) {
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
    // A choice reset to the app's default keeps it, since a look without the key takes its preset's.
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

/** A block that copies the look, including optional values cleared from its preset. */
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

/** Whether a color picked in `look` reads below its minimum against the background, in either
 * appearance: what the editor warns of. */
export const hardToRead = (look: Look) =>
  (['light', 'dark'] as const).some((mode) => {
    const colors = look.cssVars[mode];
    return Object.entries(minimumContrast).some(([key, minimum]) => {
      const color = colors[key as LookColor];
      return color !== undefined && contrast(color, colors.background) < minimum!;
    });
  });

/** A corner of radius `n` at the default radius (8), as a look of radius `r` draws it: every
 * corner scales alike, a panel's no rounder than 24. */
export const scaledRadius = (n: number, r: number) =>
  Math.min(Math.round((n * r) / defaultShape.radius), Math.max(n, 24));
/** The radius of anything pressed: buttons, chips, pickers and fields are pills. */
export const PILL = 999;
/** A corner of radius `n` in the default look as `look` draws it: a pill is the look's own
 * radius where it draws controls as rectangles. */
export const lookRadius = (look: Look, n: number) => {
  const r = shapeValue(look, 'radius');
  if (n >= PILL) return lookChoice(look, 'control-shape') === 'rounded' ? r : PILL;
  return scaledRadius(n, r);
};
/** Concentric outer well radius wrapping controls of `controlRadius` with `padding: inset`.
 * Preserves `PILL` for pill looks, keeps `0` square for sharp looks, and adds `inset` for
 * rounded-rectangle looks so `r_outer - r_inner === inset`. */
export const controlWellRadius = (controlRadius: number, inset = 2) =>
  controlRadius >= PILL ? PILL : controlRadius === 0 ? 0 : controlRadius + inset;

/** The look's shadow in one appearance as CSS, its offsets and blur times `scale`; null for none. */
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

/** The look a palette of the earlier Settings made, with the colors it showed. */
export function lookFromRecipe(recipe: PaletteRecipe): Look {
  const colors = (dark: boolean): LookColors => {
    const tokens = paletteTokens(recipe, dark);
    // The dark window's content sits on `surface` and its sidebar on `background`.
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

type Lab = [number, number, number];
const lab = (color: string): Lab => {
  const [L, C, h] = parseHex(color) ?? [0, 0, 0];
  return [L, C * Math.cos((h * Math.PI) / 180), C * Math.sin((h * Math.PI) / 180)];
};
const fromLab = ([L, a, b]: Lab) =>
  toHex([
    Math.min(1, Math.max(0, L)),
    Math.hypot(a, b),
    ((Math.atan2(b, a) * 180) / Math.PI + 360) % 360,
  ]);
/** `from` moved toward `to` by `t` in OKLab. */
export const mix = (from: string, to: string, t: number) => {
  const [a, b] = [lab(from), lab(to)];
  return fromLab([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]);
};
const lighten = (color: string, by: number) => {
  const [L, a, b] = lab(color);
  return fromLab([L + by, a, b]);
};

const luminance = (color: string) => {
  const n = Number.parseInt(color.slice(1, 7), 16);
  const channel = (v: number) => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return (
    0.2126 * channel((n >> 16) & 255) + 0.7152 * channel((n >> 8) & 255) + 0.0722 * channel(n & 255)
  );
};
/** WCAG's contrast ratio of two `#rrggbb` colors, 1 to 21. */
export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x! + 0.05) / (y! + 0.05);
}
/** Whether text in the window reads as on a dark background. */
export const darkBackground = (color: string) => lab(color)[0] < 0.6;

/** `color` lightened or darkened as little as it takes to reach `ratio` against `against`. */
export function readable(color: string, against: string, ratio: number): string {
  if (contrast(color, against) >= ratio) return color;
  // Toward the pole farther from `against`: white or black reaches 4.58:1 on any color.
  const target =
    contrast('#ffffff', against) >= contrast('#000000', against) ? '#ffffff' : '#000000';
  let [low, high] = [0, 1];
  for (let i = 0; i < 16; i++) {
    const middle = (low + high) / 2;
    if (contrast(mix(color, target, middle), against) >= ratio) high = middle;
    else low = middle;
  }
  return mix(color, target, high);
}

/** The readable minimum of each picked text color against the background. The accent has
 * none: text in it (`accentText`) and on it (`onAccent`) is made readable from it. */
export const minimumContrast: Partial<Record<LookColor, number>> = {
  foreground: 4.5,
  'muted-foreground': 4.5,
};

/** The window's colors a look sets, made from what was picked for one appearance. */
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
  accent: string;
  accentHover: string;
  accentText: string;
  onAccent: string;
  action: string;
  actionHover: string;
  onAction: string;
  brand: string;
  highlight: string;
};

// A look's colors are never changed in place, so each set is derived once however many views
// read it: the window, the theme preview and the editor's rows during a drag.
const derived = new Map<string, WeakMap<LookColors, LookTokens>>();
export function lookTokens(colors: LookColors, look?: Look): LookTokens {
  const high = !!look && lookChoice(look, 'contrast') === 'high';
  const fill = look ? lookChoice(look, 'button-fill') : 'ink';
  const key = `${high}:${fill}`;
  let cache = derived.get(key);
  if (!cache) derived.set(key, (cache = new WeakMap()));
  let tokens = cache.get(colors);
  if (!tokens) cache.set(colors, (tokens = deriveTokens(colors, high, fill)));
  return tokens;
}
function deriveTokens(colors: LookColors, high: boolean, fill: ButtonFill): LookTokens {
  const { background: content, foreground: text, primary: accent } = colors;
  const dark = darkBackground(content);
  // High contrast holds secondary and accent text to 7:1, picked or derived, and a picked border to
  // at least the strength of the line it derives (the ink at 55%).
  const minimum = high ? 7 : 4.5;
  const pickedMuted = colors['muted-foreground'];
  const muted =
    pickedMuted && !high
      ? pickedMuted
      : readable(pickedMuted ?? mix(text, content, dark ? 0.38 : 0.42), content, minimum);
  const border =
    colors.border && high
      ? readable(colors.border, content, contrast(mix(content, text, 0.55), content))
      : colors.border;
  // A picked border may be as strong as the text; the fills a step up keep to the derived tone.
  const whiteOverlay = (opacity: number) =>
    content.replace(/[0-9a-f]{2}/gi, (hex) => {
      const channel = Number.parseInt(hex, 16);
      return Math.round(channel + (255 - channel) * opacity)
        .toString(16)
        .padStart(2, '0');
    });
  const surface = dark ? whiteOverlay(0.055) : mix(content, text, 0.04);
  return {
    background: content,
    sidebar: colors.card ?? (dark ? mix(content, '#000000', 0.3) : surface),
    surface,
    raised: dark ? whiteOverlay(0.08) : mix(content, text, 0.08),
    // The ink at an opacity, as the default's lines are, unless a border was picked.
    line: border ?? `${text}${high ? '8c' : dark ? '1c' : '17'}`,
    lineSoft: border
      ? mix(content, border, high ? 0.85 : 0.6)
      : `${text}${high ? '4d' : dark ? '12' : '0f'}`,
    pressed: dark ? whiteOverlay(0.12) : mix(content, text, 0.14),
    text,
    secondary: mix(text, muted, 0.5),
    muted,
    accent,
    accentHover: lighten(accent, dark ? 0.08 : -0.07),
    accentText: readable(accent, content, minimum),
    onAccent: contrast('#ffffff', accent) >= contrast('#111111', accent) ? '#ffffff' : '#111111',
    // A look leads with its ink, as the default does, unless it fills its buttons with its accent.
    ...actionTokens(fill === 'accent' ? accent : text, content),
    brand: accent,
    // Light along a lifted surface's top edge: on a tinted background a tint of it, so the edge
    // reads as lit rather than as a white line.
    highlight: dark ? '#ffffff11' : mix(content, '#ffffff', 0.6),
  };
}

/** The action fill (the ink or the accent), its label and its hover fill, each pair at least 4.5:1.
 * The label is whichever of the background, white and near black reads best on the fill. The hover steps toward
 * the background, as the default's does, unless that would fade the label; then it steps away.
 * Keyboard focus never changes the fill: it draws `actionFocusStyle()`'s ring. */
function actionTokens(fill: string, content: string) {
  const onAction = [content, '#ffffff', '#111111'].reduce((best, color) =>
    contrast(color, fill) > contrast(best, fill) ? color : best,
  );
  let actionHover = mix(fill, content, 0.16);
  if (contrast(onAction, actionHover) < 4.5) {
    const away =
      contrast(onAction, '#000000') >= contrast(onAction, '#ffffff') ? '#000000' : '#ffffff';
    actionHover = readable(mix(fill, away, 0.16), onAction, 4.5);
  }
  return { action: fill, actionHover, onAction };
}

export type SideMarkPalette = {
  /** Soft inline wash behind an idle marked passage. */
  tint: string;
  /** Stronger inline wash behind an active (open/drafting) marked passage. */
  activeTint: string;
  /** Dashed underline color for an idle marked passage. */
  underline: string;
  /** Solid underline color for an active marked passage. */
  activeUnderline: string;
};

function compositeHex(rgbaHex: string, background: string): string {
  const fg = rgbaHex.slice(1);
  const bg = background.slice(1);
  const alpha = fg.length === 8 ? Number.parseInt(fg.slice(6, 8), 16) / 255 : 1;
  const blend = (offset: number) => {
    const f = Number.parseInt(fg.slice(offset, offset + 2), 16);
    const b = Number.parseInt(bg.slice(offset, offset + 2), 16);
    return Math.round(f * alpha + b * (1 - alpha))
      .toString(16)
      .padStart(2, '0');
  };
  return `#${blend(0)}${blend(2)}${blend(4)}`;
}

/**
 * Derives readable, theme-harmonious colors for inline side-question marks across all preset
 * and custom looks: uses luminous washes on light backgrounds and deep saturated washes on
 * dark backgrounds so text and links remain readable over the composited wash, stays monochrome
 * on monochrome looks, and shifts to cool teal when the look's link accent is warm yellow/amber.
 */
export function sideMarkPalette(
  colors: Pick<LookColors, 'background' | 'foreground' | 'primary'>,
  look?: Look | null,
): SideMarkPalette {
  const { background, foreground: text, primary: accent } = colors;
  const dark = darkBackground(background);
  const high = !!look && lookChoice(look, 'contrast') === 'high';
  const minimum = high ? 7 : 4.5;
  const [, aa, ab] = lab(accent);
  const [, ba, bb] = lab(background);
  const accentChroma = Math.hypot(aa, ab);
  const bgChroma = Math.hypot(ba, bb);

  if (accentChroma < 0.015 && bgChroma < 0.015) {
    const tint = `${text}${high ? '1f' : dark ? '14' : '0f'}`;
    const activeTint = `${text}${high ? '30' : dark ? '24' : '1a'}`;
    const stroke = readable(text, compositeHex(activeTint, background), minimum);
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
      compositeHex(activeTint, background),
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
    compositeHex(activeTint, background),
    minimum,
  );
  return {
    tint,
    activeTint,
    underline: `${stroke}${high ? 'e6' : dark ? 'bf' : 'b8'}`,
    activeUnderline: stroke,
  };
}
