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
  archivableGuestAgent,
  defaultInviteComputer,
  parseRoomInviteUri,
  roomComputer,
  roomInviteAction,
} from '../app/state/roomInvite.ts';

const studio = {
  rootId: 'studio',
  hostName: 'Studio',
  peerId: 'peer',
  paired: true,
  pairingId: 'pair',
  endpoints: [],
};

test('an invitation can only preselect a single directly paired computer', () => {
  const mirror = { ...studio, rootId: 'office', mirrored: true, serverBinding: 'server-1' };
  assert.equal(defaultInviteComputer([studio])?.rootId, 'studio');
  assert.equal(defaultInviteComputer([studio, mirror]), undefined);
  assert.equal(defaultInviteComputer([mirror]), undefined);
  assert.equal(defaultInviteComputer([{ ...studio, paired: false, ephemeral: true }]), undefined);
});

test('Room recovery keeps the chosen identity across a dial, not a replacement at the same root', () => {
  const chosen = roomComputer(studio, 1)!;
  assert.ok(chosen.matches(studio));
  assert.ok(chosen.matches({ ...studio, hostName: 'Office' }, 2));
  assert.ok(!chosen.matches(undefined));
  assert.ok(!chosen.matches({ ...studio, peerId: 'other' }, 2));
  assert.ok(!chosen.matches({ ...studio, pairingId: 'new' }, 1));
  assert.ok(!chosen.matches({ ...studio, pairingId: 'new' }, 2));
  const mirror = { ...studio, mirrored: true, serverBinding: 'server-1' };
  const selected = roomComputer(mirror)!;
  assert.ok(selected.matches(mirror, 3));
  assert.ok(!selected.matches({ ...mirror, serverBinding: 'server-2' }, 4));
  assert.ok(!selected.matches(studio, 4));
});

test('Room draft and avatar ownership stays with the chosen identity across reconnects', () => {
  const paired = roomComputer(studio, 1)!;
  const afterReconnect = roomComputer(studio, 2)!;
  const replacement = roomComputer({ ...studio, pairingId: 'replacement' }, 2)!;
  const otherPeer = roomComputer({ ...studio, peerId: 'other' }, 2)!;
  const mirror = roomComputer({ ...studio, mirrored: true, serverBinding: 'server-1' }, 2)!;
  const scope = paired.scope;
  assert.equal(afterReconnect.scope, scope);
  assert.notEqual(replacement.scope, scope);
  assert.notEqual(otherPeer.scope, scope);
  assert.notEqual(mirror.scope, scope);
});

test('a temporary computer can preview only on the explicitly chosen live connection', () => {
  const temp = { ...studio, paired: false, ephemeral: true };
  assert.equal(roomComputer(temp), undefined);
  const selected = roomComputer(temp, 1)!;
  assert.ok(selected.matches(temp, 1));
  assert.ok(!selected.matches(temp, 2));
  assert.notEqual(selected.scope, roomComputer(temp, 2)!.scope);
});

const preview = {
  title: 'Test Room',
  hostName: 'Test computer',
  homeRootId: 'root',
  roomId: 'room',
  mode: 'chat_only' as const,
  expiresAtMs: 1,
  directOnly: false,
};

test('Room invitations require confirmation before joining or refreshing a route', () => {
  assert.equal(roomInviteAction(undefined, 'Guest'), 'waiting');
  assert.equal(roomInviteAction(preview, '  '), 'name');
  assert.equal(roomInviteAction(preview, ' Guest '), 'confirm');
  const joined = { ...preview, sessionId: 'session', membershipId: 'member' };
  assert.equal(roomInviteAction(joined, ''), 'open');
  assert.equal(roomInviteAction({ ...joined, needsRouteRefresh: true }, ''), 'refresh');
  assert.equal(roomInviteAction({ ...joined, membershipId: null }, 'Guest'), 'waiting');
});

test('leaving a Room offers archiving only for the agent the Host marks exclusive', () => {
  const shared = { localSessionId: 'local', canArchiveAgent: false };
  const exclusive = { ...shared, canArchiveAgent: true };
  assert.equal(archivableGuestAgent(exclusive), 'local');
  assert.equal(archivableGuestAgent(shared), undefined);
  assert.equal(archivableGuestAgent({ localSessionId: 'local' }), undefined);
  assert.equal(archivableGuestAgent(undefined), undefined);
  assert.equal(
    archivableGuestAgent({ ...exclusive, localSessionId: 'replacement' }),
    'replacement',
  );
});

test('pasted invitations use the same Room URI boundary without retaining unrelated links', () => {
  const uri = 'maka://room-invite/v1?payload=example';
  assert.equal(parseRoomInviteUri(`  ${uri}\n`), uri);
  assert.equal(parseRoomInviteUri(''), undefined);
  assert.equal(parseRoomInviteUri('maka://room-invite/v1?payload='), undefined);
  assert.equal(parseRoomInviteUri(uri + ' trailing text'), undefined);
  assert.equal(parseRoomInviteUri(uri + '&rootId=other'), undefined);
  assert.equal(parseRoomInviteUri('https://example.com/invite'), undefined);
  assert.equal(parseRoomInviteUri('maka://session/example'), undefined);
});
