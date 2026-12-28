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
  collectReservedSlashTriggers,
  normalizePromptTemplateName,
  type PromptTemplate,
  upsertPromptTemplate,
  validatePromptTemplateDraft,
} from '../../../../workbench/app/promptTemplatesCore.ts';
import { navigationTriggers } from '../../../../../../plugins/agent/conversations/navigationTriggers.ts';
import type { SettingsRpc } from './rpc';

const reservedTriggers = collectReservedSlashTriggers([
  ...Object.values(navigationTriggers),
  'resume',
  'find',
  'new',
  'baka',
  'workspace',
  'model',
  'settings',
  'memory',
  'skills',
  'mcp',
  'agents',
  'goal',
  'compact',
  'copy',
  'history',
  'activity',
  'stop',
  'reset-scale',
]);

export function templateDraft(original?: PromptTemplate) {
  return {
    original,
    name: original?.name ?? '',
    title: original?.title ?? '',
    content: original?.content ?? '',
    pinAction: original?.pinAction ?? null,
  };
}
export type TemplateDraft = ReturnType<typeof templateDraft>;

export function templateDirty(draft: TemplateDraft) {
  const { original, name, title, content, pinAction } = draft;
  return (
    normalizePromptTemplateName(name) !== (original?.name ?? '') ||
    title.trim() !== (original?.title ?? '') ||
    content !== (original?.content ?? '') ||
    pinAction !== (original?.pinAction ?? null)
  );
}

export function validateTemplate(draft: TemplateDraft, items: readonly PromptTemplate[]) {
  return validatePromptTemplateDraft(draft, items, draft.original?.id, reservedTriggers);
}

export function upsertTemplate(draft: TemplateDraft, items: readonly PromptTemplate[]) {
  return upsertPromptTemplate(items, draft, { id: draft.original?.id, reservedTriggers }).templates;
}

type Listener = (rootId: string, generation: number, templates: PromptTemplate[]) => void;
const listeners = new Set<Listener>();

export function onPromptTemplatesChanged(listener: Listener) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function publishPromptTemplates(
  rootId: string,
  generation: number,
  templates: PromptTemplate[],
) {
  for (const notify of listeners) notify(rootId, generation, templates);
}

export async function savePromptTemplates(
  rpc: SettingsRpc,
  rootId: string,
  generation: number,
  expectedRevision: number,
  templates: PromptTemplate[],
) {
  const result = await rpc.mutate('settings', 'updateAssistantPreferences', {
    expectedRevision,
    mutation: { kind: 'prompt_templates', templates },
  });
  if (result.kind === 'committed') publishPromptTemplates(rootId, generation, templates);
  return result;
}
