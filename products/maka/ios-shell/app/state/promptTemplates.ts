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

import type { Selection } from '../../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import type { ServiceMethods } from '../bridge';

export type Preferences = ServiceMethods['settings']['assistantPreferences']['output'];
export type PromptTemplate = Preferences['promptTemplates'][number];

function matchRank(item: PromptTemplate, search: string) {
  if (item.name === search) return 0;
  if (item.name.startsWith(search)) return 1;
  const title = item.title.toLowerCase();
  if (title.startsWith(search)) return 2;
  if (item.name.includes(search)) return 3;
  if (title.includes(search)) return 4;
  if (item.content.toLowerCase().includes(search)) return 5;
  return null;
}

export function filterTemplates(items: readonly PromptTemplate[], query: string) {
  const search = query.trim().replace(/^\/+/, '').toLowerCase();
  const pinned: PromptTemplate[] = [];
  const others: PromptTemplate[] = [];
  const add = (item: PromptTemplate) => (item.pinAction == null ? others : pinned).push(item);
  if (search) {
    const hits = [];
    for (const item of items) {
      const rank = matchRank(item, search);
      if (rank !== null) hits.push({ item, rank });
    }
    hits.sort((a, b) => a.rank - b.rank || b.item.updatedAt - a.item.updatedAt);
    for (const { item } of hits) add(item);
  } else {
    for (const item of items) add(item);
  }
  return { pinned, others };
}

export function templateLabel(item: PromptTemplate) {
  return item.title || '/' + item.name;
}

export function templatePreview(content: string) {
  const excerpt = content.slice(0, 140).replace(/[\uD800-\uDBFF]$/, '');
  return excerpt.trim().replace(/\s+/g, ' ') + (excerpt.length < content.length ? '…' : '');
}

export function templateInsertion(source: string, range: Selection, text: string) {
  if (range.start !== range.end) return { ...range, text };
  const before = source[range.start - 1];
  const after = source[range.end];
  const prefix = before && !/\s/.test(before) && !/^\s/.test(text) ? '\n' : '';
  const suffix = after && !/\s/.test(after) && !/\s$/.test(text) ? '\n' : '';
  return { ...range, text: prefix + text + suffix };
}
