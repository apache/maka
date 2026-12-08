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

import { signal } from 'nsh';
import type { PromptTemplate } from './promptTemplatesCore';

const createSharedState = () => ({
  revision: null as number | null,
  templates: signal<PromptTemplate[]>([]),
});

// Settings, conversations, and composer run in independent bundles inside one window VM.
const OWNER = Symbol.for('maka.prompt-templates');
const shared = globalThis as {
  [OWNER]?: ReturnType<typeof createSharedState>;
};
const state = (shared[OWNER] ??= createSharedState());

export const promptTemplates = {
  templates: (): readonly PromptTemplate[] => state.templates(),
  observe(snapshot: { revision: number; promptTemplates?: readonly PromptTemplate[] }): void {
    if (!Array.isArray(snapshot.promptTemplates)) return;
    if (state.revision !== null && snapshot.revision < state.revision) return;
    state.revision = snapshot.revision;
    state.templates.set([...snapshot.promptTemplates]);
  },
};
