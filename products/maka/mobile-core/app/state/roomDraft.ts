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
  roomMemberId,
} from '../../../workbench/app/roomMessage.ts';
import type { AgentHistoryPage, AgentRoomMessage } from '../bridge';
import type { RoomMember } from './sessions';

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

export function roomAddress(
  roomId: string,
  text: string,
  reply: RoomReply | undefined,
  members: readonly Pick<RoomMember, 'sessionId' | 'rootId'>[],
) {
  const mentions = new Set(extractInlineMentionIds(text));
  if (reply?.sender && members.some((member) => roomMemberId(member) === reply.sender))
    mentions.add(reply.sender);
  mentions.delete(roomId);
  return { mentions: [...mentions], replyTo: reply?.id ?? null };
}

export function historyRoomParticipants(
  messages: readonly AgentRoomMessage[],
  participants: readonly RoomMember[],
): RoomMember[] {
  const ids = new Set<string>();
  for (const message of messages) {
    const sender = roomAuthorSession(message);
    if (sender) ids.add(sender);
    for (const mention of message.mentions ?? []) ids.add(mention);
    for (const delivery of message.deliveryStates ?? []) ids.add(delivery.sessionId);
  }
  return participants.filter((member) => ids.has(roomMemberId(member)));
}

export function mergeRoomParticipants(
  previous: readonly RoomMember[],
  current: readonly RoomMember[],
): RoomMember[] {
  const members = new Map(previous.map((member) => [roomMemberId(member), member]));
  for (const member of current) members.set(roomMemberId(member), member);
  return [...members.values()];
}

type RoomPage = Extract<AgentHistoryPage, { kind: 'room' }>['page'];

export function refreshRoomWindow(loaded: RoomPage, page: RoomPage): RoomPage {
  const first = page.items[0];
  if (!first || !loaded.items.length || loaded.items[0].sequence >= first.sequence) return page;
  const older = loaded.items.filter((item) => item.sequence < first.sequence);
  return {
    ...page,
    items: [...older, ...page.items],
    before: loaded.before,
    participants: mergeRoomParticipants(loaded.participants ?? [], page.participants ?? []),
  };
}

// A post is already in the Room even when an individual recipient rejected it.
export function roomDeliveryNotices(states: AgentRoomMessage['deliveryStates']) {
  const notices = [];
  for (const state of states ?? []) {
    if (state.kind === 'waiting' || state.kind === 'failed') {
      notices.push(state);
    } else if (state.kind === 'stopped') {
      notices.push({ kind: 'stopped', sessionId: state.sessionId } as const);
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

// Only the local member's own in-flight deliveries can be stopped by this device.
export function roomStoppableDeliveries(states: AgentRoomMessage['deliveryStates']) {
  const stoppable = [];
  for (const state of states ?? []) {
    if (
      (state.kind === 'queued' || state.kind === 'working' || state.kind === 'waiting') &&
      state.stoppable === true
    )
      stoppable.push(state);
  }
  return stoppable;
}

export function roomStoppingDeliveries(states: AgentRoomMessage['deliveryStates']) {
  const stopping = [];
  for (const state of states ?? []) {
    if ((state.kind === 'working' || state.kind === 'waiting') && state.stopping === true)
      stopping.push(state);
  }
  return stopping;
}
