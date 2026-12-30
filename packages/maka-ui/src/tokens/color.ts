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

export type PaletteRecipe = {
  hue: number;
  tint: number;
  accent: string;
};

export const presetRecipes: Record<
  'mist' | 'sage' | 'sand' | 'burgundy' | 'graphite',
  PaletteRecipe
> = {
  mist: { hue: 250, tint: 0.7, accent: '#4a6890' },
  sage: { hue: 165, tint: 0.6, accent: '#4f7a72' },
  sand: { hue: 70, tint: 0.6, accent: '#9a6a45' },
  burgundy: { hue: 45, tint: 0.5, accent: '#8a3446' },
  graphite: { hue: 250, tint: 0.15, accent: '#5b6573' },
};

export type PaletteTokens = {
  background: string;
  surface: string;
  raised: string;
  line: string;
  text: string;
  secondary: string;
  muted: string;
  accent: string;
  accentHover: string;
};

export type Oklch = [l: number, c: number, h: number];
export type Oklab = [l: number, a: number, b: number];

const toLinear = (v: number): number => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);

const fromLinear = (v: number): number =>
  v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;

export function parseHex(hex: string): Oklch | null {
  const match = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!match) return null;
  const n = Number.parseInt(match[1]!, 16);
  const [r, g, b] = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((v) => toLinear(v / 255));
  const l = Math.cbrt(0.4122214708 * r! + 0.5363325363 * g! + 0.0514459929 * b!);
  const m = Math.cbrt(0.2119034982 * r! + 0.6806995451 * g! + 0.1073969566 * b!);
  const s = Math.cbrt(0.0883024619 * r! + 0.2817188376 * g! + 0.6299787005 * b!);
  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return [L, Math.hypot(A, B), ((Math.atan2(B, A) * 180) / Math.PI + 360) % 360];
}

function linearRgb([L, C, h]: Oklch): [number, number, number] {
  const A = C * Math.cos((h * Math.PI) / 180);
  const B = C * Math.sin((h * Math.PI) / 180);
  const l = (L + 0.3963377774 * A + 0.2158037573 * B) ** 3;
  const m = (L - 0.1055613458 * A - 0.0638541728 * B) ** 3;
  const s = (L - 0.0894841775 * A - 1.291485548 * B) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

export function toHex([L, C, h]: Oklch): string {
  let chroma = C;
  let rgb = linearRgb([L, chroma, h]);
  while (chroma > 0 && rgb.some((v) => v < -1e-4 || v > 1 + 1e-4)) {
    chroma = Math.max(0, chroma - 0.002);
    rgb = linearRgb([L, chroma, h]);
  }
  return `#${rgb
    .map((v) =>
      Math.round(fromLinear(Math.min(1, Math.max(0, v))) * 255)
        .toString(16)
        .padStart(2, '0'),
    )
    .join('')}`;
}

const DARK_STEPS = {
  background: 0.2,
  surface: 0.235,
  raised: 0.272,
  line: 0.33,
  text: 0.96,
  secondary: 0.83,
  muted: 0.69,
};

const LIGHT_STEPS = {
  background: 0.99,
  surface: 0.968,
  raised: 0.94,
  line: 0.895,
  text: 0.22,
  secondary: 0.4,
  muted: 0.51,
};

export function paletteTokens(recipe: PaletteRecipe, dark: boolean): PaletteTokens {
  const steps = dark ? DARK_STEPS : LIGHT_STEPS;
  const tint = Math.min(1, Math.max(0, recipe.tint));
  const gray = (l: number, text: boolean) =>
    toHex([l, tint * (text ? 0.008 : dark ? 0.022 : 0.014), recipe.hue]);
  const [, accentChroma, accentHue] = parseHex(recipe.accent) ?? [0, 0, recipe.hue];
  const accent = (l: number, ceiling: number) =>
    toHex([l, Math.min(accentChroma, ceiling), accentHue]);
  return {
    background: gray(steps.background, false),
    surface: gray(steps.surface, false),
    raised: gray(steps.raised, false),
    line: gray(steps.line, false),
    text: gray(steps.text, true),
    secondary: gray(steps.secondary, true),
    muted: gray(steps.muted, true),
    accent: dark ? accent(0.75, 0.09) : accent(0.5, 0.13),
    accentHover: dark ? accent(0.83, 0.07) : accent(0.43, 0.13),
  };
}

export function toOklab(color: string): Oklab {
  const [L, C, h] = parseHex(color) ?? [0, 0, 0];
  return [L, C * Math.cos((h * Math.PI) / 180), C * Math.sin((h * Math.PI) / 180)];
}

export function fromOklab([L, a, b]: Oklab): string {
  return toHex([
    Math.min(1, Math.max(0, L)),
    Math.hypot(a, b),
    ((Math.atan2(b, a) * 180) / Math.PI + 360) % 360,
  ]);
}

export const mix = (from: string, to: string, t: number): string => {
  const [a, b] = [toOklab(from), toOklab(to)];
  return fromOklab([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]);
};

export const lighten = (color: string, by: number): string => {
  const [L, a, b] = toOklab(color);
  return fromOklab([L + by, a, b]);
};

export const alphaHex = (alpha: number): string =>
  Math.round(Math.min(1, Math.max(0, alpha)) * 255)
    .toString(16)
    .padStart(2, '0');

export const withAlpha = (hex6: string, alpha: number): string =>
  `${hex6.slice(0, 7)}${alphaHex(alpha)}`;

export function parseRgbaHex(hex: string): [r: number, g: number, b: number, a: number] {
  const raw = hex.trim().replace(/^#/, '');
  if (!/^[0-9a-f]{6}([0-9a-f]{2})?$/i.test(raw)) {
    throw new RangeError(`Expected #rrggbb or #rrggbbaa hex color, got "${hex}"`);
  }
  const r = Number.parseInt(raw.slice(0, 2), 16);
  const g = Number.parseInt(raw.slice(2, 4), 16);
  const b = Number.parseInt(raw.slice(4, 6), 16);
  const a = raw.length === 8 ? Number.parseInt(raw.slice(6, 8), 16) / 255 : 1;
  return [r, g, b, a];
}

/**
 * Gamma-encoded sRGB source-over compositing over an opaque #rrggbb backdrop (matches browser,
 * CoreGraphics, and GPUI default blending rather than linear-light Porter-Duff; background alpha
 * is ignored and each stacked layer quantizes to 8-bit channels).
 */
export function compositeOver(foregroundHex: string, backgroundHex: string): string {
  const [fr, fg, fb, fa] = parseRgbaHex(foregroundHex);
  const [br, bg, bb] = parseRgbaHex(backgroundHex);
  const blend = (f: number, b: number) =>
    Math.round(f * fa + b * (1 - fa))
      .toString(16)
      .padStart(2, '0');
  return `#${blend(fr, br)}${blend(fg, bg)}${blend(fb, bb)}`;
}

export function compositeStack(layers: readonly string[], backdropHex: string): string {
  let current = backdropHex;
  for (const layer of layers) {
    current = compositeOver(layer, current);
  }
  return current;
}

export function relativeLuminance(color: string): number {
  const [r, g, b] = parseRgbaHex(color);
  return 0.2126 * toLinear(r / 255) + 0.7152 * toLinear(g / 255) + 0.0722 * toLinear(b / 255);
}

/** WCAG 2.1 contrast ratio in [1, 21]; translucent foregrounds composite over `against`. */
export function contrast(foreground: string, against: string): number {
  const trimmedBg = against.trim();
  const opaqueBg =
    trimmedBg.replace(/^#/, '').length === 8
      ? `#${trimmedBg.replace(/^#/, '').slice(0, 6)}`
      : trimmedBg;
  const trimmedFg = foreground.trim();
  const opaqueFg =
    trimmedFg.replace(/^#/, '').length === 8 ? compositeOver(trimmedFg, opaqueBg) : trimmedFg;
  const [x, y] = [relativeLuminance(opaqueFg), relativeLuminance(opaqueBg)].sort((p, q) => q - p);
  return (x! + 0.05) / (y! + 0.05);
}

export const darkBackground = (color: string): boolean => toOklab(color)[0] < 0.6;

export function readable(color: string, against: string, ratio: number): string {
  if (contrast(color, against) >= ratio) return color;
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

/** Minimal OKLab shift toward the higher-contrast pole meeting `ratio` on every surface. */
export function readableAcross(color: string, surfaces: readonly string[], ratio: number): string {
  if (surfaces.length === 0) return color;
  if (surfaces.every((surface) => contrast(color, surface) >= ratio)) return color;
  const whiteMin = Math.min(...surfaces.map((surface) => contrast('#ffffff', surface)));
  const blackMin = Math.min(...surfaces.map((surface) => contrast('#000000', surface)));
  const target = whiteMin >= blackMin ? '#ffffff' : '#000000';
  let [low, high] = [0, 1];
  for (let i = 0; i < 20; i++) {
    const middle = (low + high) / 2;
    const candidate = mix(color, target, middle);
    if (surfaces.every((surface) => contrast(candidate, surface) >= ratio)) high = middle;
    else low = middle;
  }
  return mix(color, target, high);
}

export const STATE_OVERLAY_ALPHAS = {
  quiet: { light: 0.042, dark: 0.048 },
  hover: { light: 0.06, dark: 0.075 },
  selected: { light: 0.075, dark: 0.09 },
  press: { light: 0.09, dark: 0.11 },
} as const;

export type StateOverlay = keyof typeof STATE_OVERLAY_ALPHAS;

export const HIGH_CONTRAST_STATE_MULTIPLIER = 1.7;

export const stateOverlayAlpha = (
  state: StateOverlay,
  dark: boolean,
  highContrast: boolean,
): number =>
  STATE_OVERLAY_ALPHAS[state][dark ? 'dark' : 'light'] *
  (highContrast ? HIGH_CONTRAST_STATE_MULTIPLIER : 1);

export const stateOverlayColor = (
  inkColor: string,
  state: StateOverlay,
  dark: boolean,
  highContrast: boolean,
): string => withAlpha(inkColor, stateOverlayAlpha(state, dark, highContrast));

export const compositeSurfaceState = (
  surfaceHex: string,
  inkColor: string,
  state: StateOverlay | 'rest',
  dark: boolean,
  highContrast: boolean,
): string =>
  state === 'rest'
    ? surfaceHex
    : compositeOver(stateOverlayColor(inkColor, state, dark, highContrast), surfaceHex);

/** OKLab state-layer blend for controls that own a solid fill (`ui.tsx` `layered()`). */
export const layeredColor = (
  fill: string,
  inkColor: string,
  state: StateOverlay | 'rest',
  dark: boolean,
  highContrast: boolean,
): string =>
  state === 'rest' ? fill : mix(fill, inkColor, stateOverlayAlpha(state, dark, highContrast));

/** Pressed fill for an action button: steps from `actionHover` while holding `minContrast` against `onAction`. */
export function actionPressColorOf(
  actionHover: string,
  onAction: string,
  dark: boolean,
  minContrast = 4.5,
): string {
  const step = dark ? 0.14 : 0.12;
  const candidate = mix(actionHover, onAction, step);
  if (contrast(onAction, candidate) >= minContrast) return candidate;
  const away =
    contrast(onAction, '#000000') >= contrast(onAction, '#ffffff') ? '#000000' : '#ffffff';
  return readable(mix(actionHover, away, step), onAction, minContrast);
}

/** Accent label color guaranteed readable across a filled button's rest, hover, and OKLab pressed fills. */
export function resolveFilledAccentText(
  accentText: string,
  fill: string,
  inkColor: string,
  dark: boolean,
  highContrast: boolean,
  minContrast = highContrast ? 7 : 4.5,
): string {
  const states = [
    fill,
    layeredColor(fill, inkColor, 'hover', dark, highContrast),
    layeredColor(fill, inkColor, 'press', dark, highContrast),
  ];
  return readableAcross(accentText, states, minContrast);
}
