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

import { resolveRoomVisit } from '../../../workbench/app/timelineMarksCore.ts';
import type { AgentRoomMessage, AgentSession, HistoryPosition } from '../bridge';

type VisitRow = Pick<AgentRoomMessage, 'id' | 'sequence'> & {
  author: Pick<AgentRoomMessage['author'], 'kind'>;
};

export function roomVisitPlan(
  session: Pick<AgentSession, 'hasUnread' | 'lastReadMessageId'>,
  rows: readonly VisitRow[],
  startLoaded: boolean,
  mayPlace: boolean,
) {
  if (!session.hasUnread) return { kind: 'none' } as const;
  const plan = resolveRoomVisit({
    boundary: session.lastReadMessageId
      ? { kind: 'message', id: session.lastReadMessageId }
      : { kind: 'start' },
    messages: rows.map(({ id, sequence, author }) => ({
      id,
      sequence,
      own: author.kind === 'human',
    })),
    startLoaded,
    mayPlace,
  });
  if (plan.kind !== 'line') return plan;
  const target = rows.find((row) => row.sequence > plan.readSeq && row.author.kind !== 'human');
  return { kind: 'line', target: target?.id } as const;
}

type BoundaryPage = { items: readonly VisitRow[] };
export type BoundaryPosition = Extract<HistoryPosition, { kind: 'start' | 'around_message' }>;

export async function locateRoomVisit<Page extends BoundaryPage>(
  session: Pick<AgentSession, 'hasUnread' | 'lastReadMessageId'>,
  rows: readonly VisitRow[],
  startLoaded: boolean,
  mayPlace: boolean,
  read: (position: BoundaryPosition) => Promise<Page>,
) {
  const { hasUnread, lastReadMessageId: cursor } = session;
  const boundary = { hasUnread, lastReadMessageId: cursor };
  const needsStart = hasUnread && !cursor && !startLoaded && mayPlace;
  if (!needsStart) {
    const plan = roomVisitPlan(boundary, rows, startLoaded, mayPlace);
    if (plan.kind === 'place') return { ...plan, window: null };
    if (plan.kind !== 'fetch') return plan;
  }

  // Resolve against this page alone: the tail need not overlap it.
  const page = await read(
    cursor ? { kind: 'around_message', messageId: cursor } : { kind: 'start' },
  );
  const found = roomVisitPlan(boundary, page.items, !cursor, true);
  if (found.kind !== 'place') return { kind: 'none' } as const;
  return { ...found, window: { anchor: cursor ?? found.target, page } };
}

export function roomPlacement(current: () => boolean, foreground: () => boolean) {
  let pending: (() => void) | undefined;
  const resume = () => {
    // Subscribe even when the history request hasn't finished yet.
    if (!foreground() || !pending) return;
    const place = pending;
    pending = undefined;
    if (current()) place();
  };
  return {
    schedule(place: () => void) {
      pending = place;
      resume();
    },
    resume,
  };
}
