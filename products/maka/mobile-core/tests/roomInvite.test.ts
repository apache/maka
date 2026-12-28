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
import { parseRoomInviteUri, roomInviteAction } from '../app/state/roomInvite.ts';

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

test('pasted invitations use the same Room URI boundary without retaining unrelated links', () => {
  const uri = 'maka://room-invite/v1?payload=example';
  assert.equal(parseRoomInviteUri(`  ${uri}\n`), uri);
  assert.equal(parseRoomInviteUri(''), undefined);
  assert.equal(parseRoomInviteUri('maka://room-invite/v1?payload='), undefined);
  assert.equal(parseRoomInviteUri(uri + ' trailing text'), undefined);
  assert.equal(parseRoomInviteUri('https://example.com/invite'), undefined);
  assert.equal(parseRoomInviteUri('maka://session/example'), undefined);
});
