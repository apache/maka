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
  CHAT_PACKAGE,
  CHAT_SPACE_ID,
  buildInitialRoomLayout,
  createRoomMediaDispatcher,
  decodeBase64Bytes,
  defaultChatLayout,
  encodeBase64Bytes,
  flattenInstalledRoomSpaces,
  hasChatSpace,
  isChatPrimary,
  mountSpaceInLayout,
  switchPrimarySpace,
  toggleCompanionChatInLayout,
  unmountSpaceFromLayout,
} from '../app/roomSpacesCore.ts';

test('only the parent can authorize media capture and select the shared microphone', async () => {
  const dispatchRoomMedia = createRoomMediaDispatcher();
  const calls = [];
  const send = async (command) => {
    if (command.op === 'listMicrophones') return [{ id: 'desk', name: 'Desk microphone' }];
    calls.push(command);
  };
  const prompts = [];
  const deny = async ({ kind }) => {
    prompts.push(kind);
    return null;
  };
  for (const command of [
    { op: 'publishTrack', kind: 'audio', approved: true },
    { op: 'publishTrack', kind: 'video', approved: true },
  ]) {
    await assert.rejects(dispatchRoomMedia(command, send, deny), /denied/);
  }
  assert.deepEqual(prompts, ['audio', 'video']);
  assert.deepEqual(calls, []);
  await dispatchRoomMedia(
    { op: 'publishTrack', kind: 'audio', deviceId: 'guest-choice' },
    send,
    async ({ devices }) => devices[0].id,
  );
  assert.deepEqual(calls, [{ op: 'publishTrack', kind: 'audio', deviceId: 'desk' }]);
});

test('publication approvals are FIFO while mute and unmute bypass the prompt', async () => {
  const dispatch = createRoomMediaDispatcher();
  const mic = Promise.withResolvers();
  const camera = Promise.withResolvers();
  const prompts = [];
  const calls = [];
  const send = async (command) => {
    if (command.op === 'listMicrophones') return [];
    calls.push(command);
  };
  const confirm = ({ kind }) => {
    prompts.push(kind);
    return kind === 'audio' ? mic.promise : camera.promise;
  };
  const audio = dispatch({ op: 'publishTrack', kind: 'audio' }, send, confirm);
  const video = dispatch({ op: 'publishTrack', kind: 'video' }, send, confirm);
  for (const muted of [true, false]) {
    await dispatch({ op: 'setTrackMuted', trackId: 'live', muted }, send, confirm);
  }
  assert.deepEqual(prompts, ['audio']);
  assert.deepEqual(calls, [
    { op: 'setTrackMuted', trackId: 'live', muted: true },
    { op: 'setTrackMuted', trackId: 'live', muted: false },
  ]);
  mic.resolve(null);
  await assert.rejects(audio, /denied/);
  assert.deepEqual(prompts, ['audio', 'video']);
  camera.resolve('');
  await video;
  assert.deepEqual(calls.slice(2), [{ op: 'publishTrack', kind: 'video' }]);
});

const pokerOption = {
  packageId: 'm4n5ter.room-poker',
  packageRevision: 'sha256:0123456789abcdef',
  version: '0.1.0',
  spaceId: 'poker',
  displayName: "Texas Hold'em",
  description: 'No-limit Texas Holdem',
  defaultCompanionSpaces: [CHAT_PACKAGE],
  capabilities: ['reliable', 'datagram'],
};

test('buildInitialRoomLayout builds default chat or plugin space with optional companion chat', () => {
  const chatOnly = buildInitialRoomLayout(null, true);
  assert.equal(isChatPrimary(chatOnly), true);
  assert.equal(chatOnly.spaces.length, 1);

  const pokerWithChat = buildInitialRoomLayout(pokerOption, true);
  assert.equal(pokerWithChat.primary, 'poker');
  assert.equal(isChatPrimary(pokerWithChat), false);
  assert.equal(hasChatSpace(pokerWithChat), true);
  assert.deepEqual(
    pokerWithChat.spaces.map((s) => s.id),
    ['poker', CHAT_SPACE_ID],
  );

  const pokerSolo = buildInitialRoomLayout(pokerOption, false);
  assert.equal(pokerSolo.primary, 'poker');
  assert.equal(hasChatSpace(pokerSolo), false);
  assert.equal(pokerSolo.spaces.length, 1);
});

test('mount, switch, toggle companion chat, and unmount preserve valid room layouts', () => {
  let layout = defaultChatLayout();
  layout = mountSpaceInLayout(layout, pokerOption, true);
  assert.equal(layout.primary, 'poker');
  assert.equal(layout.spaces.length, 2);

  // Mounting the same plugin again reuses existing instance instead of duplicating
  const remounted = mountSpaceInLayout(layout, pokerOption, true);
  assert.equal(remounted.spaces.length, 2);

  // Switch primary back to chat
  layout = switchPrimarySpace(layout, CHAT_SPACE_ID);
  assert.equal(isChatPrimary(layout), true);

  // Unmount poker leaves chat intact
  layout = unmountSpaceFromLayout(layout, 'poker');
  assert.equal(layout.spaces.length, 1);
  assert.equal(layout.primary, CHAT_SPACE_ID);

  // Never unmount the last remaining space
  const untouched = unmountSpaceFromLayout(layout, CHAT_SPACE_ID);
  assert.equal(untouched.spaces.length, 1);

  // Companion chat toggle on solo plugin space
  let solo = buildInitialRoomLayout(pokerOption, false);
  assert.equal(hasChatSpace(solo), false);
  solo = toggleCompanionChatInLayout(solo, true);
  assert.equal(hasChatSpace(solo), true);
  solo = toggleCompanionChatInLayout(solo, false);
  assert.equal(hasChatSpace(solo), false);
});

test('flattenInstalledRoomSpaces extracts safe metadata without hostEntry', () => {
  const flattened = flattenInstalledRoomSpaces({
    source: {
      stateDomain: 'root-1',
      deployment: '00000000-0000-0000-0000-000000000001',
      revision: 3,
    },
    packages: [
      {
        package: { id: 'm4n5ter.room-poker', revision: 'sha256:abc' },
        version: '0.1.0',
        presentation: { displayName: 'Poker Pack', description: 'Table games', localizations: {} },
        spaces: [
          {
            id: 'poker',
            displayName: "Texas Hold'em",
            description: 'Multiplayer poker',
            defaultCompanionSpaces: [CHAT_PACKAGE],
            capabilities: ['reliable', 'datagram'],
          },
        ],
      },
    ],
  });
  assert.equal(flattened.length, 1);
  assert.equal(flattened[0].packageId, 'm4n5ter.room-poker');
  assert.equal(flattened[0].spaceId, 'poker');
  assert.deepEqual(flattened[0].capabilities, ['reliable', 'datagram']);
  assert.equal('hostEntry' in flattened[0], false);
});

test('base64 binary helpers round-trip arbitrary non-UTF8 bytes cleanly', () => {
  const raw = new Uint8Array([0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff, 0x42, 0x13, 0x37]);
  const encoded = encodeBase64Bytes(raw);
  const decoded = decodeBase64Bytes(encoded);
  assert.deepEqual(Array.from(decoded), Array.from(raw));
  assert.deepEqual(Array.from(decodeBase64Bytes('')), []);
});
