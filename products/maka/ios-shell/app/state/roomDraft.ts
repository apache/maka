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
  extractInlineMentionIds,
  formatRoomPreviewText,
  roomAuthorSession,
  roomDeliveryReasonKey,
  roomInlineSegments,
} from '../../../workbench/app/roomMessage.ts';
import type { AgentRoomMessage } from '../bridge';

export interface RoomReply {
  id: string;
  sender: string | null;
  preview: string;
}

export function roomText(text: string) {
  if (!text.includes('maka://')) return text;
  return text
    .split('\n')
    .map(
      (line) =>
        roomInlineSegments(line)
          ?.map((part) => (part.kind === 'mention' ? part.label : part.text))
          .join('') ?? line,
    )
    .join('\n');
}

export function roomReply(message: AgentRoomMessage): RoomReply {
  const text =
    formatRoomPreviewText(message.content.text) || message.content.attachments[0]?.name || '';
  return { id: message.id, sender: roomAuthorSession(message), preview: text.slice(0, 160) };
}

export function roomAddress(roomId: string, text: string, reply?: RoomReply) {
  const mentions = new Set(extractInlineMentionIds(text));
  if (reply?.sender) mentions.add(reply.sender);
  mentions.delete(roomId);
  return { mentions: [...mentions], replyTo: reply?.id ?? null };
}

// A post is already in the Room even when an individual recipient rejected it.
export function roomDeliveryNotices(states: AgentRoomMessage['deliveryStates']) {
  const notices = [];
  for (const state of states ?? []) {
    if (state.kind === 'waiting' || state.kind === 'failed') {
      notices.push(state);
    } else if (state.kind === 'rejected') {
      const reason = roomDeliveryReasonKey(state.reason);
      if (reason !== 'Reason self mention')
        notices.push({
          kind: state.kind,
          sessionId: state.sessionId,
          reason: reason ?? 'Rejected',
        } as const);
    }
  }
  return notices;
}
