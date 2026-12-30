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

import type { AgentHistoryChunk, ServiceMethods } from '../../bridge';

export type BakaOutbox = ServiceMethods['agent']['bakaOutbox']['output'];
type Message = BakaOutbox['messages'][number];

export type BakaPublication = { key: string; part: string; text: string };

export function bakaRows(
  generation: number,
  messages: readonly Pick<Message, 'sequence' | 'turnId' | 'text' | 'choices' | 'attachments'>[],
) {
  const byTurn = new Map<string, BakaPublication[]>();
  for (const message of messages) {
    if (!message.turnId) continue;
    const text = [
      message.text,
      message.choices?.prompt,
      ...(message.attachments ?? []).map((item) => item.name),
    ]
      .filter(Boolean)
      .join('\n');
    if (!text.trim()) continue;
    const rows = byTurn.get(message.turnId) ?? [];
    rows.push({
      key: bakaRowKey(generation, message.sequence),
      part: `baka/${message.sequence}`,
      text,
    });
    byTurn.set(message.turnId, rows);
  }
  return byTurn;
}

// A single turn can publish several messages, even while its history row stays visible.
function bakaRowKey(generation: number, sequence: number) {
  return `baka/${generation}/${sequence}`;
}

export function visibleBakaRead(
  generation: number,
  sessionId: string,
  outbox: Pick<BakaOutbox, 'sessionId' | 'through' | 'readThrough'>,
  visible: readonly { key: string }[],
) {
  if (
    outbox.sessionId === sessionId &&
    outbox.through > outbox.readThrough &&
    visible.some(({ key }) => key === bakaRowKey(generation, outbox.through))
  )
    return outbox.through;
}

export type BakaWindow = Pick<
  BakaOutbox,
  'sessionId' | 'through' | 'readThrough' | 'messages' | 'nextBefore'
>;

type HistoryAnchor = Pick<AgentHistoryChunk, 'timestamp' | 'turnId'> & {
  position: Pick<AgentHistoryChunk['position'], 'kind'>;
  timing?: { startedAt: number } | null;
};

export function bakaBefore(page: BakaWindow, history: readonly HistoryAnchor[]) {
  const before = page.nextBefore;
  if (before == null) return;
  const edge = page.messages.find((message) => message.sequence === before)!;
  for (const row of history) {
    if (row.position.kind !== 'live') continue;
    if (
      (edge.turnId && row.turnId === edge.turnId) ||
      (row.timestamp != null && row.timestamp <= edge.at) ||
      (row.timing && row.timing.startedAt <= edge.at)
    )
      return before;
  }
}

export function watchBakaTail(
  previous: BakaWindow | undefined,
  tail: BakaWindow,
  history: readonly HistoryAnchor[],
): BakaWindow {
  const first = tail.messages[0];
  if (
    !previous ||
    previous.sessionId !== tail.sessionId ||
    !first ||
    bakaBefore(tail, history) == null
  )
    return tail;
  const end = previous.messages.at(-1);
  if (!end) return tail;
  // A coalesced watch can skip a whole page. Keep the old rows anchored while
  // paging backwards from the new tail, not from the far side of the gap.
  const overlap = end.sequence >= first.sequence;
  const cut = overlap
    ? previous.messages.findLastIndex((m) => m.sequence < first.sequence) + 1
    : previous.messages.length;
  return {
    ...tail,
    nextBefore: overlap ? previous.nextBefore : tail.nextBefore,
    messages: [...previous.messages.slice(0, cut), ...tail.messages],
  };
}

export function prependBakaPage(
  current: BakaWindow,
  before: number,
  older: BakaWindow,
): BakaWindow {
  if (current.sessionId !== older.sessionId || current.nextBefore !== before) return current;
  const first = older.messages[0];
  if (
    !first ||
    older.messages.at(-1)!.sequence >= before ||
    (older.nextBefore != null && older.nextBefore !== first.sequence)
  )
    throw new Error('Baka outbox cursor did not advance');
  const boundary = current.messages.findIndex((m) => m.sequence === before);
  const cut = current.messages.findIndex((m) => m.sequence >= first.sequence);
  return {
    ...current,
    nextBefore: older.nextBefore,
    messages: [
      ...current.messages.slice(0, cut),
      ...older.messages,
      ...current.messages.slice(boundary),
    ],
  };
}
