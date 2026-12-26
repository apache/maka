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

import { host as nativeHost } from 'maka/host';
import { platform, signal, Storage } from 'nsh';
import { isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  createInputSourceStore,
  supportsInputSourceSwitching,
  type InputSourceMode,
  type InputSourceStateCell,
} from './inputSourceCore';
import { tr } from './locale';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from './quickToolsSettingsBus';

export type { InputSourceMode };

function nshSignalCell<T>(initial: T): InputSourceStateCell<T> {
  const cell = signal<T>(initial);
  return {
    get: () => cell(),
    set: (next) => cell.set(next),
  };
}

const supported =
  desktopAvailable && supportsInputSourceSwitching(platform.os, platform.desktop, platform.idiom);

// Independent UI bundles (Bootstrap, App, Settings) run inside one QuickJS isolate;
// share one authoritative store via Symbol.for.
const STORE_KEY = Symbol.for('maka.inputSourcePreferences');
const EXTERNAL_SUB_KEY = Symbol.for('maka.inputSourcePreferences.externalSub');
const shared = globalThis as {
  [STORE_KEY]?: ReturnType<typeof createInputSourceStore>;
  [EXTERNAL_SUB_KEY]?: boolean;
};

export const inputSourcePreferences = (shared[STORE_KEY] ??= createInputSourceStore({
  storage: Storage,
  supported,
  createCell: nshSignalCell,
  dispatchEvent: (event) => {
    const target = nativeHost as {
      applyInputSourceEvent?: (input: {
        kind: string;
        mode?: string | null;
        mainWindowMode?: string | null;
      }) => Promise<void>;
    };
    return target.applyInputSourceEvent?.(event);
  },
  onQuickLauncherLocalChange: () => notifyQuickToolsLocalChange('defaultInputSource'),
}));

if (!shared[EXTERNAL_SUB_KEY]) {
  shared[EXTERNAL_SUB_KEY] = true;
  subscribeQuickToolsExternalApply((settings) => {
    inputSourcePreferences.syncQuickLauncherFromExternal(settings.defaultInputSource);
  });
}

export const initializeInputSourcePreferences = () => inputSourcePreferences.initialize();

export const inputSourceChoices = (): { value: InputSourceMode; title: string }[] => [
  { value: 'keep', title: tr('Keep current') },
  { value: 'english', title: tr('English (ASCII)') },
  { value: 'chinese', title: tr('Chinese') },
];
