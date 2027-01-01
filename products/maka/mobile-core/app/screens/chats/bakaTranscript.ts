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
import { canThumbnail } from '../../state/documentPreview.ts';
import type { ReplyImageSource } from '../../state/replyImages.ts';

export type BakaOutbox = ServiceMethods['agent']['bakaOutbox']['output'];
type Message = BakaOutbox['messages'][number];

export type BakaPublication = {
  key: string;
  part: string;
  at: Message['at'];
  text: string;
  files?: { items: NonNullable<Message['attachments']>; body: string };
  workerTitle?: string;
  replyToMessageId?: string;
};

export function publicationAttachments(
  items: NonNullable<Message['attachments']>,
  images: readonly ReplyImageSource[],
) {
  if (!images.length) return items;
  const shown = new Set(
    images.flatMap((source) =>
      source.kind === 'artifact' && !source.sessionId ? [source.id] : [],
    ),
  );
  return items.filter((item) => !canThumbnail(item) || !shown.has(item.id));
}

export function retainedBakaPage<T extends { outbox: BakaWindow }>(
  page: T | undefined,
  sessionId: string,
) {
  return page?.outbox.sessionId === sessionId ? page : undefined;
}

export function bakaRows(
  generation: number,
  messages: readonly Pick<
    Message,
    | 'at'
    | 'sequence'
    | 'turnId'
    | 'text'
    | 'choices'
    | 'attachments'
    | 'workerResult'
    | 'replyToMessageId'
  >[],
) {
  const byTurn = new Map<string, BakaPublication[]>();
  for (const message of messages) {
    if (!message.turnId) continue;
    const body = [message.text, message.choices?.prompt].filter(Boolean).join('\n');
    const items = message.attachments;
    if (!body.trim() && !items?.length) continue;
    const rows = byTurn.get(message.turnId) ?? [];
    const worker = message.workerResult;
    rows.push({
      key: bakaRowKey(generation, message.sequence),
      at: message.at,
      part: `baka/${message.sequence}`,
      text: items?.length
        ? [body, ...items.map((item) => item.name)].filter(Boolean).join('\n')
        : body,
      ...(items?.length ? { files: { items, body } } : {}),
      ...(worker && message.replyToMessageId ? { replyToMessageId: message.replyToMessageId } : {}),
      ...(worker ? { workerTitle: worker.title.trim() || worker.sessionId } : {}),
    });
    byTurn.set(message.turnId, rows);
  }
  return byTurn;
}

// A single turn can publish several messages, even while its history row stays visible.
function bakaRowKey(generation: number, sequence: number) {
  return `baka/${generation}/${sequence}`;
}

export function pendingWorkerReply(
  generation: number,
  outbox: Pick<BakaWindow, 'readThrough' | 'messages' | 'firstUnreadWorkerSequence' | 'nextBefore'>,
) {
  const pending = outbox.messages.filter(
    (m) => m.sequence > outbox.readThrough && m.workerResult && m.turnId,
  );
  const message = pending[0];
  if (
    outbox.firstUnreadWorkerSequence != null &&
    message?.sequence !== outbox.firstUnreadWorkerSequence
  )
    return;
  if (message?.turnId)
    return {
      count: pending.length,
      partial: outbox.nextBefore != null && message.sequence + 1 < outbox.nextBefore,
      turnId: message.turnId,
      sequence: message.sequence,
      workerKey: bakaRowKey(generation, message.sequence),
    };
}

export function visibleBakaRead(
  generation: number,
  sessionId: string,
  outbox: Pick<BakaOutbox, 'sessionId' | 'through' | 'readThrough'> &
    Partial<Pick<BakaWindow, 'messages' | 'firstUnreadWorkerSequence'>>,
  visible: readonly { key: string }[],
) {
  const messages = outbox.messages ?? [];
  const worker = pendingWorkerReply(generation, { ...outbox, messages });
  if (outbox.firstUnreadWorkerSequence != null && !worker) return;
  let through = worker?.sequence ?? outbox.through;
  if (worker && worker.sequence > outbox.readThrough + 1) {
    let next = outbox.readThrough + 1;
    for (const m of messages) {
      if (m.sequence < next) continue;
      if (m.sequence !== next) return;
      if (m.sequence === worker.sequence) break;
      if (m.turnId && (m.text.trim() || m.choices?.prompt || m.attachments?.length)) {
        through = m.sequence;
      }
      next++;
    }
  }
  if (
    outbox.sessionId === sessionId &&
    through > outbox.readThrough &&
    visible.some(({ key }) => key === bakaRowKey(generation, through))
  )
    return through;
}

export type BakaWindow = Pick<
  BakaOutbox,
  'sessionId' | 'through' | 'readThrough' | 'messages' | 'nextBefore' | 'firstUnreadWorkerSequence'
>;

// A worker may be earlier than the loaded tail. Fetch one answer independently
// and keep nextBefore anchored to the continuous history window.
export function missingWorkerSequence(page: BakaWindow) {
  const seq = page.firstUnreadWorkerSequence;
  if (seq != null && seq > page.readThrough && !page.messages.some((m) => m.sequence === seq))
    return seq;
}

export function insertWorkerReply(page: BakaWindow, answer: Message): BakaWindow {
  if (!answer.workerResult || answer.sequence !== missingWorkerSequence(page)) return page;
  return { ...page, messages: [...page.messages, answer].sort((a, b) => a.sequence - b.sequence) };
}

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
