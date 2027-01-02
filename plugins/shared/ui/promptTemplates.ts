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
import { signal } from 'nsh';
import { mergePromptTemplates, type PromptTemplate } from './promptTemplatesCore';

const DEFAULT_ROOT_KEY = '__default__';

type RootTemplatesState = {
  revision: number | null;
  templates: ReturnType<typeof createTemplatesSignal>;
};

function createTemplatesSignal() {
  return signal<PromptTemplate[]>([]);
}

function normalizeRootKey(rootId?: string | null): string {
  return typeof rootId === 'string' && rootId.length > 0 ? rootId : DEFAULT_ROOT_KEY;
}

function localDesktopRootId(): string | null {
  const id = (nativeHost as { rootId?: unknown }).rootId;
  return typeof id === 'string' && id.length > 0 && id !== '__web__' ? id : null;
}

// Settings, conversations, and composer run in independent bundles inside one window VM.
const OWNER = Symbol.for('maka.prompt-templates');
const shared = globalThis as {
  [OWNER]?: Map<string, RootTemplatesState>;
};
const roots = (shared[OWNER] ??= new Map<string, RootTemplatesState>());

function stateFor(rootId?: string | null): RootTemplatesState {
  const key = normalizeRootKey(rootId);
  let entry = roots.get(key);
  if (!entry) {
    entry = { revision: null, templates: createTemplatesSignal() };
    roots.set(key, entry);
  }
  return entry;
}

export const promptTemplates = {
  templates: (rootId?: string | null): readonly PromptTemplate[] => stateFor(rootId).templates(),
  composerTemplates: (rootId?: string | null): readonly PromptTemplate[] => {
    const key = normalizeRootKey(rootId);
    const own = stateFor(key).templates();
    const localRoot = localDesktopRootId();
    if (!localRoot || localRoot === key) return own;
    return mergePromptTemplates(own, stateFor(localRoot).templates());
  },
  observe(
    snapshot: { revision: number; promptTemplates?: readonly PromptTemplate[] },
    rootId?: string | null,
  ): void {
    if (!Array.isArray(snapshot.promptTemplates)) return;
    const entry = stateFor(rootId);
    if (entry.revision !== null && snapshot.revision < entry.revision) return;
    entry.revision = snapshot.revision;
    entry.templates.set([...snapshot.promptTemplates]);
  },
};
