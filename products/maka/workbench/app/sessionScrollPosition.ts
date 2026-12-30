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

import { platform, Storage } from 'nsh';
import {
  createSessionScrollPositionStore,
  type ConversationReadingPosition,
  type RoomReadingPosition,
  type SessionReadingPosition,
} from './sessionScrollPositionCore';

export {
  isMissingHistoryAnchorError,
  isTransientHistoryReadError,
  needsPrefixFillForRestore,
  resolveConversationRestoreTarget,
  type ConversationReadingMode,
  type ConversationReadingPosition,
  type RoomReadingPosition,
  type SessionReadingPosition,
} from './sessionScrollPositionCore';

const store = createSessionScrollPositionStore(platform.idiom === 'terminal' ? null : Storage);

export function whenSessionScrollIdle(): Promise<void> {
  return store.whenIdle();
}

export function isConversationReadingPositionKnown(sessionId: string): boolean {
  return store.isKnown(sessionId);
}

export function isRoomReadingPositionKnown(sessionId: string): boolean {
  return store.isKnown(sessionId);
}

export function peekConversationReadingPosition(
  sessionId: string,
): ConversationReadingPosition | null {
  return store.peekConversation(sessionId);
}

export function peekRoomReadingPosition(sessionId: string): RoomReadingPosition | null {
  return store.peekRoom(sessionId);
}

export function loadConversationReadingPosition(
  sessionId: string,
): Promise<ConversationReadingPosition | null> {
  return store.loadConversation(sessionId);
}

export function loadRoomReadingPosition(sessionId: string): Promise<RoomReadingPosition | null> {
  return store.loadRoom(sessionId);
}

export function saveSessionReadingPosition(
  sessionId: string,
  position: SessionReadingPosition,
): void {
  store.set(sessionId, position);
}

export function clearSessionReadingPosition(sessionId: string): void {
  store.clear(sessionId);
}
