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
  buildHostNameMap,
  formatDeliveryTarget,
  formatRoomAuthor,
  formatRoomMemberName,
  formatRoomMentionToken,
  indexRoomMembers,
} from '../src/lib/roomFormat.ts';

const ROOT_B = 'b'.repeat(64);
const ROOT_C = 'c'.repeat(64);

test('resolves remote authors and members to computer + title without exposing raw 64-char hex', () => {
  const hostNames = buildHostNameMap([{ rootId: ROOT_B, displayName: 'Mac Studio' }]);
  const members = indexRoomMembers([
    { sessionId: 'sess_local', title: 'Local Planner' },
    { rootId: ROOT_B, rootName: 'Old Name', sessionId: 'sess_remote_1', title: 'GPU Worker' },
    { rootId: ROOT_C, rootName: 'Linux Box', sessionId: 'sess_remote_2', title: 'sess_remote_2' },
  ]);

  assert.equal(formatRoomAuthor({ kind: 'human' }, members, hostNames, 'You'), 'You');
  assert.equal(
    formatRoomAuthor(
      { kind: 'session', execution: { sessionId: 'sess_local' } },
      members,
      hostNames,
      'You',
    ),
    'Local Planner',
  );
  // Directory displayName overrides cached rootName.
  assert.equal(
    formatRoomAuthor(
      { kind: 'remote', rootId: ROOT_B, sessionId: 'sess_remote_1' },
      members,
      hostNames,
      'You',
    ),
    'Mac Studio · GPU Worker',
  );
  // Cached rootName is used when host is not in the live directory snapshot.
  assert.equal(
    formatRoomAuthor(
      { kind: 'remote', rootId: ROOT_C, sessionId: 'sess_remote_2' },
      members,
      hostNames,
      'You',
    ),
    'Linux Box · sess_rem…',
  );
  // Unknown remote root is shortened instead of rendering 64-char hex.
  const unknown = formatRoomAuthor(
    { kind: 'remote', rootId: 'd'.repeat(64), sessionId: 'ma_1234567890abcdef' },
    members,
    hostNames,
    'You',
  );
  assert.equal(unknown, 'dddddddd… · ma_12345…');
  assert.ok(!unknown.includes('d'.repeat(16)));
});

test('formats delivery targets and mention tokens for local and remote members', () => {
  const hostNames = buildHostNameMap([{ rootId: ROOT_B, displayName: 'Build Server' }]);
  const remoteMember = {
    rootId: ROOT_B,
    sessionId: 'worker_42',
    title: 'CI [Runner]',
  };
  const localMember = {
    sessionId: 'agent_1',
    title: 'Reviewer',
  };
  const members = indexRoomMembers([localMember, remoteMember]);

  assert.equal(
    formatDeliveryTarget(`maka://root/${ROOT_B}/session/worker_42`, members, hostNames),
    'Build Server · CI [Runner]',
  );
  assert.equal(formatRoomMemberName(localMember, hostNames), 'Reviewer');
  assert.equal(
    formatRoomMentionToken(localMember, hostNames),
    '[@Reviewer](maka://session/agent_1)',
  );
  assert.equal(
    formatRoomMentionToken(remoteMember, hostNames),
    `[@Build Server · CI \\[Runner\\]](maka://root/${ROOT_B}/session/worker_42)`,
  );
});
