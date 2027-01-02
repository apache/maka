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

import { computed, effect, signal } from 'nsh';
import type {
  AgentStarredReplies,
  AgentStarredReply,
  HistoryRowAddress,
} from '../../../../packages/plugin-sdk/src/index.js';
import { historyRowKey, historyTurnKey, type Subscription } from './history';
import type { Host } from './host';
import { tr } from './locale';
import { isTransientHistoryReadError } from './sessionScrollPositionCore';
import { errorMessage, isObservationCancelled } from './text';
import { toast } from './toastStore';

const RECONNECT_DELAYS_MS = [250, 500, 1000, 2000, 4000] as const;

function report(reason: unknown) {
  if (isObservationCancelled(reason) || isTransientHistoryReadError(reason)) return;
  toast.show({
    id: 'message.important',
    tone: 'danger',
    message: tr('Could not update important replies.'),
    details: { text: errorMessage(reason) },
  });
}

export function useImportantReplies(
  host: Host,
  sessionId: string,
  enabled: () => boolean,
  write: (position: HistoryRowAddress, starred: boolean) => Promise<void>,
) {
  const page = signal<AgentStarredReplies | null>(null);
  const pending = signal(false);
  const index = computed(() => {
    const latest = new Map<string, AgentStarredReply>();
    const rows = new Set<string>();
    for (const reply of page()?.replies ?? []) {
      const key = historyTurnKey(reply);
      if (!key) throw new Error('A starred reply has no source turn identity.');
      latest.set(key, reply);
      rows.add(historyRowKey(reply.position));
    }
    return { latest, rows };
  });
  effect(() => {
    if (!enabled()) {
      page.set(null);
      return;
    }
    let alive = true;
    let retries = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stream: Subscription | undefined;
    const active = () => alive && enabled();
    const close = () => {
      const opened = stream;
      stream = undefined;
      if (opened)
        void opened
          .close()
          .catch((reason) => console.warn('Starred reply observer cleanup failed:', reason));
    };
    const watch = async () => {
      if (!active()) return;
      try {
        const opened = await host.subscribe('agent', 'watchStarredReplies', { sessionId });
        stream = opened;
        while (active()) {
          const next: AgentStarredReplies | null = await opened.next();
          if (!active()) return;
          if (next === null) break;
          retries = 0;
          page.set(next);
        }
      } catch (reason) {
        if (active()) console.warn('Starred reply subscription failed:', reason);
      } finally {
        close();
      }
      if (!active()) return;
      page.set(null);
      const delay = RECONNECT_DELAYS_MS[retries++];
      if (delay === undefined) {
        console.warn('Starred reply subscription reached its retry limit.');
        return;
      }
      timer = setTimeout(() => void watch(), delay);
    };
    void watch();
    return () => {
      alive = false;
      clearTimeout(timer);
      close();
    };
  });
  const ready = () => enabled() && page() !== null && !pending();
  const set = async (position: HistoryRowAddress, starred: boolean) => {
    if (!ready()) return;
    pending.set(true);
    try {
      await write(position, starred);
    } catch (reason) {
      if (enabled()) report(reason);
    } finally {
      pending.set(false);
    }
  };
  return {
    ready,
    latestByTurn: () => index().latest,
    latest: (key: string) => index().latest.get(key)?.position,
    has: (position: HistoryRowAddress) => index().rows.has(historyRowKey(position)),
    set,
  };
}

export type ImportantReplies = ReturnType<typeof useImportantReplies>;
