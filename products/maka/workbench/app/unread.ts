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
  archived: boolean;
  hasUnread: boolean;
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
};

export type UnreadBotLike = {
  isBot: boolean;
  sessionId?: string | null;
  through: number;
  readThrough: number;
};

export type UnreadSummary<T extends UnreadSessionLike = UnreadSessionLike> = {
  /** Non-archived, non-Bot (and non-Bot-descendant) sessions with unread activity. */
  sessions: readonly T[];
  /** Bot outbox cursor when Bot has unread items. */
  bot: { sessionId: string; through: number } | null;
  /** Total unread count driving both the app badge and sidebar controls. */
  count: number;
};

/**
 * Single source of truth for app-wide unread targets shared by the Dock badge
 * and sidebar mark-read actions.
 */
export function collectUnread<T extends UnreadSessionLike>(
  sessions: readonly T[] | null | undefined,
  bot: UnreadBotLike | null | undefined,
): UnreadSummary<T> {
  const list = sessions ?? [];
  const botSessionId = bot?.sessionId || null;
  // Index every provided row (including read/archived rows) before filtering so
  // multi-hop Bot descendants still resolve when Bot itself is absent from sessions.
  const parents =
    botSessionId !== null
      ? new Map<string, string | null>(
          list.map((session) => [session.id, session.parentSessionId ?? null]),
        )
      : null;
  const unreadSessions: T[] = [];
  for (const session of list) {
    if (session.archived) continue;
    if (
      botSessionId !== null &&
      parents !== null &&
      (session.id === botSessionId ||
        descendsFrom(session.id, botSessionId, parents, session.ancestorIds))
    ) {
      continue;
    }
    if (session.hasUnread) unreadSessions.push(session);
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
