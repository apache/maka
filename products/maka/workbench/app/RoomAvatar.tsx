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
import {
  cleanup,
  context,
  effect,
  Image,
  Picker,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
} from 'nsh';
import type { AgentRoomMember } from '../../../../packages/plugin-sdk/src/index.js';
import type { Input } from './host';

export type RoomAvatarTarget = Extract<
  Input<'agent', 'roomManage'>['action'],
  { kind: 'set_member_avatar' }
>['target'];
import { useOptionalHost } from './host';
import { immutableAsset } from './immutableAsset';
import { tr } from './locale';
import { guestMember, roomAvatarColor, roomAvatarInitial } from './roomMessage';
import { FONT_WEIGHTS, MOTION_TOKENS, resolveOnSolidColor, useResolvedTheme } from '@maka-agent/ui';

/** Finds the roster place a conversation belongs to, so all checks of a plan look alike. */
export const RoomSeats = context<(id: string) => string>((id) => id);

export const MAX_ROOM_AVATAR_BYTES = 5 * 1024 * 1024;
const RESOLVED_URI_CACHE_LIMIT = 256;
const resolvedUriCache = new Map<string, string>();
const inFlightUri = new Map<string, Promise<string>>();

function cacheResolvedUri(key: string, uri: string) {
  if (resolvedUriCache.has(key)) return;
  if (resolvedUriCache.size >= RESOLVED_URI_CACHE_LIMIT) {
    const oldest = resolvedUriCache.keys().next().value;
    if (oldest !== undefined) resolvedUriCache.delete(oldest);
  }
  resolvedUriCache.set(key, uri);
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

export function RoomAvatar(props: {
  id: string | (() => string);
  name: string | (() => string);
  size: number;
  sessionId?: string;
  avatarId?: string | null | (() => string | null | undefined);
  fontSize?: number;
  fontWeight?: '100' | '200' | '300' | '400' | '500' | '600' | '700' | '800' | '900';
  borderWidth?: number;
  borderColor?: string;
}) {
  const host = useOptionalHost();
  const seat = RoomSeats();
  const id = () => (typeof props.id === 'function' ? props.id() : props.id);
  const name = () => (typeof props.name === 'function' ? props.name() : props.name);
  const avatarId = () => (typeof props.avatarId === 'function' ? props.avatarId() : props.avatarId);

  const src = signal<string | null>(null);
  const loaded = signal(false);
  const failed = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const setSrc = (next: string | null) => {
    if (src() !== next) {
      loaded.set(false);
      src.set(next);
    }
  };

  effect(() => {
    const currentAvatar = avatarId();
    const sessionId = props.sessionId;
    failed.set(false);
    if (!currentAvatar || !sessionId || !host) {
      setSrc(null);
      return;
    }
    const rawUri = host.assetUri(
      immutableAsset('attachment-image', {
        sessionId,
        source: { kind: 'room_avatar', avatarId: currentAvatar },
        offset: 0,
      }),
    );
    const cacheKey = (host.rootId ?? 'local') + ':' + sessionId + ':' + currentAvatar;
    const cached = resolvedUriCache.get(cacheKey);
    if (cached) {
      setSrc(cached);
      return;
    }
    if (
      typeof host.resolveImageUri === 'function' &&
      rawUri.startsWith('asset:/attachment-image/')
    ) {
      setSrc(null);
      let pending = inFlightUri.get(cacheKey);
      if (!pending) {
        pending = host.resolveImageUri(rawUri).then(
          (resolved) => {
            cacheResolvedUri(cacheKey, resolved);
            inFlightUri.delete(cacheKey);
            return resolved;
          },
          (reason) => {
            inFlightUri.delete(cacheKey);
            throw reason;
          },
        );
        inFlightUri.set(cacheKey, pending);
      }
      void pending
        .then((resolved) => {
          if (!alive || avatarId() !== currentAvatar) return;
          setSrc(resolved);
        })
        .catch(() => {
          if (alive && avatarId() === currentAvatar) failed.set(true);
        });
      return;
    }
    cacheResolvedUri(cacheKey, rawUri);
    setSrc(rawUri);
  });

  const theme = () => useResolvedTheme();
  const radius = props.size / 2;
  const textSize = props.fontSize ?? Math.max(8, Math.round(props.size * 0.45));
  const textWeight = props.fontWeight ?? FONT_WEIGHTS.semibold;
  const avatarBg = () => roomAvatarColor(seat(id()));

  return (
    <View
      accessibilityElementsHidden
      style={{
        width: props.size,
        height: props.size,
        borderRadius: radius,
        overflow: 'hidden',
        backgroundColor: avatarBg(),
        borderWidth: props.borderWidth ?? 0,
        borderColor: props.borderColor ?? 'transparent',
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
    >
      <If when={!(loaded() && !failed())}>
        <Text
          style={{
            fontSize: textSize,
            fontWeight: textWeight,
            color: resolveOnSolidColor(avatarBg(), theme()).foreground,
          }}
        >
          {roomAvatarInitial(name())}
        </Text>
      </If>
      <If when={Boolean(src() && !failed())}>
        <Image
          src={src()!}
          onLoad={() => {
            if (alive) loaded.set(true);
          }}
          onError={() => {
            if (alive) {
              loaded.set(false);
              failed.set(true);
            }
          }}
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            borderRadius: radius,
            objectFit: 'cover',
            opacity: loaded() ? 1 : 0,
            ...(platform.idiom !== 'terminal' && !reduceMotion()
              ? { transition: `opacity ${MOTION_TOKENS.indicatorIn}ms ${MOTION_TOKENS.ease}` }
              : {}),
          }}
        />
      </If>
    </View>
  );
}
