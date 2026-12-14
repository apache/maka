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

type BoundaryPage = { items: readonly VisitRow[]; through: number; after?: string | null };
export type BoundaryPosition = Extract<
  HistoryPosition,
  { kind: 'start' | 'around_message' | 'after_message' }
>;

// A posting-only Room can be unread forever. Bound automatic reads even at a fixed cut.
const maxOpeningPages = 4;

export async function locateRoomVisit<Page extends BoundaryPage>(
  session: Pick<AgentSession, 'hasUnread' | 'lastReadMessageId'>,
  rows: readonly VisitRow[],
  startLoaded: boolean,
  through: number,
  placement: RoomPlacement,
  read: (position: BoundaryPosition, through: number) => Promise<Page>,
) {
  const { hasUnread, lastReadMessageId: cursor } = session;
  const boundary = { hasUnread, lastReadMessageId: cursor };
  const mayPlace = placement.current();
  const needsStart = hasUnread && !cursor && !startLoaded && mayPlace;
  if (!needsStart) {
    const plan = roomVisitPlan(boundary, rows, startLoaded, mayPlace);
    if (plan.kind === 'place') return { ...plan, window: null };
    if (plan.kind !== 'fetch') return plan;
  }

  let position: BoundaryPosition = cursor
    ? { kind: 'around_message', messageId: cursor }
    : { kind: 'start' };
  let previous = 0;
  for (let n = 0; n < maxOpeningPages; n++) {
    const page = await placement.read(() => read(position, through));
    if (!page || !placement.current()) break;
    const first = page.items[0];
    const last = page.items.at(-1);
    if (
      page.through !== through ||
      !first ||
      !last ||
      first.sequence <= previous ||
      last.sequence > through ||
      (position.kind === 'after_message' &&
        (first.id === position.messageId || page.after === position.messageId)) ||
      (page.after != null && page.after !== last.id)
    )
      throw new Error('Room history did not advance at the opening snapshot');

    let target: string | undefined;
    if (position.kind === 'after_message') {
      // Everything on a consecutive page is past the captured read boundary.
      target = page.items.find((item) => item.author.kind !== 'human')?.id;
    } else {
      const plan = roomVisitPlan(boundary, page.items, !cursor, true);
      if (plan.kind === 'place') target = plan.target;
    }
    if (target)
      return { kind: 'place', target, window: { anchor: target, page, position } } as const;
    if (page.after == null || last.sequence === through) break;
    // Only a shared message proves that the captured tail continues this page.
    const overlap = rows.findIndex((row) => row.id === last.id);
    if (overlap >= 0 && rows.at(-1)?.sequence === through) {
      const incoming = rows.find((row, index) => index > overlap && row.author.kind !== 'human');
      if (incoming) return { kind: 'place', target: incoming.id, window: null } as const;
      break;
    }
    previous = last.sequence;
    position = { kind: 'after_message', messageId: page.after };
  }
  return { kind: 'none' } as const;
}

export function roomVisitDestination(rows: readonly { key: string }[], target: string) {
  const index = rows.findIndex((row) => row.key === target);
  return index < 0 ? ({ kind: 'latest' } as const) : ({ kind: 'message', index } as const);
}

export type RoomPlacement = ReturnType<typeof roomPlacement>;

export function roomPlacement(current: () => boolean, foreground: () => boolean) {
  let pending: ((allowed: boolean) => void) | undefined;
  const resume = () => {
    // Subscribe even when the history request hasn't finished yet.
    const visible = foreground();
    if (!pending) return;
    const allowed = current();
    if (allowed && !visible) return;
    const run = pending;
    pending = undefined;
    run(allowed);
  };
  const schedule = (run: (allowed: boolean) => void) => {
    pending = run;
    resume();
  };
  return {
    current,
    read<T>(query: () => Promise<T>) {
      return new Promise<T | undefined>((resolve) => {
        schedule((allowed) => resolve(allowed ? query() : undefined));
      });
    },
    schedule(place: () => void) {
      schedule((allowed) => {
        if (allowed) place();
      });
    },
    resume,
  };
}
