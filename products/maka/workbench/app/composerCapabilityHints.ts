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

import type { SettingsAssistantPreferences } from '../../../../packages/plugin-sdk/src/index.js';

export const COMPOSER_HINT_SOURCE_PREFIX = 'composer-hint:';
export const COMPOSER_HINTS_STORAGE_KEY = 'maka.composer-capability-hints.v1';

export type ComposerHintContext = 'makabaka' | 'workspace';

export interface ComposerSuggestion {
  readonly sourceTurnId: string;
  readonly text: string;
}

export interface CapabilityHintStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export const COMPOSER_CAPABILITY_HINTS = [
  {
    id: 'makabaka.channels',
    context: 'makabaka',
    messageKey: 'composer.hint.makabaka.channels',
  },
  {
    id: 'makabaka.schedule',
    context: 'makabaka',
    messageKey: 'composer.hint.makabaka.schedule',
  },
  {
    id: 'makabaka.quickTools',
    context: 'makabaka',
    messageKey: 'composer.hint.makabaka.quickTools',
  },
  {
    id: 'makabaka.notes',
    context: 'makabaka',
    messageKey: 'composer.hint.makabaka.notes',
  },
  {
    id: 'workspace.overview',
    context: 'workspace',
    messageKey: 'composer.hint.workspace.overview',
  },
  {
    id: 'workspace.changes',
    context: 'workspace',
    messageKey: 'composer.hint.workspace.changes',
  },
  {
    id: 'workspace.nextSteps',
    context: 'workspace',
    messageKey: 'composer.hint.workspace.nextSteps',
  },
] as const;

export type ComposerCapabilityHint = (typeof COMPOSER_CAPABILITY_HINTS)[number];
export type ComposerCapabilityHintKey = ComposerCapabilityHint['messageKey'];
export type ComposerCapabilityHintTranslator = (key: ComposerCapabilityHintKey) => string;

const VALID_HINT_IDS = new Set<string>(COMPOSER_CAPABILITY_HINTS.map((hint) => hint.id));
const LEGACY_HINT_IDS: Readonly<Record<string, string>> = {
  'makabot.channels': 'makabaka.channels',
  'makabot.schedule': 'makabaka.schedule',
  'makabot.quickTools': 'makabaka.quickTools',
  'makabot.notes': 'makabaka.notes',
};

export function isCapabilityHintSource(sourceTurnId: string): boolean {
  return sourceTurnId.startsWith(COMPOSER_HINT_SOURCE_PREFIX);
}

export function capabilityHintIdFromSource(sourceTurnId: string): string | null {
  if (!isCapabilityHintSource(sourceTurnId)) return null;
  const id = sourceTurnId.slice(COMPOSER_HINT_SOURCE_PREFIX.length);
  return VALID_HINT_IDS.has(id) ? id : null;
}

export function capabilityHintsAllowed(
  prefs: Pick<SettingsAssistantPreferences, 'predictions'> | null,
  context: ComposerHintContext | null,
): boolean {
  if (!prefs || !prefs.predictions.enabled || context === null) return false;
  if (context === 'makabaka' && prefs.predictions.ordinarySessionsOnly) return false;
  return true;
}

function stableHash(input: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

function parseRetiredIds(raw: string | null): { ids: string[]; migrated: boolean } {
  if (raw === null) return { ids: [], migrated: false };
  let parsed: { dismissed?: unknown } | null;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { ids: [], migrated: false };
  }
  if (!Array.isArray(parsed?.dismissed)) return { ids: [], migrated: false };
  const seen = new Set<string>();
  let migrated = false;
  for (const entry of parsed.dismissed) {
    if (typeof entry !== 'string') continue;
    if (Object.hasOwn(LEGACY_HINT_IDS, entry)) {
      seen.add(LEGACY_HINT_IDS[entry]!);
      migrated = true;
    } else if (VALID_HINT_IDS.has(entry)) {
      seen.add(entry);
    }
  }
  return { ids: [...seen], migrated };
}

export function createCapabilityHintStore(storage?: CapabilityHintStorage) {
  const retiredIds = new Set<string>();
  const pending = new Set<string>();
  const listeners = new Set<() => void>();
  let loaded = storage === undefined;
  let loadTask: Promise<void> | null = null;
  let writeChain = Promise.resolve();

  const notify = () => {
    for (const listener of listeners) listener();
  };

  const save = async (ids: string[]) => {
    if (!storage) return;
    const submitted = [...pending];
    const dismissed = [...new Set([...ids, ...submitted])];
    await storage.setItem(COMPOSER_HINTS_STORAGE_KEY, JSON.stringify({ dismissed }));
    for (const id of submitted) pending.delete(id);
  };

  const ensureLoaded = (): Promise<void> => {
    if (loaded || !storage) return Promise.resolve();
    if (loadTask) return loadTask;
    loadTask = storage
      .getItem(COMPOSER_HINTS_STORAGE_KEY)
      .then(async (raw) => {
        const { ids, migrated } = parseRetiredIds(raw);
        for (const id of ids) retiredIds.add(id);
        if (migrated || pending.size) {
          await save(ids).catch((reason) => {
            console.warn('Composer capability hints storage write failed:', reason);
          });
        }
      })
      .catch((reason) => {
        console.warn('Composer capability hints storage read failed:', reason);
      })
      .finally(() => {
        loaded = true;
        notify();
      });
    return loadTask;
  };

  const persist = (id: string) => {
    if (!storage) return;
    pending.add(id);
    writeChain = writeChain
      .then(async () => {
        await ensureLoaded();
        if (!pending.size) return;
        const { ids } = parseRetiredIds(await storage.getItem(COMPOSER_HINTS_STORAGE_KEY));
        await save(ids);
      })
      .catch((reason) => {
        console.warn('Composer capability hints storage write failed:', reason);
      });
  };

  return {
    ready: ensureLoaded,
    pick(
      context: ComposerHintContext,
      seed: string,
      translate: ComposerCapabilityHintTranslator,
    ): ComposerSuggestion | null {
      if (!loaded) {
        void ensureLoaded();
        return null;
      }
      const candidates = COMPOSER_CAPABILITY_HINTS.filter(
        (hint) => hint.context === context && !retiredIds.has(hint.id),
      );
      if (candidates.length === 0) return null;
      const hint = candidates[stableHash(seed) % candidates.length]!;
      const text = translate(hint.messageKey);
      if (!text.trim()) return null;
      return { sourceTurnId: `${COMPOSER_HINT_SOURCE_PREFIX}${hint.id}`, text };
    },
    retire(sourceTurnId: string): void {
      const id = capabilityHintIdFromSource(sourceTurnId);
      if (!id || retiredIds.has(id)) return;
      retiredIds.add(id);
      persist(id);
      notify();
    },
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

export type CapabilityHintStore = ReturnType<typeof createCapabilityHintStore>;

let defaultStore: CapabilityHintStore | null = null;

export function sharedCapabilityHintStore(storage: CapabilityHintStorage): CapabilityHintStore {
  if (!defaultStore) {
    defaultStore = createCapabilityHintStore(storage);
    void defaultStore.ready();
  }
  return defaultStore;
}
