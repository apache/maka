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

import type {
  BakaAppearance,
  BakaAvatar,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { SettingsRpc } from './rpc';

export type AppearanceBasis = { revision: number; bakaAppearance: BakaAppearance };
export type PhotoSlot = 'defaultAsset' | 'workingAsset' | 'waitingAsset' | 'errorAsset';

export function withPhoto(avatar: BakaAvatar, slot: PhotoSlot, src: string): BakaAvatar {
  // A custom avatar needs a default, but replacing it must not erase the chosen state.
  if (avatar.kind === 'preset') return { kind: 'custom', defaultAsset: src, [slot]: src };
  return { ...avatar, [slot]: src };
}

// A revision covers all assistant preferences. Only carry edited photos across a refresh.
export function rebaseAvatar(
  previous: BakaAvatar,
  edited: BakaAvatar,
  latest: BakaAvatar,
): BakaAvatar {
  if (edited.kind !== 'custom' || latest.kind !== 'custom') return edited;
  if (previous.kind !== 'custom') return { ...latest, ...edited };
  const merged = { ...latest };
  if (edited.defaultAsset !== previous.defaultAsset) merged.defaultAsset = edited.defaultAsset;
  for (const key of ['workingAsset', 'waitingAsset', 'errorAsset'] as const) {
    if (edited[key] !== previous[key]) merged[key] = edited[key];
  }
  return merged;
}

export function saveAvatar(rpc: SettingsRpc, basis: AppearanceBasis, avatar: BakaAvatar) {
  return rpc.mutate('settings', 'updateAssistantPreferences', {
    expectedRevision: basis.revision,
    mutation: {
      kind: 'baka_appearance',
      bakaAppearance: { ...basis.bakaAppearance, avatar },
    },
  });
}
