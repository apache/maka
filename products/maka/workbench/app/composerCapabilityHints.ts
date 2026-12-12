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

const DEFAULT_ROOT_KEY = '__default__';
const MAX_DISMISSED_ROUNDS = 256;
const MAX_ACCEPTED_TARGETS = 64;

export const COMPOSER_HINT_SOURCE_PREFIX = 'composer-hint:';

export type ComposerHintContext = 'makabot' | 'workspace';

export interface ComposerSuggestion {
  readonly sourceTurnId: string;
  readonly text: string;
}

export const COMPOSER_CAPABILITY_HINTS = [
  {
    id: 'makabot.channels',
    context: 'makabot',
    messageKey: 'composer.hint.makabot.channels',
  },
  {
    id: 'makabot.schedule',
    context: 'makabot',
    messageKey: 'composer.hint.makabot.schedule',
  },
  {
    id: 'makabot.quickTools',
    context: 'makabot',
    messageKey: 'composer.hint.makabot.quickTools',
  },
  {
    id: 'makabot.notes',
    context: 'makabot',
    messageKey: 'composer.hint.makabot.notes',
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

export function capabilityHintSourceId(hintId: string): string {
  return `${COMPOSER_HINT_SOURCE_PREFIX}${hintId}`;
}

export function isCapabilityHintSource(sourceTurnId: string): boolean {
  return sourceTurnId.startsWith(COMPOSER_HINT_SOURCE_PREFIX);
}

export function capabilityHintIdFromSource(sourceTurnId: string): string | null {
  if (!isCapabilityHintSource(sourceTurnId)) return null;
  const id = sourceTurnId.slice(COMPOSER_HINT_SOURCE_PREFIX.length);
  return id.length > 0 ? id : null;
}

function stableHash(input: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

function addBoundedSet<T>(set: Set<T>, value: T, limit: number): boolean {
  if (set.has(value)) return false;
  while (set.size >= limit) {
    const oldest = set.values().next().value;
    if (oldest === undefined) break;
    set.delete(oldest);
  }
  set.add(value);
  return true;
}

function setBoundedMap<K, V>(map: Map<K, V>, key: K, value: V, limit: number): void {
  if (map.has(key)) map.delete(key);
  while (map.size >= limit) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
  map.set(key, value);
}

export function selectCapabilityHint(input: {
  context: ComposerHintContext;
  seed: string;
  usedIds: ReadonlySet<string>;
  dismissedIds?: ReadonlySet<string>;
}): ComposerCapabilityHint | null {
  const unused = COMPOSER_CAPABILITY_HINTS.filter(
    (hint) => hint.context === input.context && !input.usedIds.has(hint.id),
  );
  if (unused.length === 0) return null;
  const dismissed = input.dismissedIds;
  const fresh = dismissed ? unused.filter((hint) => !dismissed.has(hint.id)) : unused;
  const pool = fresh.length > 0 ? fresh : unused;
  const salt = dismissed && dismissed.size > 0 ? `#${dismissed.size}` : '';
  const index = stableHash(`${input.seed}${salt}`) % pool.length;
  return pool[index] ?? null;
}

export interface ResolveCapabilityHintInput {
  enabled: boolean;
  eligible: boolean;
  context: ComposerHintContext | null;
  roundKey: string;
  realPrediction: ComposerSuggestion | null;
  realPredictionPending: boolean;
  translate: ComposerCapabilityHintTranslator;
}

export function createCapabilityHintStore() {
  const usedIds = new Set<string>();
  const dismissedRounds = new Set<string>();
  const dismissedHintIds = new Set<string>();
  const acceptedByTarget = new Map<string, { hintId: string; text: string }>();
  const listeners = new Set<() => void>();

  const notify = () => {
    for (const listener of listeners) listener();
  };

  const dismissRound = (
    roundKey: string,
    sourceTurnId: string,
    options?: { accepted?: boolean },
  ): void => {
    const addedRound = addBoundedSet(dismissedRounds, roundKey, MAX_DISMISSED_ROUNDS);
    const hintId = capabilityHintIdFromSource(sourceTurnId);
    let changed = addedRound;
    if (hintId !== null && !options?.accepted && !dismissedHintIds.has(hintId)) {
      dismissedHintIds.add(hintId);
      changed = true;
    }
    if (changed) notify();
  };

  return {
    resolve(input: ResolveCapabilityHintInput): ComposerSuggestion | null {
      if (!input.enabled) return null;
      if (input.realPrediction !== null) return input.realPrediction;
      if (!input.eligible || input.realPredictionPending || input.context === null) return null;
      if (dismissedRounds.has(input.roundKey)) return null;
      const hint = selectCapabilityHint({
        context: input.context,
        seed: input.roundKey,
        usedIds,
        dismissedIds: dismissedHintIds,
      });
      if (!hint) return null;
      const text = input.translate(hint.messageKey);
      if (!text.trim()) return null;
      return { sourceTurnId: capabilityHintSourceId(hint.id), text };
    },
    markAccepted(targetId: string, sourceTurnId: string, text: string): void {
      const hintId = capabilityHintIdFromSource(sourceTurnId);
      if (!hintId) return;
      setBoundedMap(acceptedByTarget, targetId, { hintId, text }, MAX_ACCEPTED_TARGETS);
    },
    isPendingAccepted(targetId: string, sourceTurnId: string): boolean {
      const hintId = capabilityHintIdFromSource(sourceTurnId);
      if (!hintId) return false;
      return acceptedByTarget.get(targetId)?.hintId === hintId;
    },
    accept(targetId: string, roundKey: string, sourceTurnId: string, text: string): void {
      const hintId = capabilityHintIdFromSource(sourceTurnId);
      if (hintId) {
        setBoundedMap(acceptedByTarget, targetId, { hintId, text }, MAX_ACCEPTED_TARGETS);
      }
      dismissRound(roundKey, sourceTurnId, { accepted: true });
    },
    dismiss: dismissRound,
    clearAccepted(targetId: string): void {
      acceptedByTarget.delete(targetId);
    },
    recordSent(
      targetId: string,
      sentText: string,
      translate: ComposerCapabilityHintTranslator,
    ): void {
      let changed = false;
      const accepted = acceptedByTarget.get(targetId);
      if (accepted) {
        acceptedByTarget.delete(targetId);
        if (!usedIds.has(accepted.hintId)) {
          usedIds.add(accepted.hintId);
          changed = true;
        }
      }
      const normalized = sentText.trim();
      if (normalized.length > 0) {
        for (const hint of COMPOSER_CAPABILITY_HINTS) {
          if (!usedIds.has(hint.id) && translate(hint.messageKey).trim() === normalized) {
            usedIds.add(hint.id);
            changed = true;
          }
        }
      }
      if (changed) notify();
    },
    usedIds(): ReadonlySet<string> {
      return usedIds;
    },
    dismissedRoundCount(): number {
      return dismissedRounds.size;
    },
    pendingAcceptedCount(): number {
      return acceptedByTarget.size;
    },
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    reset(): void {
      usedIds.clear();
      dismissedRounds.clear();
      dismissedHintIds.clear();
      acceptedByTarget.clear();
      notify();
    },
  };
}

export type CapabilityHintStore = ReturnType<typeof createCapabilityHintStore>;

// Conversations, Composer, and Settings are separate bundles in the same window VM.
const OWNER = Symbol.for('maka.composer-capability-hints');
const shared = globalThis as {
  [OWNER]?: Map<string, CapabilityHintStore>;
};
const stores = (shared[OWNER] ??= new Map<string, CapabilityHintStore>());

export function capabilityHintsFor(rootId?: string | null): CapabilityHintStore {
  const key = typeof rootId === 'string' && rootId.length > 0 ? rootId : DEFAULT_ROOT_KEY;
  let store = stores.get(key);
  if (!store) {
    store = createCapabilityHintStore();
    stores.set(key, store);
  }
  return store;
}
