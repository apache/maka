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
import type { AgentRoomMessage, AgentSession } from '../bridge';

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

// Native list visibility includes the area underneath the floating composer.
// For a row taller than the viewport require its ending, not just its first lines.
export function roomTailExposed(top: number, bottom: number, rowTop: number, rowHeight: number) {
  const end = rowTop + rowHeight;
  return rowHeight > 0 && end <= bottom && end - Math.min(rowHeight, 44) >= top;
}
