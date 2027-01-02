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

import type {
  AgentList,
  AgentRecallPage,
  AgentSession,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ScopedSessionRef } from './scopedRoots';
import { workMember, type WorkItem } from './bakaWorkbenchCore.ts';
import { recallDestination, type RecallResult } from './sidebarMultiComputer.ts';

const RECENT_LIMIT = 12;
export type SearchScope = 'all' | 'tasks' | 'conversations' | 'rooms' | 'archived';
export type Scope = SearchScope | 'within';
type TaskHit = { kind: 'task'; item: WorkItem; ref: ScopedSessionRef };
export type SearchResult = RecallResult | TaskHit;

export function catalogQuery(
  scope: Exclude<Scope, 'tasks' | 'within'>,
  after?: string | null,
): AgentList {
  return {
    kind: scope === 'rooms' ? 'room' : scope === 'conversations' ? 'agent' : null,
    filter: scope === 'archived' ? 'archived' : 'all',
    rootsOnly: scope !== 'archived',
    position: after ? { kind: 'after', cursor: after } : { kind: 'start' },
  };
}

export function recallMatches(page: AgentRecallPage, scope: Exclude<Scope, 'tasks'>) {
  const matches = (session: AgentSession) => {
    switch (scope) {
      case 'all':
      case 'within':
        return true;
      case 'archived':
        return session.archived;
      case 'rooms':
        return session.kind === 'room' && !session.archived;
      case 'conversations':
        return session.kind === 'agent' && !session.archived;
    }
  };
  const titles =
    scope === 'within'
      ? []
      : page.titles.filter(matches).map((session): RecallResult => ({ kind: 'title', session }));
  const passages = page.passages
    .filter((passage) => matches(passage.session))
    .map((passage): RecallResult => ({ kind: 'passage', passage }));
  return [...titles.slice(0, 3), ...passages, ...titles.slice(3)];
}

export function taskMatches(
  snapshot: {
    rootId: string;
    sessionId?: string | null;
    items: readonly WorkItem[];
  },
  terms: readonly string[] | null,
  recent: boolean,
  online: (rootId: string) => boolean,
): TaskHit[] {
  const words = terms?.map((term) => term.toLowerCase());
  const matches = (title: string) => {
    const name = title.toLowerCase();
    return words?.some((word) => name.includes(word));
  };
  const results: TaskHit[] = [];
  const items =
    recent && snapshot.items.length > RECENT_LIMIT
      ? snapshot.items.toSorted((a, b) => b.updatedAt - a.updatedAt)
      : snapshot.items;
  for (const item of items) {
    let target = item;
    if (words && !matches(item.title)) {
      const members = item.members.filter((member) => matches(member.title));
      if (!members.length) continue;
      target = { ...item, members };
    }
    const ref =
      workMember(target, undefined, (member) => online(member.rootId)) ?? workMember(target);
    if (ref) results.push({ kind: 'task', item, ref });
    else if (snapshot.sessionId)
      results.push({
        kind: 'task',
        item,
        ref: {
          rootId: snapshot.rootId,
          sessionId: snapshot.sessionId,
          kind: 'agent',
        },
      });

    if (recent && results.length === RECENT_LIMIT) break;
  }
  return results;
}

export function searchSubject(result: SearchResult) {
  switch (result.kind) {
    case 'task':
      return result.item;
    case 'title':
      return result.session;
    case 'passage':
      return result.passage.session;
  }
}

export function mergeMatches(
  rootId: string,
  tasks: readonly TaskHit[],
  results: readonly RecallResult[],
  recent: boolean,
): readonly SearchResult[] {
  if (!recent && tasks.length === 0) return results;
  const taskTitles = new Map<string, Set<string>>();
  for (const { ref, item } of tasks) {
    if (ref.rootId !== rootId) continue;
    const titles = taskTitles.get(ref.sessionId);
    if (titles) titles.add(item.title);
    else taskTitles.set(ref.sessionId, new Set([item.title]));
  }
  const merged: SearchResult[] = [
    ...tasks,
    ...results.filter(
      (row) => row.kind !== 'title' || !taskTitles.get(row.session.id)?.has(row.session.title),
    ),
  ];
  if (!recent) return merged;
  return merged
    .sort((a, b) => searchSubject(b).updatedAt - searchSubject(a).updatedAt)
    .slice(0, RECENT_LIMIT);
}

export function searchDestination(
  rootId: string,
  result: SearchResult,
): ReturnType<typeof recallDestination> {
  if (result.kind === 'task') return { ref: result.ref };
  return recallDestination(rootId, result);
}
