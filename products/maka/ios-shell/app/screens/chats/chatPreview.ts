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

import type { AgentHistoryPage } from '../../bridge';

export interface PreviewMessage {
  id: string;
  sender: 'You' | 'Assistant' | 'Agent';
  text: string;
}

export function recentMessages(page: AgentHistoryPage): PreviewMessage[] {
  const messages: PreviewMessage[] = [];
  const add = (id: string, sender: PreviewMessage['sender'], body: string) => {
    const text = body.slice(0, 512).replace(/\s+/g, ' ').trim();
    if (text) messages.push({ id, sender, text });
  };
  if (page.kind === 'room') {
    const { items } = page.page;
    for (let i = items.length - 1; i >= 0 && messages.length < 3; i--) {
      const message = items[i];
      if (message.deletedAt == null)
        add(message.id, message.author.kind === 'human' ? 'You' : 'Agent', message.content.text);
    }
  } else {
    for (let i = page.chunks.length - 1; i >= 0 && messages.length < 3; i--) {
      const chunk = page.chunks[i];
      if (
        chunk.offset ||
        chunk.field !== 'body' ||
        chunk.tool ||
        chunk.work ||
        chunk.sourceCitation
      )
        continue;
      if (chunk.role === 'user' && !chunk.origin) add(String(i), 'You', chunk.text);
      if (chunk.role === 'assistant') add(String(i), 'Assistant', chunk.text);
    }
  }
  return messages.reverse();
}
