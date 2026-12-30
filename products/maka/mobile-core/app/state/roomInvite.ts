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

import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods';
import type { SavedHostItem } from '../bridge';
import { notificationBinding } from './notificationPolicy.ts';

// A root can be paired again or change directory authority while the Room is open.
// Without a persistent binding, consent lasts only for the selected connection.
export function roomComputer(host: SavedHostItem | undefined, generation?: number) {
  if (!host) return;
  const binding = notificationBinding(host) ?? generation;
  if (binding === undefined) return;
  const { rootId, peerId } = host;
  return {
    rootId,
    scope: JSON.stringify([peerId, binding]),
    matches: (current: SavedHostItem | undefined, currentGeneration?: number) =>
      current?.rootId === rootId &&
      current.peerId === peerId &&
      (notificationBinding(current) ?? currentGeneration) === binding,
  };
}

export type RoomComputer = NonNullable<ReturnType<typeof roomComputer>>;

export function defaultInviteComputer(hosts: SavedHostItem[]) {
  if (hosts.length === 1 && !hosts[0].mirrored) return roomComputer(hosts[0]);
}

type Preview = ServiceMethods['agent']['previewRoomInvite']['output'];

export function roomInviteAction(room: Preview | null | undefined, name: string) {
  if (!room) return 'waiting';
  if (room.sessionId) {
    if (!room.membershipId) return 'waiting';
    return room.needsRouteRefresh ? 'refresh' : 'open';
  }
  return name.trim() ? 'confirm' : 'name';
}

type JoinedRoomSummary = ServiceMethods['agent']['joinedRooms']['output']['rooms'][number];

export function archivableGuestAgent(
  room: Pick<JoinedRoomSummary, 'canArchiveAgent' | 'localSessionId'> | undefined,
) {
  return room?.canArchiveAgent ? room.localSessionId : undefined;
}

export function parseRoomInviteUri(raw: string): string | undefined {
  const uri = raw.trim();
  return /^maka:\/\/room-invite\/v1\?payload=[\w-]+$/.test(uri) ? uri : undefined;
}
