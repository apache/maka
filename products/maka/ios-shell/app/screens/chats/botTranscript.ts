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

import type { ServiceMethods } from '../../bridge';

export type BotOutbox = ServiceMethods['agent']['botOutbox']['output'];
type Message = BotOutbox['messages'][number];

export function botRows(
  generation: number,
  messages: readonly Pick<Message, 'sequence' | 'turnId' | 'text' | 'choices' | 'attachments'>[],
) {
  const byTurn = new Map<string, { key: string; text: string }[]>();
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
    rows.push({ key: botRowKey(generation, message.sequence), text });
    byTurn.set(message.turnId, rows);
  }
  return byTurn;
}

// A single turn can publish several messages, even while its history row stays visible.
function botRowKey(generation: number, sequence: number) {
  return `bot/${generation}/${sequence}`;
}

export function visibleBotRead(
  generation: number,
  sessionId: string,
  outbox: Pick<BotOutbox, 'sessionId' | 'through' | 'readThrough'>,
  visible: readonly { key: string }[],
) {
  if (
    outbox.sessionId === sessionId &&
    outbox.through > outbox.readThrough &&
    visible.some(({ key }) => key === botRowKey(generation, outbox.through))
  )
    return outbox.through;
}
