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

import type {
  AgentScheduledSummary,
  AgentSchedules,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { Host } from './host';

export interface ScheduleListFilter {
  sessionId?: string | null;
  room?: boolean;
}

export interface ScheduleListWatchHandlers {
  onRows(rows: AgentScheduledSummary[], revision: number): void;
  onError(reason: unknown): void;
}

const MAX_RECONNECTS = 5;

type SchedulePage = Extract<AgentSchedules, { kind: 'page' }>;

async function collectScheduleRows(
  host: Host,
  first: SchedulePage,
  filter: ScheduleListFilter,
  active: () => boolean,
  keep?: (row: AgentScheduledSummary) => boolean,
): Promise<AgentScheduledSummary[] | null> {
  const merged = new Map<string, AgentScheduledSummary>();
  const add = (rows: readonly AgentScheduledSummary[]) => {
    for (const row of rows) {
      if (!keep || keep(row)) merged.set(row.id, row);
    }
  };
  add(first.tasks);
  let cursor = first.nextCursor ?? null;
  while (cursor) {
    const next: AgentSchedules = await host.query('agent', 'schedules', {
      kind: 'list',
      cursor,
      expectedRevision: first.revision,
      ...(filter.sessionId ? { sessionId: filter.sessionId } : {}),
      ...(filter.room ? { room: true } : {}),
    });
    if (!active()) return null;
    // Catalog changed mid-pagination; wait for the subscription to deliver the fresh revision.
    if (next.kind !== 'page') return null;
    add(next.tasks);
    cursor = next.nextCursor ?? null;
  }
  return [...merged.values()];
}

/** Stream one schedule list, draining later pages and reconnecting after transient failures. */
export function watchSchedulePages(
  host: Host,
  filter: ScheduleListFilter,
  active: () => boolean,
  handlers: ScheduleListWatchHandlers,
  keep?: (row: AgentScheduledSummary) => boolean,
): () => void {
  let closed = false;
  let subscription: { close(): Promise<void> } | null = null;
  const isActive = () => !closed && active();
  void (async () => {
    let failures = 0;
    while (isActive()) {
      let opened: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchSchedules'>>> | null =
        null;
      let retry = false;
      let failure: unknown = null;
      try {
        opened = await host.subscribe('agent', 'watchSchedules', {
          kind: 'list',
          ...(filter.sessionId ? { sessionId: filter.sessionId } : {}),
          ...(filter.room ? { room: true } : {}),
        });
        if (!isActive()) {
          await opened.close();
          return;
        }
        subscription = opened;
        for (;;) {
          const page = await opened.next();
          if (!isActive()) return;
          if (page === null) {
            failure = new Error('Connection closed.');
            retry = failures < MAX_RECONNECTS;
            break;
          }
          failures = 0;
          if (page.kind !== 'page') continue;
          const rows = await collectScheduleRows(host, page, filter, isActive, keep);
          if (!isActive()) return;
          if (rows === null) continue;
          handlers.onRows(rows, page.revision);
        }
      } catch (reason) {
        if (!isActive()) return;
        failure = reason;
        retry = failures < MAX_RECONNECTS;
      } finally {
        if (subscription === opened) subscription = null;
        await opened?.close().catch(() => {});
      }
      if (!isActive()) return;
      if (!retry) {
        handlers.onError(failure);
        return;
      }
      const delay = 250 * 2 ** failures;
      failures += 1;
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
  })();
  return () => {
    closed = true;
    void subscription?.close();
  };
}

export interface ScheduleCountSnapshot {
  active: number;
  paused: number;
  hasError: boolean;
}

/** Watch the cheap per-conversation active/paused schedule count while the list panel is closed. */
export function watchScheduleCount(
  host: Host,
  sessionId: string,
  active: () => boolean,
  onChange: (count: ScheduleCountSnapshot) => void,
): () => void {
  let closed = false;
  let subscription: { close(): Promise<void> } | null = null;
  const isActive = () => !closed && active();
  void (async () => {
    let failures = 0;
    while (isActive()) {
      let opened: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchSchedules'>>> | null =
        null;
      let retry = false;
      try {
        opened = await host.subscribe('agent', 'watchSchedules', {
          kind: 'session_count',
          sessionId,
        });
        if (!isActive()) {
          await opened.close();
          return;
        }
        subscription = opened;
        for (;;) {
          const msg = await opened.next();
          if (!isActive()) return;
          if (msg === null) {
            retry = failures < MAX_RECONNECTS;
            break;
          }
          failures = 0;
          if (msg.kind !== 'session_count') continue;
          onChange({ active: msg.active, paused: msg.paused, hasError: msg.hasError });
        }
      } catch {
        if (!isActive()) return;
        retry = failures < MAX_RECONNECTS;
      } finally {
        if (subscription === opened) subscription = null;
        await opened?.close().catch(() => {});
      }
      if (!isActive() || !retry) return;
      const delay = 250 * 2 ** failures;
      failures += 1;
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
  })();
  return () => {
    closed = true;
    void subscription?.close();
  };
}
