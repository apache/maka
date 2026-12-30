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
  resolveTheme,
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
import { C, highContrast, isDark, isTouchIdiom, lineWidth, radius } from './ui';
import { acquireSidebarHoverHold } from './sidebarHoverHold';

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
      highContrast: highContrast(),
      reducedMotion: reduceMotion(),
      uiScale: appearance.textSize(),
      fontWeight: appearance.fontWeight(),
    },
  }),
);

/**
 * Creates the live runtime UI contract (`UiContext.ui`) exposed by the Workbench UI root
 * to both Workbench itself and independently bundled first-party / third-party plugins.
 */
export function createWorkbenchUiRuntime(): UiToolkit<JSX.Element> &
  UiRuntimeContract<JSX.Element> {
  const showToast: UiToolkit<JSX.Element>['toast'] = (input) => {
    getToastStore().show({
      tone: input.tone,
      title: input.title,
      message: input.message,
      durationMs: input.durationMs,
    });
  };

  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: {
      isDark,
      colors: C,
      radius,
      lineWidth,
      resolved: workbenchResolvedTheme,
    },
    icon(name, props) {
      const resolved = isIconName(name) ? name : 'app';
      return Icon({
        name: resolved,
        get size() {
          const size = props?.size;
          return typeof size === 'function' ? size() : size;
        },
        get filled() {
          const filled = props?.filled;
          return typeof filled === 'function' ? filled() : filled;
        },
        get color() {
          const color = props?.color;
          const value = typeof color === 'function' ? color() : color;
          return value || C.secondary;
        },
      });
    },
    toast: showToast,
    overlays: {
      toast: showToast,
      hasOpenModal: hasOpenModalSurface,
      trackModalSurface: trackOpenModalSurface,
      holdHoverSidebar: acquireSidebarHoverHold,
    },
    shared: {
      locale: currentLocale,
      isRtl: isRtlLayout,
      highContrast,
      reducedMotion: reduceMotion,
      uiScale: appearance.textSize,
      isTouchIdiom,
    },
  };
}

export const workbenchUiRuntime = createWorkbenchUiRuntime();
