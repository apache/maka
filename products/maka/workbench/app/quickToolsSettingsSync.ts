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

import { effect, platform, Storage, untracked } from 'nsh';
import type { QuickToolsPlatform } from './quickToolsSettingsBus';
import type { Host } from './host';
import type { QuickTools } from './QuickTools';
import {
  startQuickToolsSyncEngine,
  type QuickToolsSyncHost,
  type RawQuickToolCommandEntry,
} from './quickToolsSettingsCore';

function desktopQuickToolsPlatform(): QuickToolsPlatform | null {
  if (platform.idiom === 'terminal') return null;
  if (platform.os === 'macos') return 'macos';
  if (platform.os === 'windows') return 'windows';
  if (platform.os === 'linux') return 'linux';
  return null;
}

function makeClientId(os: QuickToolsPlatform): string {
  const random =
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return `desktop-${os}-${random}`;
}

function rawCommands(quick: QuickTools): RawQuickToolCommandEntry[] {
  return untracked(quick.entries).map((item) => ({
    key: item.key,
    title: item.entry.title,
    keywords: [...item.entry.keywords],
  }));
}

export function startDesktopQuickToolsSync(host: Host, quick: QuickTools): () => void {
  const desktopPlatform = desktopQuickToolsPlatform();
  if (!desktopPlatform) return () => {};

  return startQuickToolsSyncEngine({
    host: host as unknown as QuickToolsSyncHost,
    storage: Storage,
    platform: desktopPlatform,
    clientId: makeClientId(desktopPlatform),
    getCommands: () => rawCommands(quick),
    subscribeCommands: (onChanged) => {
      let active = true;
      effect(() => {
        quick.entries();
        if (active) onChanged();
      });
      return () => {
        active = false;
      };
    },
    resolveCommandTitle: (entryKey) =>
      untracked(quick.entries).find((item) => item.key === entryKey)?.entry.title,
  });
}
