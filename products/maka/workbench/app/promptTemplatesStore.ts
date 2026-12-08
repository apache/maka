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
  deletePromptTemplate,
  parsePromptTemplates,
  PROMPT_TEMPLATES_STORAGE_KEY,
  serializePromptTemplates,
  upsertPromptTemplate,
  type PromptTemplate,
  type PromptTemplateInput,
} from './promptTemplatesCore.ts';

export type PromptTemplatesHydration = 'idle' | 'loading' | 'ready' | 'failed';

export interface PromptTemplatesFailure {
  readonly operation: 'load' | 'save';
  readonly reason: unknown;
}

export type PromptTemplateMutationResult<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly reason: unknown };

export interface PromptTemplatesStorage {
  getItem(key: string): Promise<string | null | undefined>;
  setItem(key: string, value: string): Promise<void>;
}

export interface PromptTemplateSignal<T> {
  (): T;
  set(value: T): void;
}

export type CreatePromptTemplateSignal = <T>(initial: T) => PromptTemplateSignal<T>;

export interface PromptTemplatesOwnerOptions {
  readonly storage: PromptTemplatesStorage;
  readonly createSignal?: CreatePromptTemplateSignal;
}

function createPlainSignal<T>(initial: T): PromptTemplateSignal<T> {
  let current = initial;
  const accessor = (() => current) as PromptTemplateSignal<T>;
  accessor.set = (value: T) => {
    current = value;
  };
  return accessor;
}

type WriteWaiter = {
  readonly targetVersion: number;
  readonly resolve: (result: PromptTemplateMutationResult<void>) => void;
};

export function createPromptTemplatesOwner(options: PromptTemplatesOwnerOptions) {
  const { storage } = options;
  const createSignal = options.createSignal ?? createPlainSignal;

  const templates = createSignal<PromptTemplate[]>([]);
  const status = createSignal<PromptTemplatesHydration>('idle');
  const failure = createSignal<PromptTemplatesFailure | null>(null);
  const savingState = createSignal(false);

  let persistedTemplates: PromptTemplate[] = [];
  let loading: Promise<boolean> | null = null;
  let saving: Promise<void> | null = null;
  let queued = false;
  let version = 0;
  const pendingSaves = new Map<string, PromptTemplate>();
  const pendingRemovals = new Set<string>();
  const waiters: WriteWaiter[] = [];

  const resolveWaiters = (upToVersion: number, result: PromptTemplateMutationResult<void>) => {
    let keep = 0;
    for (let index = 0; index < waiters.length; index += 1) {
      const waiter = waiters[index]!;
      if (waiter.targetVersion <= upToVersion) {
        waiter.resolve(result);
      } else {
        waiters[keep] = waiter;
        keep += 1;
      }
    }
    waiters.length = keep;
  };

  const initialize = (): Promise<boolean> => {
    if (status() === 'ready') return Promise.resolve(true);
    if (loading) return loading;
    status.set('loading');
    if (failure()?.operation === 'load') failure.set(null);
    const run = storage
      .getItem(PROMPT_TEMPLATES_STORAGE_KEY)
      .then((raw) => {
        const hydrated = parsePromptTemplates(raw);
        persistedTemplates = hydrated;
        if (pendingSaves.size === 0 && pendingRemovals.size === 0) {
          templates.set(hydrated);
        } else {
          const savedNames = new Set(Array.from(pendingSaves.values(), (item) => item.name));
          const merged = hydrated.filter(
            (item) =>
              !pendingRemovals.has(item.id) &&
              !pendingSaves.has(item.id) &&
              !savedNames.has(item.name),
          );
          merged.push(...pendingSaves.values());
          merged.sort((a, b) => a.name.localeCompare(b.name));
          templates.set(merged);
          pendingSaves.clear();
          pendingRemovals.clear();
        }
        status.set('ready');
        if (failure()?.operation === 'load') failure.set(null);
        return true;
      })
      .catch((reason: unknown) => {
        status.set('failed');
        failure.set({ operation: 'load', reason });
        return false;
      })
      .finally(() => {
        if (loading === run) loading = null;
      });
    loading = run;
    return run;
  };

  const persist = (targetVersion: number): Promise<PromptTemplateMutationResult<void>> => {
    const resultPromise = new Promise<PromptTemplateMutationResult<void>>((resolve) => {
      waiters.push({ targetVersion, resolve });
    });
    queued = true;
    if (saving) return resultPromise;
    savingState.set(true);
    const run = Promise.resolve().then(async () => {
      try {
        while (queued) {
          if (status() !== 'ready') {
            const ready = await initialize();
            if (!ready) {
              queued = false;
              pendingSaves.clear();
              pendingRemovals.clear();
              templates.set(persistedTemplates);
              const reason =
                failure()?.reason ?? new Error('Prompt templates could not be loaded.');
              resolveWaiters(version, { ok: false, reason });
              break;
            }
          }
          queued = false;
          const batchVersion = version;
          const snapshot = templates();
          const payload = serializePromptTemplates(snapshot);
          try {
            await storage.setItem(PROMPT_TEMPLATES_STORAGE_KEY, payload);
            persistedTemplates = snapshot;
            if (failure()?.operation === 'save') failure.set(null);
            resolveWaiters(batchVersion, { ok: true, value: undefined });
          } catch (reason) {
            failure.set({ operation: 'save', reason });
            if (!queued) {
              templates.set(persistedTemplates);
            }
            resolveWaiters(batchVersion, { ok: false, reason });
          }
        }
      } finally {
        if (saving === run) saving = null;
        savingState.set(false);
      }
    });
    saving = run;
    return resultPromise;
  };

  return {
    templates: () => templates(),
    status: () => status(),
    failure: () => failure(),
    saving: () => savingState(),
    async save(
      input: PromptTemplateInput,
      editingId?: string | null,
    ): Promise<PromptTemplateMutationResult<PromptTemplate>> {
      const result = upsertPromptTemplate(templates(), input, { id: editingId });
      if (status() !== 'ready') {
        pendingRemovals.delete(result.saved.id);
        pendingSaves.set(result.saved.id, result.saved);
      }
      templates.set(result.templates);
      const targetVersion = ++version;
      if (status() !== 'ready') void initialize();
      const persisted = await persist(targetVersion);
      if (!persisted.ok) return persisted;
      return { ok: true, value: result.saved };
    },
    async remove(id: string): Promise<PromptTemplateMutationResult<boolean>> {
      const current = templates();
      const next = deletePromptTemplate(current, id);
      const removedFromCurrent = next.length !== current.length;
      if (status() === 'ready' && !removedFromCurrent) {
        return { ok: true, value: false };
      }
      if (status() !== 'ready') {
        pendingSaves.delete(id);
        pendingRemovals.add(id);
      }
      if (removedFromCurrent) templates.set(next);
      const targetVersion = ++version;
      if (status() !== 'ready') void initialize();
      const persisted = await persist(targetVersion);
      if (!persisted.ok) return persisted;
      return { ok: true, value: true };
    },
    async whenIdle(): Promise<void> {
      while (loading || saving) {
        await (loading ?? saving);
      }
    },
    initialize,
  };
}

export type PromptTemplatesOwner = ReturnType<typeof createPromptTemplatesOwner>;

export function sharedPromptTemplatesOwner(
  host: Record<PropertyKey, unknown>,
  options: PromptTemplatesOwnerOptions,
): PromptTemplatesOwner {
  const key = Symbol.for(PROMPT_TEMPLATES_STORAGE_KEY);
  const existing = host[key] as PromptTemplatesOwner | undefined;
  if (existing) return existing;
  const created = createPromptTemplatesOwner(options);
  host[key] = created;
  return created;
}
