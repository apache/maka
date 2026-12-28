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

import type { AgentQueue } from '../bridge';
import { trimHostWhitespace } from '../hostText.ts';
import type { ComposerSend } from './chat';
import { sessionMentions } from './sessionMentions.ts';

export function indexSteers(
  queue: AgentQueue | undefined,
  generation: number | undefined,
  rootId: string,
  sessionId: string,
  epoch: number,
) {
  const steers = new Map<string, { preview: string; menuKey: string }>();
  if (queue && generation !== undefined) {
    for (const { kind, origin, messageId, preview } of queue.entries) {
      if (kind === 'steering' && origin == null)
        steers.set(messageId, {
          preview,
          menuKey: JSON.stringify([
            rootId,
            sessionId,
            epoch,
            generation,
            queue.revision,
            messageId,
          ]),
        });
    }
  }
  return steers;
}

export function pendingSendBubble(send: ComposerSend, steers: ReturnType<typeof indexSteers>) {
  if (send.state === 'queued' && send.delivery === 'steer') {
    const steer = steers.get(send.messageId);
    if (steer) return steer;
  }
  const { draft } = send;
  const preview =
    trimHostWhitespace(sessionMentions(draft.input.text).text) ||
    draft.quotes[0]?.reference.text ||
    draft.links[0]?.title ||
    '';
  return { preview, menuKey: undefined };
}

export async function copySteerIfCurrent(
  key: string,
  currentKey: () => string | undefined,
  read: () => Promise<{ message: string } | null>,
  copy: (message: string) => void,
) {
  if (currentKey() !== key) return;
  const message = await read();
  if (message && currentKey() === key) copy(message.message);
}
