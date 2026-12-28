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

import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import { formatExpiryDate, parseExpiryDate } from '../../../../workbench/app/memorySettingsCore.ts';

type Agent = ServiceMethods['agent'];
export type MemoryPage = Agent['memories']['output'];
export type MemoryRecord = MemoryPage['entries'][number];
export type MemoryFilter = NonNullable<Agent['memories']['input']['filter']>;
export type MemoryDraft = { content: string; pinned: boolean; expiry: string };

export function memoryChange(
  original: MemoryRecord | null,
  draft: MemoryDraft,
): Agent['changeMemory']['input'] | 'empty' | 'invalidDate' {
  const content = draft.content.trim();
  if (!content) return 'empty';
  const expiry = parseExpiryDate(draft.expiry);
  if (!expiry.ok || (expiry.value !== null && expiry.value < 0)) return 'invalidDate';
  if (!original) return { kind: 'create', content, pinned: draft.pinned, expiresAt: expiry.value };

  const change: Extract<Agent['changeMemory']['input'], { kind: 'update' }> = {
    kind: 'update',
    id: original.id,
  };
  if (content !== original.content.trim()) change.content = content;
  if (draft.pinned !== original.pinned) change.pinned = draft.pinned;
  if (draft.expiry.trim() !== formatExpiryDate(original.expiresAt)) {
    if (expiry.value === null) change.clearExpiresAt = true;
    else change.expiresAt = expiry.value;
  }
  return change;
}
