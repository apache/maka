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

import type { BakaWorkbench } from './bakaWorkbench';

const capsuleTop = 12;
const avatarSize = 38;

export function bakaCapsuleLayout(work: BakaWorkbench, rootId: string) {
  const computers = work.computers();
  const multi = computers.length > 1;
  const showAvatar = !work.desktopCapsule() && work.appearance(rootId).showCapsuleAvatar;
  const bodyHeight = multi ? 42 : 32;
  const overlap = multi ? 8 : 6;
  const height = bodyHeight + (showAvatar ? avatarSize - overlap : 0);
  return {
    top: capsuleTop,
    avatarSize,
    computers,
    multi,
    showAvatar,
    bodyHeight,
    overlap,
    height,
    inset: capsuleTop + height + 6,
  };
}

/** Where the capsule rests: at the top center, or against a side, `y` its share of the way down. */
export type CapsulePlace = { side: 'left' | 'right'; y: number } | null;
/** Offsets from the top center: `side` to either edge, `top` to `bottom` down along it. */
export type CapsuleRoom = { side: number; top: number; bottom: number };

export function capsuleRest(place: CapsulePlace, room: CapsuleRoom): { x: number; y: number } {
  if (place === null) return { x: 0, y: 0 };
  return {
    x: place.side === 'left' ? -room.side : room.side,
    y: room.top + place.y * (room.bottom - room.top),
  };
}

/** Where a thrown capsule comes to rest: it coasts on, then keeps to the nearer side, off the text. */
export function capsuleLanding(
  at: { x: number; y: number },
  velocity: { x: number; y: number },
  room: CapsuleRoom,
): CapsulePlace {
  const x = at.x + velocity.x * 0.12;
  const y = at.y + velocity.y * 0.12;
  if (Math.abs(x) < room.side * 0.35 && y < room.top) return null;
  const travel = room.bottom - room.top;
  return {
    side: x < 0 ? 'left' : 'right',
    y: travel > 0 ? Math.max(0, Math.min(1, (y - room.top) / travel)) : 0,
  };
}

export function parseCapsulePlace(raw: string | null): CapsulePlace {
  const match = raw?.match(/^(left|right) (0|1|0\.\d+)$/);
  return match ? { side: match[1] as 'left' | 'right', y: Number(match[2]) } : null;
}

export function bakaCapsuleColors(dark: boolean) {
  return dark
    ? {
        desktopTint: '#161924c7',
        desktopActiveTint: '#161924ea',
        tint: '#14141897',
        hoverTint: '#24262fa3',
        activeTint: '#2e313cac',
        border: '#ffffff1a',
        hoverBorder: '#ffffff2e',
        activeBorder: '#ffffff3b',
        highlight: '#ffffff24',
        text: '#fffffff7',
      }
    : {
        desktopTint: '#ffffffc4',
        desktopActiveTint: '#fffffff0',
        tint: '#ffffff80',
        hoverTint: '#f2f4f894',
        activeTint: '#e6ebf2a3',
        border: '#0000000f',
        hoverBorder: '#0000001f',
        activeBorder: '#00000029',
        highlight: '#ffffff8c',
        text: '#000000eb',
      };
}
