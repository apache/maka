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
  lookRadius,
  presetLooks,
  resolveTheme,
  type ResolvedTheme,
  type SemanticPalette,
  type ThemeEnvironment,
} from '../tokens/index.ts';

/** Runtime contract version negotiated between UI roots and `@maka-agent/ui` consumers. */
export const UI_RUNTIME_CONTRACT_VERSION = 1 as const;

/**
 * Isolate-wide symbol storing a `WeakMap<contextFactory, Context>` so independently bundled
 * first-party and third-party plugins share the exact same NSH `Context` instance as the
 * active UI root while separate app instances / HMR get isolated reactive graphs.
 */
export const MAKA_UI_RUNTIME_CONTEXTS_KEY = Symbol.for('maka.ui.runtimeContexts');

/**
 * Isolate-wide symbol storing a `WeakMap<contextFactory, UiRuntimeContract>` for root-level
 * fallback lookup when a detached portal or overlay renders outside a nested provider subtree.
 */
export const MAKA_UI_FALLBACK_RUNTIMES_KEY = Symbol.for('maka.ui.fallbackRuntimes');

export interface UiRuntimeThemeColors {
  readonly background: string;
  readonly surface: string;
  readonly raised: string;
  readonly text: string;
  readonly secondary: string;
  readonly muted: string;
  readonly accent: string;
  readonly accentHover: string;
  readonly accentText: string;
  readonly onAccent: string;
  readonly action: string;
  readonly actionHover: string;
  readonly onAction: string;
  readonly brand: string;
  readonly warning: string;
  readonly danger: string;
  readonly line: string;
  readonly lineSoft: string;
  readonly pressed: string;
  readonly sidebar: string;
  readonly success: string;
  readonly added: string;
  readonly removed: string;
  readonly scrim: string;
  readonly shadow: string;
  readonly chrome: string;
  readonly panel: string;
  readonly sheet: string;
  readonly card: string;
  readonly cardRaised: string;
  readonly floating: string;
  readonly floatingRaised: string;
}

export interface UiRuntimeTheme {
  isDark(): boolean;
  readonly colors: UiRuntimeThemeColors;
  radius(n: number): number;
  lineWidth(): number;
  /** Reactive accessor returning the full `ResolvedTheme` snapshot from the host UI root. */
  resolved?(): ResolvedTheme;
}

export interface UiRuntimeToastOptions {
  readonly tone?: 'danger' | 'warning' | 'info';
  readonly title?: string;
  readonly message: string;
  readonly durationMs?: number;
}

export interface UiRuntimeIconProps {
  readonly size?: number;
  readonly color?: string | (() => string);
  readonly filled?: boolean;
}

export interface UiRuntimeOverlays<Element = unknown> {
  toast(input: UiRuntimeToastOptions): void;
  hasOpenModal?(insideDialog?: boolean): boolean;
  trackModalSurface?(): () => void;
  holdHoverSidebar?(): () => void;
  renderOverlay?(content: () => Element): Element;
}

export interface UiRuntimeSharedContext {
  readonly locale?: () => string;
  readonly isRtl?: () => boolean;
  readonly highContrast?: () => boolean;
  readonly reducedMotion?: () => boolean;
  readonly uiScale?: () => number;
  readonly isTouchIdiom?: () => boolean;
}

/**
 * Runtime UI contract provided by the active UI root via `UiContext.ui`.
 * Structurally compatible with `UiToolkit<Element>` in `@maka-agent/plugin-sdk`.
 */
export interface UiRuntimeContract<Element = unknown> {
  readonly contractVersion?: 1;
  readonly theme: UiRuntimeTheme;
  icon(name: string, props?: UiRuntimeIconProps): Element;
  toast(input: UiRuntimeToastOptions): void;
  readonly overlays?: UiRuntimeOverlays<Element>;
  readonly shared?: UiRuntimeSharedContext;
}

/**
 * Looks up or creates an isolate-shared context slot keyed by the runtime's `context` factory.
 * Separate bundles in the same NSH isolate pass the same `context` function and therefore share
 * one Provider; separate app instances or HMR passes create distinct factories and stay isolated.
 */
export function resolveSharedContextSlot<Factory extends object, Slot>(
  globalHost: Record<symbol, unknown>,
  key: symbol,
  factory: Factory,
  create: () => Slot,
): Slot {
  let map = globalHost[key] as WeakMap<Factory, Slot> | undefined;
  if (!map) {
    map = new WeakMap<Factory, Slot>();
    globalHost[key] = map;
  }
  let slot = map.get(factory);
  if (!slot) {
    slot = create();
    map.set(factory, slot);
  }
  return slot;
}

/**
 * Builds a complete, reactive `UiRuntimeTheme` adapter from any `() => ResolvedTheme` accessor.
 * Exposes both the full `resolved()` snapshot and the reactive `colors` / `isDark` / `radius` /
 * `lineWidth` surface expected by `UiContext.ui.theme`.
 */
export function createUiThemeAdapter(resolved: () => ResolvedTheme): UiRuntimeTheme {
  const palette = (): SemanticPalette => resolved().colors;
  const colors: UiRuntimeThemeColors = {
    get background() {
      return palette().background;
    },
    get surface() {
      return palette().surface;
    },
    get raised() {
      return palette().raised;
    },
    get text() {
      return palette().text;
    },
    get secondary() {
      return palette().secondary;
    },
    get muted() {
      return palette().muted;
    },
    get accent() {
      return palette().accent;
    },
    get accentHover() {
      return palette().accentHover;
    },
    get accentText() {
      return palette().accentText;
    },
    get onAccent() {
      return palette().onAccent;
    },
    get action() {
      return palette().action;
    },
    get actionHover() {
      return palette().actionHover;
    },
    get onAction() {
      return palette().onAction;
    },
    get brand() {
      return palette().brand;
    },
    get warning() {
      return palette().warning;
    },
    get danger() {
      return palette().danger;
    },
    get line() {
      return palette().line;
    },
    get lineSoft() {
      return palette().lineSoft;
    },
    get pressed() {
      return palette().pressed;
    },
    get sidebar() {
      return palette().sidebar;
    },
    get success() {
      return palette().success;
    },
    get added() {
      return palette().added;
    },
    get removed() {
      return palette().removed;
    },
    get scrim() {
      return palette().scrim;
    },
    get shadow() {
      return palette().shadow;
    },
    get chrome() {
      return resolved().surfaces.canvas.background;
    },
    get panel() {
      return resolved().surfaces.panel.background;
    },
    get sheet() {
      return resolved().surfaces.sheet.background;
    },
    get card() {
      return resolved().surfaces.group.background;
    },
    get cardRaised() {
      return resolved().surfaces.inline.background;
    },
    get floating() {
      return resolved().surfaces.floating.background;
    },
    get floatingRaised() {
      return resolved().surfaces.inline.background;
    },
  };

  return {
    isDark: () => resolved().dark,
    colors,
    radius: (n: number) => (resolved().terminal ? 0 : lookRadius(resolved().look, n)),
    lineWidth: () => resolved().geometry.lineWidth,
    resolved,
  };
}

/**
 * Resolves a full `ResolvedTheme` from any `UiRuntimeTheme`, supporting both modern UI roots
 * that expose `theme.resolved()` and legacy hosts that only provide `isDark/colors/radius/lineWidth`.
 */
export function resolveThemeFromUiTheme(
  theme: UiRuntimeTheme | null | undefined,
  environment?: Partial<ThemeEnvironment>,
  accessibility?: { highContrast?: boolean; reducedMotion?: boolean; uiScale?: number },
): ResolvedTheme {
  if (theme?.resolved) {
    return theme.resolved();
  }
  const dark = theme ? theme.isDark() : (environment?.systemColorScheme ?? 'light') === 'dark';
  const base = resolveTheme({
    look: presetLooks.default,
    environment: {
      systemColorScheme: dark ? 'dark' : 'light',
      colorSchemePreference: dark ? 'dark' : 'light',
      os: environment?.os ?? 'macos',
      idiom: environment?.idiom ?? 'desktop',
    },
    accessibility,
  });
  if (!theme) return base;
  const c = theme.colors;
  const mergedColors: SemanticPalette = {
    ...base.colors,
    background: c.background,
    surface: c.surface,
    raised: c.raised,
    text: c.text,
    secondary: c.secondary,
    muted: c.muted,
    accent: c.accent,
    accentHover: c.accentHover,
    accentText: c.accentText,
    onAccent: c.onAccent,
    action: c.action,
    actionHover: c.actionHover,
    onAction: c.onAction,
    brand: c.brand,
    warning: c.warning,
    danger: c.danger,
    line: c.line,
    lineSoft: c.lineSoft,
    pressed: c.pressed,
    sidebar: c.sidebar,
    success: c.success,
    added: c.added,
    removed: c.removed,
    scrim: c.scrim,
    shadow: c.shadow,
  };
  return {
    ...base,
    dark,
    appearance: dark ? 'dark' : 'light',
    colors: mergedColors,
    geometry: {
      ...base.geometry,
      lineWidth: theme.lineWidth(),
    },
  };
}
