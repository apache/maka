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

import { batch, computed, host as nshHost, mount, Text, View } from 'nsh';
import type {
  AgentSession,
  AgentSessionPage,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { createBrowsing } from '../../app/browsing';
import { mergeUnreadSessions } from '../../app/conversationGroups';
import type { Host } from '../../app/host';
import { createScopedCatalog } from '../../app/scopedCatalog';
import { collectUnread } from '../../app/unread';

function makeSession(overrides: Partial<AgentSession> = {}): AgentSession {
  return {
    id: 's-1',
    kind: 'agent',
    revision: 5,
    title: 'Instant unread test',
    labels: [],
    updatedAt: 1000,
    archived: false,
    pinned: false,
    parentSessionId: null,
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
    lastReadMessageId: 'm-1',
    branch: null,
    permissions: { access: 'workspace_write', requestPermissions: true },
    boundaryRevision: 1,
    binding: { id: '47a24946-26e1-4451-9584-19e5120dfab8', permissionEpoch: 1 },
    dataSource: {
      stateDomain: '0'.repeat(64),
      deployment: '47a24946-26e1-4451-9584-19e5120dfab8',
      namespace: [],
    },
    workspace: { projectId: 'project-1', path: '/work/maka' },
    ...overrides,
  };
}

type StreamChannel = {
  push(page: AgentSessionPage): void;
  subscription(): { next(): Promise<AgentSessionPage | null>; close(): Promise<void> };
};

function createStreamChannel(): StreamChannel {
  const queue: Array<AgentSessionPage | null> = [];
  let waiter: ((value: AgentSessionPage | null) => void) | null = null;
  let closed = false;
  return {
    push(page) {
      if (closed) return;
      if (waiter) {
        const resolve = waiter;
        waiter = null;
        resolve(page);
      } else {
        queue.push(page);
      }
    },
    subscription() {
      return {
        next() {
          if (queue.length > 0) return Promise.resolve(queue.shift()!);
          if (closed) return Promise.resolve(null);
          return new Promise((resolve) => {
            waiter = resolve;
          });
        },
        close() {
          closed = true;
          if (waiter) {
            const resolve = waiter;
            waiter = null;
            resolve(null);
          }
          return Promise.resolve();
        },
      };
    },
  };
}

function Fixture() {
  const mainChannel = createStreamChannel();
  const unreadChannel = createStreamChannel();
  let pageSeq = 0;

  const makePage = (sessions: AgentSession[]): AgentSessionPage => ({
    revision: String(++pageSeq),
    sessions,
    needsYouCount: 0,
    totalCount: sessions.length,
    before: null,
    after: null,
  });

  const initial = makeSession();
  const markerV1 = makeSession({
    id: 's-marker',
    revision: 1,
    title: 'v1',
    hasUnread: false,
    unreadCount: 0,
    activity: 'working',
  });
  mainChannel.push(makePage([initial, markerV1]));
  unreadChannel.push(makePage([initial, markerV1]));

  const host = {
    rootId: 'local',
    query: async (_endpoint: string, method: string) => {
      if (method === 'projects') {
        return { kind: 'projects', revision: 'p1', projects: [], next: null };
      }
      return makePage([]);
    },
    subscribe: async (_endpoint: string, _method: string, input: { filter?: string }) => {
      if (input?.filter === 'active_or_unread') return unreadChannel.subscription();
      return mainChannel.subscription();
    },
  } as unknown as Host;

  const browsing = createBrowsing(host, 'agent');
  const activeOrUnread = createScopedCatalog(host, () => ({ kind: 'all' }), {
    filter: 'active_or_unread',
    rootsOnly: false,
  });

  let rollback: (() => void) | null = null;

  nshHost.on('start-optimistic-mark-read', () => {
    let rbMain!: () => void;
    let rbUnread!: () => void;
    batch(() => {
      rbMain = browsing.beginOptimisticMarkRead!('s-1', { revision: 5, tailMessageId: 'm-2' });
      rbUnread = activeOrUnread.beginOptimisticMarkRead('s-1', {
        revision: 5,
        tailMessageId: 'm-2',
      });
    });
    rollback = () => {
      batch(() => {
        rbMain();
        rbUnread();
      });
    };
  });

  nshHost.on('rollback-optimistic-mark-read', () => {
    rollback?.();
    rollback = null;
  });

  nshHost.on('commit-authoritative-read', () => {
    // Real backend markRead keeps revision=5 while setting lastReadMessageId === tailMessageId.
    const authoritative = makeSession({
      revision: 5,
      hasUnread: false,
      unreadCount: 0,
      tailMessageId: 'm-2',
      lastReadMessageId: 'm-2',
    });
    batch(() => {
      rollback?.();
      rollback = null;
      browsing.applySession!(authoritative);
      activeOrUnread.applySession(authoritative);
    });
  });

  nshHost.on('push-stale-catalog', () => {
    const stale = makeSession({
      revision: 5,
      hasUnread: true,
      unreadCount: 1,
      tailMessageId: 'm-2',
      lastReadMessageId: 'm-1',
    });
    const markerV2 = makeSession({
      id: 's-marker',
      revision: 2,
      title: 'v2',
      hasUnread: false,
      unreadCount: 0,
      activity: 'working',
    });
    mainChannel.push(makePage([stale, markerV2]));
    unreadChannel.push(makePage([stale, markerV2]));
  });

  nshHost.on('push-new-unread', () => {
    const fresh = makeSession({
      revision: 5,
      hasUnread: true,
      unreadCount: 1,
      tailMessageId: 'm-3',
      lastReadMessageId: 'm-2',
    });
    const markerV3 = makeSession({
      id: 's-marker',
      revision: 3,
      title: 'v3',
      hasUnread: false,
      unreadCount: 0,
      activity: 'working',
    });
    mainChannel.push(makePage([fresh, markerV3]));
    unreadChannel.push(makePage([fresh, markerV3]));
  });

  nshHost.on('apply-late-stale-mark-read', () => {
    // Late markRead('m-2') reply arrives after catalog already delivered m-3 at the same revision.
    const lateReply = makeSession({
      revision: 5,
      hasUnread: false,
      unreadCount: 0,
      tailMessageId: 'm-2',
      lastReadMessageId: 'm-2',
    });
    const markerV4 = makeSession({
      id: 's-marker',
      revision: 4,
      title: 'v4',
      hasUnread: false,
      unreadCount: 0,
      activity: 'working',
    });
    batch(() => {
      browsing.applySession!(lateReply);
      activeOrUnread.applySession(lateReply);
      browsing.applySession!(markerV4);
      activeOrUnread.applySession(markerV4);
    });
  });

  const statusLine = computed(() => {
    const mainRow = browsing.sessions().find((s) => s.id === 's-1');
    const mainMarker = browsing.sessions().find((s) => s.id === 's-marker')?.title ?? 'none';
    const activeRows = activeOrUnread.ready() ? activeOrUnread() : null;
    const unreadMarker = activeRows?.find((s) => s.id === 's-marker')?.title ?? 'none';
    const summary = collectUnread(activeRows, null);
    const merged = mergeUnreadSessions(browsing.sessions(), summary.sessions);
    const mergedRow = merged.find((s) => s.id === 's-1');
    return `main=${mainRow?.hasUnread ?? 'none'}:${mainRow?.revision ?? -1}:${mainRow?.lastReadMessageId ?? 'none'} badge=${summary.count} merged=${mergedRow?.hasUnread ?? 'none'}:${mergedRow?.revision ?? -1}:${mergedRow?.tailMessageId ?? 'none'} markers=${mainMarker}/${unreadMarker}`;
  });

  return (
    <View style={{ flex: 1 }}>
      <Text testID="unread-status">{statusLine()}</Text>
    </View>
  );
}

mount(() => <Fixture />);
