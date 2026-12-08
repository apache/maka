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

import { signal, Storage } from 'nsh';
import {
  deletePromptTemplate,
  parsePromptTemplates,
  PROMPT_TEMPLATES_STORAGE_KEY,
  serializePromptTemplates,
  upsertPromptTemplate,
  type PromptTemplate,
  type PromptTemplateInput,
} from './promptTemplatesCore';

function createPromptTemplatesOwner() {
  const templates = signal<PromptTemplate[]>([]);
  let initialized = false;
  let loading: Promise<void> | null = null;
  let saving: Promise<void> | null = null;
  let queued = false;
  const pendingSaves = new Map<string, PromptTemplate>();
  const pendingRemovals = new Set<string>();

  const persist = () => {
    queued = true;
    if (saving) return;
    saving = Promise.resolve().then(async () => {
      try {
        if (loading) await loading;
        while (queued) {
          queued = false;
          const payload = serializePromptTemplates(templates());
          try {
            await Storage.setItem(PROMPT_TEMPLATES_STORAGE_KEY, payload);
          } catch {
            continue;
          }
        }
      } finally {
        saving = null;
      }
    });
  };

  const initialize = () => {
    if (initialized) return;
    initialized = true;
    loading = Storage.getItem(PROMPT_TEMPLATES_STORAGE_KEY)
      .then((raw) => {
        const hydrated = parsePromptTemplates(raw);
        if (pendingSaves.size === 0 && pendingRemovals.size === 0) {
          templates.set(hydrated);
          return;
        }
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
      })
      .catch(() => undefined)
      .finally(() => {
        pendingSaves.clear();
        pendingRemovals.clear();
        loading = null;
      });
  };

  return {
    templates: () => templates(),
    save(input: PromptTemplateInput, editingId?: string | null): PromptTemplate {
      const result = upsertPromptTemplate(templates(), input, { id: editingId });
      if (loading) {
        pendingRemovals.delete(result.saved.id);
        pendingSaves.set(result.saved.id, result.saved);
      }
      templates.set(result.templates);
      persist();
      return result.saved;
    },
    remove(id: string): void {
      const current = templates();
      const next = deletePromptTemplate(current, id);
      if (next.length === current.length) return;
      if (loading) {
        pendingSaves.delete(id);
        pendingRemovals.add(id);
      }
      templates.set(next);
      persist();
    },
    whenIdle: () => saving ?? Promise.resolve(),
    initialize,
  };
}

// Independent UI bundles share the window owner, including its in-flight reads and writes.
const OWNER = Symbol.for(PROMPT_TEMPLATES_STORAGE_KEY);
const shared = globalThis as {
  [OWNER]?: ReturnType<typeof createPromptTemplatesOwner>;
};
export const promptTemplates = (shared[OWNER] ??= createPromptTemplatesOwner());
export const initializePromptTemplates = promptTemplates.initialize;
