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

import { cleanup, effect, Notifications, untracked } from 'nsh';
import { Window } from 'nsh/desktop';
import type { Output } from './host';
import type { BrowserSession } from './browsing';
import { ownTitleBar } from './chrome';
import { tr } from './locale';
import { sessionStatusCaption } from './sessionStatus';

export type BotHead = Pick<
  Output<'agent', 'watchBotOutbox'>,
  'sessionId' | 'through' | 'readThrough' | 'preview' | 'enabled' | 'isBot'
>;
type Notice = { title: string; body: string };

/** Mount once in the desktop's main window. Other surfaces contribute to viewing(). */
export function watchNotifications(props: {
  sessions(): readonly BrowserSession[] | null;
  bot(): BotHead | null;
  viewing(sessionId: string): boolean;
  open(sessionId: string): void;
}) {
  if (!ownTitleBar) return;
  let seen: Map<string, BrowserSession> | null = null;
  let connected = false;
  let lastBot: BotHead | null = null;
  let pending = new Map<string, Notice>();
  let badge: number | undefined;
  let checking = false;
  cleanup(() => pending.clear());
  cleanup(
    Notifications.on('press', ({ id }) => {
      Window.get('main')?.focus();
      props.open(id);
    }),
  );

  async function deliver() {
    checking = true;
    try {
      if ((await Notifications.permission()) !== 'granted') return;
      for (const [id, notice] of pending) {
        if (props.viewing(id)) continue;
        void Notifications.show({ id, ...notice, silent: false }).catch((reason) =>
          console.warn('Could not show notification:', reason),
        );
      }
    } catch (reason) {
      console.warn('Could not check notification permission:', reason);
    } finally {
      pending.clear();
      checking = false;
    }
  }

  effect(() => {
    const head = props.bot();
    if (!head) {
      pending.clear();
      seen = null;
      connected = false;
      return;
    }
    const sessions = props.sessions();
    const previous = seen;
    const queued = pending;
    seen = sessions ? new Map() : null;
    pending = new Map();
    let unread = 0;
    for (const session of sessions ?? []) {
      const { id, activity, hasUnread, tailMessageId } = session;
      if (id === head.sessionId || session.archived) continue;
      const before = previous?.get(id);
      seen!.set(id, session);
      if (hasUnread) unread++;
      if (props.viewing(id)) continue;
      const waitingChild = !before && previous && (session.branch?.side || session.parentSessionId);
      const title = session.title || tr('Untitled conversation');
      if (activity === 'waiting' && (waitingChild || (before && before.activity !== activity))) {
        pending.set(id, { title, body: sessionStatusCaption.waiting });
      } else if (
        activity === 'idle' &&
        previous &&
        (before?.activity === 'working' ||
          (hasUnread && tailMessageId && tailMessageId !== before?.tailMessageId))
      ) {
        pending.set(id, { title, body: tr('Turn finished') });
      } else if (
        before?.activity === activity &&
        queued.has(id) &&
        !(before.hasUnread && !hasUnread)
      ) {
        pending.set(id, { title, body: queued.get(id)!.body });
      }
    }

    const prior = lastBot && lastBot.sessionId === head.sessionId ? lastBot : null;
    const through = Math.max(prior?.through ?? 0, head.through);
    const readThrough = Math.max(prior?.readThrough ?? 0, head.readThrough);
    if (head.isBot && head.sessionId && through > readThrough) {
      unread++;
      if (head.enabled && !props.viewing(head.sessionId)) {
        if (connected && head.through > (prior?.through ?? 0)) {
          pending.set(head.sessionId, { title: tr('Maka Bot'), body: head.preview });
        } else if (queued.has(head.sessionId)) {
          pending.set(head.sessionId, queued.get(head.sessionId)!);
        }
      }
    }
    connected = true;
    lastBot = { ...head, through, readThrough };
    if (sessions && badge !== unread) {
      badge = unread;
      void Notifications.setBadge(unread).catch((reason) =>
        console.warn('Could not set badge:', reason),
      );
    }
    if (pending.size && !checking) untracked(() => void deliver());
  });
}
