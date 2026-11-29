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
import type { AgentWorkerProgress } from '../../../../packages/plugin-sdk/src/index.js';
import type { ObservedState } from './botTranscriptCore';
import type { Host } from './host';
import { createScopedCatalog } from './scopedCatalog';

/**
 * The conversations a Bot created, kept current by the Host's catalog stream. The stream
 * pushes when a worker is created, starts or ends a Turn, waits for the user, is renamed
 * or archived, so nothing is polled. Reads only while `enabled`.
 */
export function createBotWorkers(
  host: Pick<Host, 'query' | 'subscribe'>,
  bot: () => string | null,
  enabled: () => boolean,
) {
  const sessions = createScopedCatalog(host, () => {
    const id = bot();
    return id && enabled() ? { kind: 'children', sessionId: id } : null;
  });
  const progress = signal<ReadonlyMap<string, AgentWorkerProgress>>(new Map());
  const receipts = signal<ReadonlyMap<string, ObservedState>>(new Map());
  effect(() => {
    const parentSessionId = bot();
    progress.set(new Map());
    if (!enabled() || !parentSessionId) return;
    let stopped = false;
    let stream: { close(): Promise<void> } | undefined;
    // Observe only runs seen live. Bound both outstanding receipt lookups and visible receipts.
    const recent = new Map<
      string,
      { state?: ObservedState; timer: ReturnType<typeof setTimeout> }
    >();
    const publish = () =>
      receipts.set(
        new Map(
          [...recent].flatMap(([id, item]) => (item.state ? [[id, item.state] as const] : [])),
        ),
      );
    const forget = (id: string) => {
      const item = recent.get(id);
      if (!item) return;
      clearTimeout(item.timer);
      recent.delete(id);
      publish();
    };
    const removed = async ({ sessionId, runId }: AgentWorkerProgress) => {
      forget(sessionId);
      if (recent.size >= 4) forget(recent.keys().next().value!);
      const item = {
        timer: setTimeout(() => forget(sessionId), 12000),
        state: undefined as ObservedState | undefined,
      };
      recent.set(sessionId, item);
      // Progress ownership can drop just before durable terminal publication.
      for (const delay of [0, 250, 1000]) {
        if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
        if (recent.get(sessionId) !== item) return;
        try {
          const receipt = await host.query('agent', 'execution', { sessionId, runId });
          if (recent.get(sessionId) !== item || receipt.kind !== 'found') return;
          const state = receipt.execution.state;
          if (state.kind === 'completed' || state.kind === 'failed' || state.kind === 'cancelled') {
            item.state = state.kind;
          } else if (state.kind === 'waiting') {
            if (state.waits.some((wait) => wait.kind === 'blocker')) item.state = 'blocked';
            else if (state.authorityUnavailable) item.state = 'awaitingAccess';
            else if (
              state.waits.some((wait) => wait.kind === 'retry' || wait.kind === 'provider_backoff')
            )
              item.state = 'retrying';
          }
          if (item.state) {
            publish();
            return;
          }
        } catch {
          return;
        }
      }
    };
    cleanup(() => {
      stopped = true;
      for (const item of recent.values()) clearTimeout(item.timer);
      recent.clear();
      receipts.set(new Map());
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
              const rows = frame.snapshot
                ? new Map<string, AgentWorkerProgress>()
                : new Map(progress());
              let changed = frame.snapshot;
              for (const id of frame.remove) {
                const row = rows.get(id);
                if (row && rows.delete(id)) {
                  changed = true;
                  void removed(row);
                }
              }
              for (const row of frame.upsert) {
                const prev = rows.get(row.sessionId);
                // A parent stream sequences replacements as well as updates within a run.
                if (!prev || prev.seq < row.seq) {
                  forget(row.sessionId);
                  rows.set(row.sessionId, row);
                  changed = true;
                }
              }
              if (changed) progress.set(rows);
            }
          } finally {
            stream = undefined;
            await opened.close();
          }
        } catch {
          /* The scoped catalog remains available while reconnecting. */
        }
        if (!stopped) {
          progress.set(new Map());
          await new Promise((resolve) => setTimeout(resolve, 2000));
        }
      }
    })();
  });
  return { sessions, progress, receipts };
}
