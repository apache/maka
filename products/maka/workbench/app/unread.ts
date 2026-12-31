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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import { descendsFrom, hiddenInConversations } from './sessionNesting.ts';

export type UnreadSessionLike = {
  id: string;
  archived?: boolean;
  hasUnread?: boolean;
  unreadCount?: number;
  muted?: boolean;
  tailMessageId?: string | null;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
  pinned?: boolean;
  homeRoom?: AgentSession['homeRoom'];
  groupId?: string | null;
  activity?: 'idle' | 'working' | 'waiting';
};

export type UnreadBakaLike = {
  isBaka: boolean;
  sessionId?: string | null;
  through: number;
  readThrough: number;
};

export type UnreadSummary<T extends UnreadSessionLike = UnreadSessionLike> = {
  /** Non-archived, non-Baka sessions with unread activity. */
  sessions: readonly T[];
  /** Baka outbox cursor when Baka has unread items. */
  baka: { sessionId: string; through: number } | null;
  /** Unmuted unread conversations plus the Baka outbox, driving the app badge. */
  count: number;
};

type SessionLineageLike = {
  id: string;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
};

export function isBakaFamilySession(
  session: SessionLineageLike,
  bakaSessionId: string | null | undefined,
  parents?: ReadonlyMap<string, string | null>,
): boolean {
  if (!bakaSessionId) return false;
  if (session.id === bakaSessionId || session.parentSessionId === bakaSessionId) return true;
  if (session.ancestorIds?.includes(bakaSessionId)) return true;
  if (!parents || !session.parentSessionId) return false;
  return descendsFrom(session.id, bakaSessionId, parents, session.ancestorIds);
}

/**
 * Filter app-wide active/unread rows to notification-eligible conversations:
 * visible roots and pins plus waiting children and Room members. Baka itself alerts
 * exclusively through its outbox, and Baka workers report back to Baka. Muted rows
 * stay in the result so notification watchers keep their seen baseline; delivery
 * gates on `muted` separately.
 */
export function filterNotificationSessions<T extends UnreadSessionLike>(
  sessions: readonly T[],
  bakaSessionId: string | null | undefined,
  nativeWorkers?: ReadonlySet<string>,
): T[] {
  const parents = bakaSessionId
    ? new Map(sessions.map((session) => [session.id, session.parentSessionId ?? null]))
    : undefined;
  return sessions.filter((session) => {
    if (session.archived || nativeWorkers?.has(session.id)) return false;
    if (isBakaFamilySession(session, bakaSessionId, parents)) return false;
    if (session.activity === 'waiting') return true;
    return (
      !hiddenInConversations(session) &&
      (session.parentSessionId == null || session.pinned === true)
    );
  });
}

/**
 * Single source of truth for app-wide unread targets shared by the Dock badge
 * and sidebar mark-read actions.
 */
export function collectUnread<T extends UnreadSessionLike>(
  sessions: readonly T[] | null | undefined,
  baka: UnreadBakaLike | null | undefined,
  nativeWorkers?: ReadonlySet<string>,
): UnreadSummary<T> {
  const bakaSessionId = baka?.sessionId ?? null;
  const list = sessions ?? [];
  const parents = bakaSessionId
    ? new Map(list.map((session) => [session.id, session.parentSessionId ?? null]))
    : undefined;
  const unreadSessions: T[] = [];
  for (const session of list) {
    if (session.archived || hiddenInConversations(session, nativeWorkers)) continue;
    if (isBakaFamilySession(session, bakaSessionId, parents)) continue;
    if (
      session.parentSessionId != null &&
      session.pinned !== true &&
      session.activity !== 'waiting' &&
      session.groupId == null
    ) {
      continue;
    }
    if (session.hasUnread && session.tailMessageId !== null && session.tailMessageId !== '') {
      unreadSessions.push(session);
    }
  }
  const unreadBaka =
    baka && baka.isBaka && baka.sessionId && baka.through > baka.readThrough
      ? { sessionId: baka.sessionId, through: baka.through }
      : null;
  return {
    sessions: unreadSessions,
    baka: unreadBaka,
    count: unreadSessions.filter((session) => !session.muted).length + (unreadBaka ? 1 : 0),
  };
}

export async function runWithConcurrency(
  tasks: Array<() => Promise<void>>,
  limit: number,
  isAlive: () => boolean,
): Promise<unknown> {
  let firstError: unknown = null;
  const workers = Array.from({ length: Math.min(limit, tasks.length) }, async () => {
    for (;;) {
      const task = tasks.shift();
      if (!task || !isAlive()) return;
      try {
        await task();
      } catch (reason) {
        if (firstError === null) firstError = reason;
      }
    }
  });
  await Promise.all(workers);
  return firstError;
}
