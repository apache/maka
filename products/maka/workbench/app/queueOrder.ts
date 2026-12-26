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
  AgentQueue,
  AgentQueueAction,
  AgentQueueEntry,
} from '../../../../packages/plugin-sdk/src/index.js';

export type QueueMove = { messageId: string; direction: -1 | 1; revision: number };

export function visibleQueuedEntries(
  queue: AgentQueue | null | undefined,
): readonly AgentQueueEntry[] {
  return (
    queue?.entries.filter(
      (entry) => (entry.kind === 'followup' || entry.kind === 'held') && entry.origin == null,
    ) ?? []
  );
}

export function queueOrder(queue: AgentQueue | null | undefined) {
  const entries = queue?.entries.filter((entry) => entry.kind === 'followup') ?? [];
  const indices = new Map<string, number>();
  for (const [index, entry] of entries.entries()) {
    if (entry.origin == null) indices.set(entry.messageId, index);
  }
  const canMove = (messageId: string, direction: -1 | 1) => {
    const index = indices.get(messageId);
    if (index === undefined) return false;
    const neighbor = entries[index + direction];
    return neighbor !== undefined && neighbor.origin == null;
  };
  const move = ({
    messageId,
    direction,
    revision,
  }: QueueMove): Extract<AgentQueueAction, { kind: 'reorder' }> | null => {
    if (revision !== queue?.revision || !canMove(messageId, direction)) return null;
    const from = indices.get(messageId)!;
    const to = from + direction;
    const messageIds: [string, ...string[]] = [entries[0].messageId];
    for (let i = 1; i < entries.length; i++) messageIds.push(entries[i].messageId);
    [messageIds[from], messageIds[to]] = [messageIds[to], messageIds[from]];
    return { kind: 'reorder', messageIds };
  };
  return { canMove, move };
}
