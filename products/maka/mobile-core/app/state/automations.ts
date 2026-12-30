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
  AgentScheduleCounts,
  AgentScheduledSummary,
  AgentSchedules,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { hostQuery, watchHost } from '../bridge';
import { activeHostInfo } from './hostPool';

type SchedulePage = Extract<AgentSchedules, { kind: 'page' }>;

const keepRow = (row: AgentScheduledSummary, room: boolean) => Boolean(row.room) === room;

export async function drainSchedulePages(
  rootId: string,
  first: SchedulePage,
  room: boolean,
  active: () => boolean,
): Promise<AgentScheduledSummary[] | null> {
  const merged = new Map<string, AgentScheduledSummary>();
  for (const row of first.tasks) if (keepRow(row, room)) merged.set(row.id, row);
  let cursor = first.nextCursor ?? null;
  while (cursor) {
    const page: AgentSchedules = await hostQuery<AgentSchedules>(
      'agent',
      'schedules',
      {
        kind: 'list',
        cursor,
        expectedRevision: first.revision,
        ...(room ? { room: true } : {}),
      },
      rootId,
      activeHostInfo(rootId)?.generation,
    );
    if (!active()) return null;
    if (page.kind !== 'page') return null;
    for (const row of page.tasks) if (keepRow(row, room)) merged.set(row.id, row);
    cursor = page.nextCursor ?? null;
  }
  return [...merged.values()];
}

export function watchScheduleList(
  rootId: string,
  generation: number,
  room: boolean,
  handlers: {
    onPartial?(
      rows: AgentScheduledSummary[],
      revision: number,
      counts: AgentScheduleCounts | null,
    ): void;
    onRows(
      rows: AgentScheduledSummary[],
      revision: number,
      counts: AgentScheduleCounts | null,
    ): void;
    onError(cause: unknown): void;
  },
): () => void {
  let disposed = false;
  let request = 0;
  const watch = watchHost<AgentSchedules>(
    rootId,
    generation,
    crypto.randomUUID(),
    'watchSchedules',
    { kind: 'list', ...(room ? { room: true } : {}) },
    (page) => {
      if (disposed || page.kind !== 'page') return;
      const current = ++request;
      const counts = page.counts ?? null;
      const first = page.tasks.filter((row) => keepRow(row, room));
      if (!page.nextCursor) {
        handlers.onRows(first, page.revision, counts);
        return;
      }
      handlers.onPartial?.(first, page.revision, counts);
      void drainSchedulePages(rootId, page, room, () => !disposed && current === request).then(
        (rows) => {
          if (rows && !disposed && current === request) {
            handlers.onRows(rows, page.revision, counts);
          }
        },
        (cause) => {
          if (!disposed && current === request) handlers.onError(cause);
        },
      );
    },
    (cause) => {
      if (!disposed) handlers.onError(cause);
    },
  );
  return () => {
    disposed = true;
    request += 1;
    watch();
  };
}
