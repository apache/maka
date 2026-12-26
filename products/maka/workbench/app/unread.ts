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

import { descendsFrom } from './sessionNesting.ts';

export type UnreadSessionLike = {
  id: string;
  archived?: boolean;
  hasUnread?: boolean;
  tailMessageId?: string | null;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
  pinned?: boolean;
  groupId?: string | null;
  activity?: 'idle' | 'working' | 'waiting';
};

export type UnreadBotLike = {
  isBot: boolean;
  sessionId?: string | null;
  through: number;
  readThrough: number;
};

export type UnreadSummary<T extends UnreadSessionLike = UnreadSessionLike> = {
  /** Non-archived, non-Bot sessions with unread activity. */
  sessions: readonly T[];
  /** Bot outbox cursor when Bot has unread items. */
  bot: { sessionId: string; through: number } | null;
  /** Total unread count driving both the app badge and sidebar controls. */
  count: number;
};

type SessionLineageLike = {
  id: string;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
};

export function isBotFamilySession(
  session: SessionLineageLike,
  botSessionId: string | null | undefined,
  parents?: ReadonlyMap<string, string | null>,
): boolean {
  if (!botSessionId) return false;
  if (session.id === botSessionId || session.parentSessionId === botSessionId) return true;
  if (session.ancestorIds?.includes(botSessionId)) return true;
  if (!parents || !session.parentSessionId) return false;
  return descendsFrom(session.id, botSessionId, parents, session.ancestorIds);
}

/**
 * Filter app-wide active/unread rows to notification-eligible conversations:
 * root or pinned conversations plus waiting non-Bot children. Bot itself alerts
 * exclusively through its outbox, and Bot workers report back to Bot.
 */
export function filterNotificationSessions<
  T extends SessionLineageLike & {
    archived?: boolean;
    pinned?: boolean;
    activity?: 'idle' | 'working' | 'waiting';
  },
>(sessions: readonly T[], botSessionId: string | null | undefined): T[] {
  const parents = botSessionId
    ? new Map(sessions.map((session) => [session.id, session.parentSessionId ?? null]))
    : undefined;
  return sessions.filter((session) => {
    if (session.archived) return false;
    if (isBotFamilySession(session, botSessionId, parents)) return false;
    return (
      session.parentSessionId == null || session.pinned === true || session.activity === 'waiting'
    );
  });
}

/**
 * Single source of truth for app-wide unread targets shared by the Dock badge
 * and sidebar mark-read actions.
 */
export function collectUnread<T extends UnreadSessionLike>(
  sessions: readonly T[] | null | undefined,
  bot: UnreadBotLike | null | undefined,
): UnreadSummary<T> {
  const botSessionId = bot?.sessionId ?? null;
  const list = sessions ?? [];
  const parents = botSessionId
    ? new Map(list.map((session) => [session.id, session.parentSessionId ?? null]))
    : undefined;
  const unreadSessions: T[] = [];
  for (const session of list) {
    if (session.archived) continue;
    if (isBotFamilySession(session, botSessionId, parents)) continue;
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
  const unreadBot =
    bot && bot.isBot && bot.sessionId && bot.through > bot.readThrough
      ? { sessionId: bot.sessionId, through: bot.through }
      : null;
  return {
    sessions: unreadSessions,
    bot: unreadBot,
    count: unreadSessions.length + (unreadBot ? 1 : 0),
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
