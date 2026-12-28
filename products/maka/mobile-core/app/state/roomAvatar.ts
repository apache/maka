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

import { Buffer } from 'buffer';
import { Picker } from 'nsh';
import type {
  AgentAttachmentImagePage,
  AgentAttachmentImageRead,
  AgentRoomMember,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { guestMember } from '../../../workbench/app/roomMessage';
import type { RoomAction } from './sessions';

export type RoomAvatarTarget = Extract<RoomAction, { kind: 'set_member_avatar' }>['target'];
import { hostQuery } from '../bridge';
import { activeHostInfo } from './hostPool';
import { tr } from '../locale';

export const MAX_ROOM_AVATAR_BYTES = 5 * 1024 * 1024;
const MAX_DOWNLOAD_AVATAR_BYTES = 2 * 1024 * 1024;
const AVATAR_CACHE_LIMIT = 128;

const urlCache = new Map<string, string>();
const inFlight = new Map<string, Promise<string | null>>();

function cacheKey(rootId: string, sessionId: string, avatarId: string, scope?: string): string {
  return JSON.stringify([rootId, sessionId, avatarId, scope ?? null]);
}

function storeCachedUrl(key: string, url: string) {
  if (urlCache.has(key)) return;
  if (urlCache.size >= AVATAR_CACHE_LIMIT) {
    const oldest = urlCache.keys().next().value;
    if (oldest !== undefined) {
      const removed = urlCache.get(oldest);
      urlCache.delete(oldest);
      if (removed) URL.revokeObjectURL(removed);
    }
  }
  urlCache.set(key, url);
}

function touchCachedUrl(key: string): string | null {
  const hit = urlCache.get(key);
  if (hit === undefined) return null;
  urlCache.delete(key);
  urlCache.set(key, hit);
  return hit;
}

export function cachedRoomAvatarUrl(
  rootId: string | undefined,
  sessionId: string | undefined,
  avatarId: string | null | undefined,
  scope?: string,
): string | null {
  if (!rootId || !sessionId || !avatarId) return null;
  return touchCachedUrl(cacheKey(rootId, sessionId, avatarId, scope));
}

export function loadRoomAvatarUrl(
  rootId: string,
  sessionId: string,
  avatarId: string,
  options?: { scope?: string; generation?: number },
): Promise<string | null> {
  const key = cacheKey(rootId, sessionId, avatarId, options?.scope);
  const hit = touchCachedUrl(key);
  if (hit) return Promise.resolve(hit);
  const generation = options?.generation ?? activeHostInfo(rootId)?.generation;
  if (generation === undefined) return Promise.resolve(null);
  const flightKey = JSON.stringify([key, generation]);
  const pending = inFlight.get(flightKey);
  if (pending) return pending;

  const task = (async (): Promise<string | null> => {
    try {
      let offset = 0;
      let totalBytes = 0;
      let mimeType = 'image/jpeg';
      let bytes: Uint8Array<ArrayBuffer> | null = null;
      for (;;) {
        const input = {
          sessionId,
          source: { kind: 'room_avatar', avatarId },
          offset,
        } satisfies AgentAttachmentImageRead;
        const page = await hostQuery<AgentAttachmentImagePage>(
          'agent',
          'attachmentImage',
          input,
          rootId,
          generation,
        );
        if (page.kind !== 'ready') return null;
        if (page.totalBytes <= 0 || page.totalBytes > MAX_DOWNLOAD_AVATAR_BYTES) return null;
        if (!bytes) {
          totalBytes = page.totalBytes;
          mimeType = page.mimeType;
          bytes = new Uint8Array(new ArrayBuffer(totalBytes));
        }
        const raw = atob(page.data);
        if (raw.length === 0 && offset < totalBytes) return null;
        if (offset + raw.length > totalBytes) return null;
        for (let i = 0; i < raw.length; i++) {
          bytes[offset + i] = raw.charCodeAt(i);
        }
        offset += raw.length;
        if (offset >= totalBytes) break;
      }
      if (!bytes) return null;
      const url = URL.createObjectURL(new Blob([bytes], { type: mimeType }));
      storeCachedUrl(key, url);
      return url;
    } catch {
      return null;
    } finally {
      inFlight.delete(flightKey);
    }
  })();
  inFlight.set(flightKey, task);
  return task;
}

export function roomAvatarTargetForMember(
  member: Pick<AgentRoomMember, 'sessionId' | 'rootId'>,
  options: { guest?: boolean; membershipId?: string },
): RoomAvatarTarget | null {
  const visitor = guestMember(member.sessionId);
  if (options.guest) {
    if (!visitor || !options.membershipId || visitor[2] !== options.membershipId) return null;
    return visitor[1] === 'guest_agent'
      ? { kind: 'guest_agent', membershipId: visitor[2] }
      : { kind: 'guest_human', membershipId: visitor[2] };
  }
  if (visitor) return null;
  if (member.sessionId === 'human') return { kind: 'owner' };
  if (member.rootId) {
    return {
      kind: 'remote_member',
      rootId: member.rootId,
      sessionId: member.sessionId,
    };
  }
  return { kind: 'member', sessionId: member.sessionId };
}

export async function pickRoomAvatarBase64(): Promise<string | null> {
  const files = await Picker.pickImages({
    multiple: false,
    maxDimension: 1024,
    format: 'compatible',
    quality: 0.9,
  });
  const file = files[0]?.file;
  if (!file) return null;
  if (file.size > MAX_ROOM_AVATAR_BYTES) {
    throw new Error(tr('Avatar image must be 5 MiB or smaller.'));
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes.byteLength === 0) return null;
  if (bytes.byteLength > MAX_ROOM_AVATAR_BYTES) {
    throw new Error(tr('Avatar image must be 5 MiB or smaller.'));
  }
  return Buffer.from(bytes).toString('base64');
}
