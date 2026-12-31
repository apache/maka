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

export type NotificationSession = {
  id: string;
  kind?: 'agent' | 'room' | (string & {}) | null;
  activity?: 'idle' | 'working' | 'waiting';
  hasUnread?: boolean;
  tailMessageId?: string | null;
  unreadCount?: number;
  lastRunTerminal?: string | null;
  archived?: boolean;
  muted?: boolean;
};

export type NotificationNotice<S extends NotificationSession = NotificationSession> =
  | { kind: 'waiting' }
  | { kind: 'idle'; terminal?: S['lastRunTerminal']; fallback?: S };

/** Next pending notice for a session row; Rooms only use the Room unread-growth path. */
export function notificationNoticeFor<S extends NotificationSession, N extends { kind: string }>(
  session: S,
  before: S | undefined,
  previous: ReadonlyMap<string, S> | null,
  queued: ReadonlyMap<string, N>,
): NotificationNotice<S> | N | null {
  const { id, activity, hasUnread, tailMessageId, unreadCount, kind } = session;
  if (kind === 'room') {
    if (previous && hasUnread && (unreadCount ?? 0) > (before?.unreadCount ?? 0)) {
      return { kind: 'idle' };
    }
    const carried = queued.get(id);
    if (carried && !(before?.hasUnread && !hasUnread)) return carried;
    return null;
  }
  if (activity === 'waiting' && previous && (!before || before.activity !== activity)) {
    return { kind: 'waiting' };
  }
  if (
    activity === 'idle' &&
    previous &&
    (before?.activity === 'working' ||
      (hasUnread && tailMessageId && tailMessageId !== before?.tailMessageId))
  ) {
    if (session.lastRunTerminal !== 'cancelled') {
      return { kind: 'idle', terminal: session.lastRunTerminal };
    }
    return null;
  }
  const carried = queued.get(id);
  if (
    carried &&
    (before === undefined || before.activity === activity) &&
    (carried.kind === 'waiting' ||
      (session.lastRunTerminal !== 'cancelled' && !(before?.hasUnread && !hasUnread)))
  ) {
    return carried;
  }
  return null;
}

/** Whether a leaving `working` row should emit a turn-completion notice. */
export function shouldCompleteWorkingExit<S extends NotificationSession>(
  before: S,
  seen: ReadonlyMap<string, S>,
  headSessionId: string | null,
  viewing: (id: string) => boolean,
): boolean {
  return !(
    before.kind === 'room' ||
    before.activity !== 'working' ||
    before.archived ||
    before.muted ||
    seen.has(before.id) ||
    before.id === headSessionId ||
    viewing(before.id)
  );
}
