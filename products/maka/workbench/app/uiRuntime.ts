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

import { colorScheme, computed, platform, reduceMotion, type JSX } from 'nsh';
import {
  lookChoice,
  resolveTheme,
  resolveThemeNominalRadius,
  UI_RUNTIME_CONTRACT_VERSION,
  type ResolvedTheme,
  type UiRuntimeContract,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../packages/plugin-sdk/src/workbench.js';
import { appearance } from './appearance';
import { Icon, isIconName } from './Icon';
import { currentLocale, isRtlLayout } from './locale';
import { hasOpenModalSurface, trackOpenModalSurface } from './ModalDialog';
import { getToastStore } from './toastStore';
import { acquireSidebarHoverHold } from './sidebarHoverHold';

const isHighContrast = (): boolean => {
  const value = platform.idiom === 'terminal' ? null : appearance.look();
  return !!value && lookChoice(value, 'contrast') === 'high';
};

const isTouchIdiom = (): boolean => platform.idiom === 'phone' || platform.idiom === 'pad';

/**
 * Reactive `ResolvedTheme` snapshot derived from the active Workbench appearance,
 * OS/idiom environment, and accessibility signals.
 */
export const workbenchResolvedTheme = computed<ResolvedTheme>(() =>
  resolveTheme({
    look: appearance.look(),
    environment: {
      systemColorScheme: colorScheme() === 'dark' ? 'dark' : 'light',
      colorSchemePreference: appearance.theme(),
      os: platform.os,
      idiom: platform.idiom,
    },
    accessibility: {
      highContrast: isHighContrast(),
      reducedMotion: reduceMotion(),
      uiScale: appearance.textSize(),
      fontWeight: appearance.fontWeight(),
    },
  }),
);

const liveColors = new Proxy({} as UiToolkit<JSX.Element>['theme']['colors'], {
  get(_target, prop: string) {
    const t = workbenchResolvedTheme();
    if (prop === 'chrome') return t.surfaces.canvas.background;
    if (prop === 'panel') return t.surfaces.panel.background;
    if (prop === 'sheet') return t.surfaces.sheet.background;
    if (prop === 'card') return t.surfaces.group.background;
    if (prop === 'cardRaised') return t.colors.raised;
    if (prop === 'floating') return t.surfaces.floating.background;
    if (prop === 'floatingRaised') return t.colors.raised;
    return (t.colors as unknown as Record<string, string>)[prop];
  },
});

/**
 * Creates the live runtime UI contract (`UiContext.ui`) exposed by the Workbench UI root
 * to both Workbench itself and independently bundled first-party / third-party plugins.
 */
export function createWorkbenchUiRuntime(): UiToolkit<JSX.Element> &
  UiRuntimeContract<JSX.Element> {
  const showToast: UiToolkit<JSX.Element>['toast'] = (input) => {
    getToastStore().show({
      id: input.id,
      tone: input.tone,
      title: input.title,
      message: input.message,
      durationMs: input.durationMs,
      details: input.details,
      persistent: input.persistent,
      dismissible: input.dismissible,
      actions: input.actions ? [...input.actions] : undefined,
    });
  };

  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: {
      isDark: () => workbenchResolvedTheme().dark,
      colors: liveColors,
      radius: (n: number) => resolveThemeNominalRadius(workbenchResolvedTheme(), n),
      lineWidth: () => workbenchResolvedTheme().geometry.lineWidth,
      resolved: workbenchResolvedTheme,
    },
    hasIcon: isIconName,
    icon(name, props) {
      const resolved = isIconName(name) ? name : 'app';
      return Icon({
        name: resolved,
        get size() {
          return props?.size;
        },
        get filled() {
          return props?.filled;
        },
        get color() {
          const color = props?.color;
          const value = typeof color === 'function' ? color() : color;
          return value || workbenchResolvedTheme().colors.secondary;
        },
      });
    },
    toast: showToast,
    overlays: {
      toast: showToast,
      dismissToast: (id) => getToastStore().dismiss(id),
      hasOpenModal: hasOpenModalSurface,
      trackModalSurface: trackOpenModalSurface,
      holdHoverSidebar: acquireSidebarHoverHold,
    },
    shared: {
      locale: currentLocale,
      isRtl: isRtlLayout,
      highContrast: isHighContrast,
      reducedMotion: reduceMotion,
      uiScale: appearance.textSize,
      isTouchIdiom,
    },
  };
}

export const workbenchUiRuntime = createWorkbenchUiRuntime();
