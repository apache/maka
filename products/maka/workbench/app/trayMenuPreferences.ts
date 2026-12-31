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

import { platform, signal, Storage, type Signal } from 'nsh';
import { isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  createTrayMenuStore,
  type TrayQuickToolDescriptor,
  type TrayStateCell,
} from './trayMenuCore';

export interface TrayLauncherToggleOptions {
  readonly fromTrayClick?: boolean;
}

export interface TrayFloatingCapsuleControl {
  readonly hidden: boolean;
  readonly toggle: () => void;
}

interface TrayActionsProvider {
  newConversation(): void;
  toggleLauncher(options?: TrayLauncherToggleOptions): void;
  openMakaBaka(): void;
  openSettings(page?: string): void;
  checkForUpdates(): void;
  openUpdates(): void;
  quickToolsEnabled(): boolean;
  launcherShortcut(): string | undefined;
  quickToolEntries(): readonly TrayQuickToolDescriptor[];
  launchQuickTool(key: string): void;
  floatingCapsule?(): TrayFloatingCapsuleControl | null;
}

function nshSignalCell<T>(initial: T): TrayStateCell<T> {
  const s = signal<T>(initial);
  return {
    get: () => s(),
    set: (next) => s.set(next),
  };
}

const traySupported = desktopAvailable && platform.desktop && platform.idiom !== 'terminal';

// Independent UI bundles (Bootstrap, App, Settings) run inside one QuickJS isolate;
// share one authoritative store and action registry via Symbol.for.
const STORE_KEY = Symbol.for('maka.trayMenuPreferences');
const sharedStore = globalThis as {
  [STORE_KEY]?: ReturnType<typeof createTrayMenuStore>;
};

export const trayMenuPreferences = (sharedStore[STORE_KEY] ??= createTrayMenuStore({
  storage: Storage,
  os: platform.os,
  supported: traySupported,
  createCell: nshSignalCell,
}));

export const initializeTrayMenuPreferences = () => trayMenuPreferences.initialize();

type RegisteredEntry = {
  readonly token: symbol;
  readonly provider: TrayActionsProvider;
};

const ACTIONS_KEY = Symbol.for('maka.trayMenuActions');
const sharedActions = globalThis as {
  [ACTIONS_KEY]?: Signal<RegisteredEntry | null>;
};

const activeRegistration = (sharedActions[ACTIONS_KEY] ??= signal<RegisteredEntry | null>(null));

export function registerTrayActions(provider: TrayActionsProvider): () => void {
  const token = Symbol('tray-actions');
  activeRegistration.set({ token, provider });
  return () => {
    if (activeRegistration()?.token === token) {
      activeRegistration.set(null);
    }
  };
}

export function trayActions(): TrayActionsProvider | null {
  return activeRegistration()?.provider ?? null;
}
