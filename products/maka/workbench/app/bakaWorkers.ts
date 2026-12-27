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

import { cleanup, effect, signal } from 'nsh';
import type {
  AgentSession,
  AgentWorkerProgress,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { ObservedState } from './bakaTranscriptCore';
import type { Host } from './host';
import { trackWorkerProgress } from './workerProgress';
import { createScopedCatalog } from './scopedCatalog';

/**
 * The conversations a Baka created, kept current by the Host's catalog stream. The stream
 * pushes when a worker is created, starts or ends a Turn, waits for the user, is renamed
 * or archived, so nothing is polled. Reads only while `enabled`.
 */
export function createBakaWorkers(
  host: Pick<Host, 'query' | 'subscribe'>,
  baka: () => string | null,
  enabled: () => boolean,
  selected?: () => string | null,
) {
  const activeSessions = createScopedCatalog(
    host,
    () => {
      const id = baka();
      return id && enabled() ? { kind: 'children', sessionId: id } : null;
    },
    { filter: 'active' },
  );
  const progress = signal<ReadonlyMap<string, AgentWorkerProgress>>(new Map());
  const receipts = signal<ReadonlyMap<string, ObservedState>>(new Map());
  const selectedWorker = signal<AgentSession | null>(null);
  const lastSeen = new Map<string, AgentSession>();
  let lookupToken = 0;
  effect(() => {
    const bakaId = baka();
    const selectedId = selected?.() ?? null;
    if (!enabled() || !bakaId || !selectedId || selectedId === bakaId) {
      selectedWorker.set(null);
      return;
    }
    const live = activeSessions();
    if (live.some((row) => row.id === selectedId) || lastSeen.has(selectedId)) {
      if (selectedWorker()?.id !== selectedId) selectedWorker.set(null);
      return;
    }
    if (selectedWorker()?.id === selectedId) return;
    selectedWorker.set(null);
    const token = ++lookupToken;
    void (async () => {
      try {
        const meta = await host.query('agent', 'sessionMetadata', { sessionIds: [selectedId] });
        if (lookupToken !== token) return;
        const item = meta.sessions.find((row) => row.id === selectedId);
        if (!item || item.archived || item.parentSessionId !== bakaId) return;
        const page = await host.query('agent', 'list', {
          kind: 'agent',
          filter: 'all',
          includeArchived: false,
          scope: { kind: 'children', sessionId: bakaId },
          position: { kind: 'at', cursor: selectedId },
        });
        if (lookupToken !== token) return;
        const found = page.sessions.find((row) => row.id === selectedId) ?? null;
        if (found && !found.archived) selectedWorker.set(found);
      } catch {
        // Non-fatal if the worker was removed or unavailable.
      }
    })();
  });
  const sessions = () => {
    const live = activeSessions();
    const activeReceipts = receipts();
    const selectedId = selected?.() ?? null;
    const fetchedSelected = selectedWorker();
    const byId = new Map<string, AgentSession>();
    for (const row of live) {
      lastSeen.set(row.id, row);
      byId.set(row.id, row);
    }
    const keepIds = new Set<string>(byId.keys());
    for (const id of activeReceipts.keys()) {
      keepIds.add(id);
      if (!byId.has(id)) {
        const cached = lastSeen.get(id);
        if (cached) byId.set(id, { ...cached, activity: 'idle' });
      }
    }
    if (selectedId) {
      keepIds.add(selectedId);
      if (!byId.has(selectedId)) {
        const cached = lastSeen.get(selectedId);
        if (cached) {
          byId.set(selectedId, { ...cached, activity: 'idle' });
        } else if (fetchedSelected && fetchedSelected.id === selectedId) {
          byId.set(selectedId, fetchedSelected);
        }
      }
    }
    for (const id of lastSeen.keys()) {
      if (!keepIds.has(id)) lastSeen.delete(id);
    }
    return [...byId.values()];
  };
  effect(() => {
    const parentSessionId = baka();
    progress.set(new Map());
    if (!enabled() || !parentSessionId) return;
    let stopped = false;
    let stream: { close(): Promise<void> } | undefined;
    const tracker = trackWorkerProgress(
      (run) => host.query('agent', 'execution', run),
      (rows) => progress.set(rows),
      (rows) => receipts.set(rows),
    );
    cleanup(() => {
      stopped = true;
      tracker.reset();
      lastSeen.clear();
      void stream?.close().catch(() => {});
    });
    void (async () => {
      while (!stopped) {
        try {
          const opened = await host.subscribe('agent', 'watchWorkerProgress', { parentSessionId });
          stream = opened;
          try {
            while (!stopped) {
              const frame = await opened.next();
              if (stopped || !frame) break;
              tracker.accept(frame);
            }
          } finally {
            stream = undefined;
            await opened.close();
          }
        } catch {
          /* The scoped catalog remains available while reconnecting. */
        }
        if (!stopped) {
          tracker.clearProgress();
          await new Promise((resolve) => setTimeout(resolve, 2000));
        }
      }
    })();
  });
  return { sessions, activeSessions, progress, receipts };
}
