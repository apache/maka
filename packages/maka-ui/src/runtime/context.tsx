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
  colorScheme,
  context,
  locale,
  localeSettings,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  type Context,
  type JSX,
} from 'nsh';
import { type ResolvedTheme } from '../tokens/index.ts';
import {
  createRuntimeRegistry,
  createStandaloneThemeReader,
  createUiThemeAdapter,
  resolveStandaloneIsRtl,
  MAKA_UI_FALLBACK_RUNTIMES_KEY,
  MAKA_UI_RUNTIME_CONTEXTS_KEY,
  resolveSharedContextSlot,
  resolveThemeFromUiTheme,
  UI_RUNTIME_CONTRACT_VERSION,
  type RuntimeRegistry,
  type UiRuntimeContract,
  type UiRuntimeIconProps,
  type UiRuntimeOverlays,
  type UiRuntimeSharedContext,
} from './contract.ts';

type RuntimeContext = Context<UiRuntimeContract<JSX.Element> | null>;

function globalSymbols(): Record<symbol, unknown> {
  return globalThis as unknown as Record<symbol, unknown>;
}

/**
 * Returns the single isolate-shared NSH `Context` for the active `UiRuntimeContract`.
 * Keyed by NSH's `context` factory in a `WeakMap` so independently bundled plugins resolve
 * the UI root's provider without leaking across HMR or separate app instances.
 */
export function getSharedUiRuntimeContext(): RuntimeContext {
  return resolveSharedContextSlot(globalSymbols(), MAKA_UI_RUNTIME_CONTEXTS_KEY, context, () =>
    context<UiRuntimeContract<JSX.Element> | null>(null),
  );
}

function getFallbackRegistry(): RuntimeRegistry<UiRuntimeContract<JSX.Element>> {
  return resolveSharedContextSlot(globalSymbols(), MAKA_UI_FALLBACK_RUNTIMES_KEY, context, () =>
    createRuntimeRegistry<UiRuntimeContract<JSX.Element>>(),
  );
}

/**
 * Registers the active UI root's runtime contract on the isolate fallback stack for detached
 * portals/overlays rendered outside a nested `MakaUiProvider`. Returns an idempotent disposer
 * that removes only this registration (safe under out-of-order multi-root unmounts).
 */
export function registerHostUiRuntime(runtime: UiRuntimeContract<JSX.Element>): () => void {
  return getFallbackRegistry().register(runtime);
}

const FALLBACK_GLYPHS: Readonly<Record<string, string>> = {
  check: '✓',
  close: '×',
  search: '⌕',
  chevronDown: '▾',
  down: '▾',
  back: '◂',
  right: '▸',
  info: 'ℹ',
  warning: '⚠',
  error: '!',
  danger: '!',
  loader: '◌',
  globe: '◉',
};

function renderFallbackIcon(name: string, props?: UiRuntimeIconProps): JSX.Element {
  const glyph = FALLBACK_GLYPHS[name] ?? '•';
  const size = props?.size ?? 14;
  const color = () => {
    const raw = props?.color;
    return typeof raw === 'function' ? raw() : raw;
  };
  return (
    <Text
      accessibilityElementsHidden
      style={{
        fontSize: size,
        lineHeight: size,
        ...(color() ? { color: color() } : {}),
      }}
    >
      {glyph}
    </Text>
  );
}

let cachedDefaultRuntime: UiRuntimeContract<JSX.Element> | null = null;

function createStandaloneFallbackRuntime(): UiRuntimeContract<JSX.Element> {
  if (cachedDefaultRuntime) return cachedDefaultRuntime;
  const resolved = createStandaloneThemeReader({
    colorScheme,
    reduceMotion,
    os: () => platform.os,
    idiom: () => platform.idiom,
  });
  const toast = () => {};
  const openModalCount = signal(0);
  const trackModalSurface = () => {
    let released = false;
    openModalCount.set(untracked(openModalCount) + 1);
    return () => {
      if (released) return;
      released = true;
      openModalCount.set(Math.max(0, untracked(openModalCount) - 1));
    };
  };
  cachedDefaultRuntime = {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon: renderFallbackIcon,
    toast,
    overlays: {
      toast,
      dismissToast: () => {},
      hasOpenModal: () => openModalCount() > 0,
      trackModalSurface,
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => locale() || 'en',
      isRtl: () => resolveStandaloneIsRtl(locale(), localeSettings().languages),
      highContrast: () => resolved().highContrast,
      reducedMotion: () => reduceMotion(),
      uiScale: () => resolved().uiScale,
      isTouchIdiom: () => platform.idiom === 'phone' || platform.idiom === 'pad',
    },
  };
  return cachedDefaultRuntime;
}

/**
 * Provides the active `UiRuntimeContract` (`UiContext.ui`) to all descendant `@maka-agent/ui`
 * components, including independently bundled first-party and third-party plugin subtrees.
 */
export function MakaUiProvider(props: {
  runtime: UiRuntimeContract<JSX.Element>;
  children: JSX.Element;
}): JSX.Element {
  const Provider = getSharedUiRuntimeContext().Provider;
  return <Provider value={props.runtime}>{props.children}</Provider>;
}

/**
 * Returns the active `UiRuntimeContract` from the nearest `MakaUiProvider`, falling back to
 * the host-registered UI root runtime or a pure NSH-driven standalone theme runtime.
 */
export function useUiRuntime(): UiRuntimeContract<JSX.Element> {
  const ctx = getSharedUiRuntimeContext();
  return ctx() ?? getFallbackRegistry().current() ?? createStandaloneFallbackRuntime();
}

function resolveThemeForRuntime(runtime: UiRuntimeContract<JSX.Element>): ResolvedTheme {
  const direct = runtime.theme.resolved?.();
  if (direct) return direct;
  return resolveThemeFromUiTheme(
    runtime.theme,
    {
      systemColorScheme: colorScheme() === 'dark' ? 'dark' : 'light',
      os: platform.os,
      idiom: platform.idiom,
    },
    {
      highContrast: runtime.shared?.highContrast?.(),
      reducedMotion: runtime.shared?.reducedMotion?.() ?? reduceMotion(),
      uiScale: runtime.shared?.uiScale?.(),
    },
  );
}

/**
 * Returns the active `ResolvedTheme` snapshot from the current UI root.
 * Reads reactive signals inside `theme.resolved()` so components re-render automatically on
 * appearance, Look, contrast, or motion updates.
 */
export function useResolvedTheme(): ResolvedTheme {
  return resolveThemeForRuntime(useUiRuntime());
}

/**
 * Returns the host-coordinated overlay contract (toasts, modal stack tracking, hover-peek holds).
 */
export function useUiOverlays(): Required<
  Pick<
    UiRuntimeOverlays<JSX.Element>,
    'toast' | 'dismissToast' | 'hasOpenModal' | 'trackModalSurface' | 'holdHoverSidebar'
  >
> &
  Pick<UiRuntimeOverlays<JSX.Element>, 'renderOverlay'> {
  const runtime = useUiRuntime();
  const overlays = runtime.overlays;
  return {
    toast: (input) => (overlays?.toast ? overlays.toast(input) : runtime.toast(input)),
    dismissToast: (id) => overlays?.dismissToast?.(id),
    hasOpenModal: (insideDialog) => overlays?.hasOpenModal?.(insideDialog) ?? false,
    trackModalSurface: () => overlays?.trackModalSurface?.() ?? (() => {}),
    holdHoverSidebar: () => overlays?.holdHoverSidebar?.() ?? (() => {}),
    renderOverlay: overlays?.renderOverlay,
  };
}

/**
 * Renders a host-provided icon through `UiContext.ui.icon()`, falling back gracefully when no
 * host icon registry is mounted.
 */
export function useUiIcon(name: string, props?: UiRuntimeIconProps): JSX.Element {
  const runtime = useUiRuntime();
  return runtime.icon(name, props);
}

/**
 * Reactive icon component delegating to `UiContext.ui.icon()` so dynamic changes to `name`,
 * `size`, `color`, and `filled` always update cleanly across component renders.
 */
export function UiIcon(props: {
  name: string;
  size?: number;
  color?: string | (() => string);
  filled?: boolean;
}): JSX.Element {
  const runtime = useUiRuntime();
  return (
    <Each
      of={[{ name: props.name, size: props.size ?? 14, filled: Boolean(props.filled) }]}
      key={(spec) => `${spec.name}:${spec.size}:${spec.filled ? 1 : 0}`}
    >
      {(spec) =>
        runtime.icon(spec().name, {
          size: spec().size,
          filled: spec().filled,
          color: () => (typeof props.color === 'function' ? props.color() : (props.color ?? '')),
        })
      }
    </Each>
  );
}

/**
 * Returns reactive shared root environment helpers from `UiContext.ui.shared`.
 * Captures the active `runtime` up front so getters stay safe inside async/event callbacks.
 */
export function useUiShared(): Required<UiRuntimeSharedContext> {
  const runtime = useUiRuntime();
  const shared = runtime.shared;
  return {
    locale: () => shared?.locale?.() ?? (locale() || 'en'),
    isRtl: () =>
      shared?.isRtl?.() ??
      resolveStandaloneIsRtl(shared?.locale?.() ?? locale(), localeSettings().languages),
    highContrast: () => shared?.highContrast?.() ?? resolveThemeForRuntime(runtime).highContrast,
    reducedMotion: () => shared?.reducedMotion?.() ?? reduceMotion(),
    uiScale: () => shared?.uiScale?.() ?? resolveThemeForRuntime(runtime).uiScale,
    isTouchIdiom: () =>
      shared?.isTouchIdiom?.() ?? (platform.idiom === 'phone' || platform.idiom === 'pad'),
  };
}
