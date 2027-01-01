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
import { face } from '../../../workbench/app/BakaAvatarArt';
import {
  createBakaAvatarMotion,
  sampleBakaAvatarPose,
} from '../../../workbench/app/bakaAvatarMotion';
import { OffscreenCanvas, signal, Storage } from 'nsh';
import type { BakaAvatar } from '../../../workbench/app/bakaAppearance';
import { colors, shapes } from './avatarPresets';

const key = 'maka.ios.liveActivityPortrait';
export const activityPortrait = signal<BakaAvatar | null>();
export const portraitReadFailed = signal(false);

export async function loadActivityPortrait() {
  portraitReadFailed.set(false);
  try {
    const saved = await Storage.getItem(key);
    if (saved == null) return activityPortrait.set(null);
    const value = JSON.parse(saved);
    if (
      value?.kind === 'preset' &&
      shapes.some(([id]) => id === value.shape) &&
      colors.some(([id]) => id === value.color)
    )
      activityPortrait.set({ kind: 'preset', shape: value.shape, color: value.color });
    else if (
      value?.kind === 'custom' &&
      typeof value.defaultAsset === 'string' &&
      value.defaultAsset.length <= 128 * 1024 &&
      /^data:image\/png;base64,iVBORw0KGgoAAAANSUhEUgAAAIAAAACA[A-Za-z0-9+/]+={0,2}$/.test(
        value.defaultAsset,
      )
    )
      activityPortrait.set({ kind: 'custom', defaultAsset: value.defaultAsset });
    else throw new Error('Invalid local portrait');
  } catch {
    console.warn('Could not read local notification portrait');
    portraitReadFailed.set(true);
  }
}

export async function saveActivityPortrait(value: BakaAvatar | null) {
  if (value === null) await Storage.removeItem(key);
  else await Storage.setItem(key, JSON.stringify(value));
  activityPortrait.set(value);
}

export async function notificationIcon(avatar: BakaAvatar, waiting: boolean) {
  if (avatar.kind === 'custom') return avatar.defaultAsset;
  const canvas = new OffscreenCanvas(132, 132);
  const cx = canvas.getContext('2d');
  cx.scale(132 / 24, 132 / 24);
  const motion = createBakaAvatarMotion(waiting ? 'waiting-for-you' : 'thinking');
  face(cx, avatar, sampleBakaAvatarPose(motion, true));
  const png = await canvas.convertToBlob({ scale: 1 });
  return 'data:image/png;base64,' + Buffer.from(await png.arrayBuffer()).toString('base64');
}
