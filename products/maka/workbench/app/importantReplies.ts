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
import { errorMessage } from './text';
import { toast } from './toastStore';

function report(reason: unknown) {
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
    let stream: Subscription | undefined;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const watch = async () => {
      const opened = await host.subscribe('agent', 'watchStarredReplies', { sessionId });
      if (!alive) return opened.close();
      stream = opened;
      try {
        while (alive) {
          const next: AgentStarredReplies | null = await opened.next();
          if (!alive) return;
          if (next === null) throw new Error('Starred reply subscription closed');
          page.set(next);
        }
      } finally {
        if (stream === opened) {
          stream = undefined;
          await opened.close();
        }
      }
    };
    const connect = () => {
      void watch().catch((reason) => {
        if (!alive) return;
        report(reason);
        retry = setTimeout(connect, 2000);
      });
    };
    connect();
    return () => {
      alive = false;
      clearTimeout(retry);
      if (stream) {
        void stream.close().catch(report);
        stream = undefined;
      }
    };
  });
  const set = async (position: HistoryRowAddress, starred: boolean) => {
    if (pending()) return;
    pending.set(true);
    try {
      await write(position, starred);
    } catch (reason) {
      report(reason);
    } finally {
      pending.set(false);
    }
  };
  return {
    ready: () => page() !== null && !pending(),
    latestByTurn: () => index().latest,
    latest: (key: string) => index().latest.get(key)?.position,
    has: (position: HistoryRowAddress) => index().rows.has(historyRowKey(position)),
    set,
  };
}

export type ImportantReplies = ReturnType<typeof useImportantReplies>;
