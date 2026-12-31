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

import { isNativeWorker } from '../../../workbench/app/bakaWorkbenchCore.ts';
import type { CatalogSession } from '../../../workbench/app/scopedRoots';
import {
  type ChatLineage,
  hiddenBakaWorker,
  hiddenInConversations,
} from '../../../workbench/app/sessionNesting.ts';
import type { AgentSession, AgentSessionPage, ServiceMethods } from '../bridge';
import type { BakaWorkSessionMatch } from './bakaWorkItems';

type List = ServiceMethods['agent']['list']['input'];
export type CatalogFilter = List['filter'];
export type CatalogScope = NonNullable<List['scope']>;

export function catalogInput(
  filter: CatalogFilter,
  position: List['position'] = { kind: 'start' },
  scope: CatalogScope = { kind: 'all' },
) {
  return {
    kind: null,
    filter,
    includeArchived: filter === 'archived',
    rootsOnly: (filter === 'all' || filter === 'active_or_unread') && scope.kind === 'all',
    scope,
    titleQuery: '',
    position,
  } satisfies List;
}

export function lookupInput(kind: 'agent' | 'room', titleQuery: string) {
  return { ...catalogInput('all'), kind, rootsOnly: false, titleQuery } satisfies List;
}

/** Conversations to mention or to bring into a Room: the checks of a plan are not offered. */
export async function searchConversations(
  list: (input: List) => Promise<AgentSessionPage>,
  kind: 'agent' | 'room',
  titleQuery: string,
) {
  const input = lookupInput(kind, titleQuery);
  try {
    return await list({ ...input, excludeScheduled: true });
  } catch (reason) {
    // A Host on an earlier version rejects the option.
    if (!/excludeScheduled|agent_input_invalid/.test(String(reason))) throw reason;
    return list(input);
  }
}

export function isHiddenWorker(work: BakaWorkSessionMatch | undefined) {
  return !!work && isNativeWorker(work.item, work.member);
}

export function chatTabMembership(
  session: Pick<
    AgentSession,
    'id' | 'kind' | 'activity' | 'archived' | 'pinned' | 'homeRoom' | 'hasUnread'
  > &
    ChatLineage,
  searching: boolean,
  baka?: string | null,
  work?: BakaWorkSessionMatch,
) {
  const worker = !session.archived && hiddenBakaWorker(session, baka, isHiddenWorker(work));
  const hidden = !session.archived && hiddenInConversations(session);
  return {
    all: !worker && (searching || !hidden),
    attention: session.kind === 'agent' && session.activity === 'waiting',
    unread: !worker && isUnreadChat(session),
    room: session.kind === 'room',
  };
}

// Replace only unread membership for Hosts with a complete filtered window.
// A scrolled main catalog can still contain the same chat at an older tail.
export function mergeUnreadRows<
  T extends { rootId: string; key: string; session: { hasUnread: boolean } },
>(base: readonly T[], windows: ReadonlyMap<string, readonly T[]>) {
  const rows = new Map<string, T>();
  for (const item of base) {
    if (!item.session.hasUnread || !windows.has(item.rootId)) rows.set(item.key, item);
  }
  for (const items of windows.values()) for (const item of items) rows.set(item.key, item);
  return [...rows.values()];
}

export function isUnreadChat(
  session: Pick<CatalogSession, 'id' | 'hasUnread' | 'archived' | 'homeRoom' | 'pinned'> &
    ChatLineage,
) {
  return !!session.hasUnread && !session.archived && !hiddenInConversations(session);
}

export function unreadCatalogReady(
  hosts: readonly ({
    generation: number;
    hasAgent: boolean;
    page?: { generation: number; kind: 'idle' | 'syncing' | 'failed' };
  } | null)[],
) {
  return (
    hosts.length > 0 &&
    hosts.every(
      (host) =>
        host !== null &&
        (!host.hasAgent ||
          (host.page?.kind === 'idle' && host.page.generation === host.generation)),
    )
  );
}

export function readConfirmation(
  result: ServiceMethods['agent']['markRead']['output'],
  sessionId: string,
  messageId: string,
) {
  if (result.kind === 'rejected')
    throw new Error('Host rejected markRead', { cause: result.reason });
  const { session } = result;
  return session.id === sessionId && !session.hasUnread && session.lastReadMessageId === messageId;
}

export function catalogWatchGate<T extends { revision: string }>(deliver: (page: T) => void) {
  let revision: string | undefined;
  let pending: T | undefined;
  let paused = false;
  return {
    receive(page: T) {
      if (revision === page.revision) return;
      revision = page.revision;
      if (paused) pending = page;
      else deliver(page);
    },
    complete(revisionValue: string) {
      revision = revisionValue;
    },
    reset() {
      revision = undefined;
      pending = undefined;
    },
    pause() {
      paused = true;
    },
    resume() {
      paused = false;
      const page = pending;
      pending = undefined;
      if (page) deliver(page);
    },
  };
}

export function includeRoomAgents<T extends { key: string }>(rows: T[], agents: T[]) {
  if (!agents.length) return rows;
  const keys = new Set(rows.map(({ key }) => key));
  return rows.concat(agents.filter(({ key }) => !keys.has(key)));
}

type Removal =
  | { action: 'remove'; confirmedMemberIds?: string[] }
  | { action: 'remove_keep_members' };
export type RemovalChoice = ((key: string) => Removal) | undefined;

export function roomRemovalPlan(
  previews: {
    key: string;
    exclusiveSessionIds: string[];
    externalHumanCount: number;
  }[],
) {
  const rooms = new Map(previews.map((preview) => [preview.key, preview.exclusiveSessionIds]));
  return {
    count: previews.reduce((sum, room) => sum + room.exclusiveSessionIds.length, 0),
    people: previews.reduce((sum, room) => sum + room.externalHumanCount, 0),
    confirm:
      (keepMembers: boolean) =>
      (key: string): Removal => {
        const confirmedMemberIds = rooms.get(key);
        if (!confirmedMemberIds) return { action: 'remove' };
        return keepMembers
          ? { action: 'remove_keep_members' }
          : { action: 'remove', confirmedMemberIds };
      },
  };
}

function pageCursor(
  page: Pick<AgentSessionPage, 'after' | 'sessions'>,
  seen: ReadonlySet<string>,
): string | null {
  if (page.after == null) return null;
  if (!page.after || seen.has(page.after) || page.sessions.length === 0)
    throw new Error('Conversation paging did not advance');
  return page.after;
}

export interface CatalogWindow {
  revision: string;
  sessions: AgentSession[];
  after: string | null;
  seen: ReadonlySet<string>;
}

export function catalogHead(page: AgentSessionPage): CatalogWindow {
  const seen = new Set<string>();
  return {
    revision: page.revision,
    sessions: page.sessions,
    after: pageCursor(page, seen),
    seen,
  };
}

export function catalogPages(
  head: Pick<AgentSessionPage, 'revision' | 'sessions' | 'after'>,
  mode: 'head' | 'extend',
  seen?: ReadonlySet<string>,
) {
  const revision = head.revision;
  const rows = new Map(head.sessions.map((session) => [session.id, session]));
  const visited = new Set(seen);
  let after = pageCursor(head, visited);
  let extended = false;
  return {
    get cursor() {
      return mode === 'extend' && extended ? null : after;
    },
    next(page: AgentSessionPage) {
      if (page.revision !== revision) throw new Error('agent_catalog_changed');
      visited.add(after!);
      extended = true;
      for (const session of page.sessions) rows.set(session.id, session);
      after = pageCursor(page, visited);
    },
    result(): CatalogWindow {
      return { revision, sessions: [...rows.values()], after, seen: visited };
    },
  };
}

export function catalogRetry(
  cause: unknown,
  attempt: number,
  mode: 'head' | 'extend',
): 'throw' | 'head' | 'refresh' {
  const message = cause instanceof Error ? cause.message : String(cause);
  if (
    attempt !== 0 ||
    message.replace(/^Host rejected call or control request: /, '') !== 'agent_catalog_changed'
  )
    return 'throw';
  return mode === 'extend' ? 'refresh' : 'head';
}
