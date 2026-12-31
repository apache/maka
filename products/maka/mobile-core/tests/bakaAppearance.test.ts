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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  saveAvatar,
  withPhoto,
  type AppearanceBasis,
} from '../app/state/settings/bakaAppearance.ts';
import { defaultBakaAppearance } from '../../workbench/app/bakaAppearance.ts';
import type { SettingsRpc } from '../app/state/settings/rpc.ts';

const basis: AppearanceBasis = {
  revision: 41,
  bakaAppearance: {
    displayName: 'Lumi',
    showCapsuleAvatar: false,
    avatar: { kind: 'custom', defaultAsset: 'idle', workingAsset: 'old', errorAsset: 'error' },
  },
};

test('changing one photo leaves the desktop name, capsule and other states intact', async () => {
  const photo = withPhoto(basis.bakaAppearance.avatar, 'workingAsset', 'new');
  assert.deepEqual(photo, {
    kind: 'custom',
    defaultAsset: 'idle',
    workingAsset: 'new',
    errorAsset: 'error',
  });
  const calls: unknown[] = [];
  const rpc = {
    mutate: async (...args: unknown[]) => {
      calls.push(args);
      return { kind: 'revision_conflict' };
    },
  } as unknown as SettingsRpc;
  const result = await saveAvatar(rpc, basis, photo);
  assert.equal(result.kind, 'revision_conflict');
  assert.deepEqual(calls, [
    [
      'settings',
      'updateAssistantPreferences',
      {
        expectedRevision: 41,
        mutation: {
          kind: 'baka_appearance',
          bakaAppearance: { displayName: 'Lumi', showCapsuleAvatar: false, avatar: photo },
        },
      },
    ],
  ]);
});

test('restoring the default sends only an avatar change against the original revision', async () => {
  const rpc = {
    mutate: async (_endpoint: string, _method: string, input: unknown) => {
      assert.deepEqual(input, {
        expectedRevision: 41,
        mutation: {
          kind: 'baka_appearance',
          bakaAppearance: {
            displayName: 'Lumi',
            showCapsuleAvatar: false,
            avatar: { kind: 'preset', shape: 'classic', color: 'sky' },
          },
        },
      });
      return { kind: 'committed', revision: 42 };
    },
  } as unknown as SettingsRpc;
  assert.equal((await saveAvatar(rpc, basis, defaultBakaAppearance.avatar)).kind, 'committed');
  assert.deepEqual(withPhoto(defaultBakaAppearance.avatar, 'defaultAsset', 'picked'), {
    kind: 'custom',
    defaultAsset: 'picked',
  });
});
