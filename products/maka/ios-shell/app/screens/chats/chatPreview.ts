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

import {
  formatRoomPreviewText,
  roomAuthorSession,
  roomMemberId,
} from '../../../../workbench/app/roomMessage.ts';
import type { AgentHistoryPage } from '../../bridge';
import type { RoomMember } from '../../state/sessions';

type MenuPreview = { visible: boolean; revision: number };

export function updateMenuPreview(
  state: MenuPreview,
  event: 'show' | 'hide' | 'refresh',
): MenuPreview {
  if (event === 'refresh')
    return state.visible ? { visible: true, revision: state.revision + 1 } : state;
  return { visible: event === 'show', revision: state.revision };
}

export interface PreviewMessage {
  id: string;
  sender: 'You' | 'Maka' | 'Agent' | { name: string };
  text: string;
}

export function recentMessages(
  page: AgentHistoryPage,
  members: readonly RoomMember[] = [],
): PreviewMessage[] {
  const messages: PreviewMessage[] = [];
  const add = (id: string, sender: PreviewMessage['sender'], body: string) => {
    let text = '';
    let count = 0;
    for (const point of formatRoomPreviewText(body)) {
      text += point;
      if (++count === 512) break;
    }
    if (text) messages.push({ id, sender, text });
  };
  if (page.kind === 'room') {
    const { items } = page.page;
    for (let i = items.length - 1; i >= 0 && messages.length < 3; i--) {
      const message = items[i];
      if (message.deletedAt == null) {
        const author = roomAuthorSession(message);
        const member = members.find((item) => roomMemberId(item) === author);
        const sender = author === null ? 'You' : member ? { name: member.title } : 'Agent';
        add(
          message.id,
          sender,
          message.content.text.trim()
            ? message.content.text
            : message.content.attachments[0]?.name || '',
        );
      }
    }
  } else {
    for (let i = page.chunks.length - 1; i >= 0 && messages.length < 3; i--) {
      let chunk = page.chunks[i];
      if (
        chunk.field !== 'body' ||
        chunk.tool ||
        chunk.work ||
        chunk.sourceCitation ||
        (chunk.role !== 'assistant' && (chunk.role !== 'user' || chunk.origin))
      )
        continue;
      const fragments = [chunk.text];
      // History keeps origin, sourceCitation, tool and work on every fragment;
      // attachment descriptors are only on the first one.
      while (chunk.offset > 0 && i > 0) {
        const previous = page.chunks[i - 1];
        if (
          previous.field !== chunk.field ||
          JSON.stringify(previous.position) !== JSON.stringify(chunk.position) ||
          JSON.stringify(previous.order) !== JSON.stringify(chunk.order)
        )
          break;
        i--;
        chunk = previous;
        fragments.push(chunk.text);
      }
      const body = fragments.reverse().join('');
      if (chunk.role === 'user')
        add(String(i), 'You', body.trim() ? body : chunk.attachments?.[0]?.name || '');
      else add(String(i), 'Maka', body);
    }
  }
  return messages.reverse();
}
