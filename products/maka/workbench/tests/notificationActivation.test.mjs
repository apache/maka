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
  encodeNotificationTarget,
  parseNotificationTarget,
  resolveSessionWindowTitle,
} from '../app/notificationActivation.ts';

test('notification targets preserve host identity and special characters', () => {
  const sessionId = 'child/"你好"\\🚀';
  for (const rootId of ['windows', 'zhangmac:主机[1],\n']) {
    const id = encodeNotificationTarget(rootId, sessionId);
    assert.deepEqual(parseNotificationTarget(id), { rootId, sessionId });
  }
});

test('notification presses reject unscoped and malformed targets', () => {
  for (const id of [
    'child',
    '"child"',
    '[',
    'null',
    '{}',
    '["windows"]',
    '["windows","child","extra"]',
    '["","child"]',
    '["windows",""]',
    '[1,"child"]',
    '["windows",null]',
  ]) {
    assert.equal(parseNotificationTarget(id), null, id);
  }
});

test('resolveSessionWindowTitle prefers custom Baka title over stored session title', () => {
  const sources = {
    catalogs: [
      () => [
        { id: 'baka-1', kind: 'agent', title: 'Baka' },
        { id: 's-2', kind: 'agent', title: 'Sprint Plan' },
      ],
    ],
    bakaSessionId: () => 'baka-1',
  };
  assert.equal(
    resolveSessionWindowTitle({
      selectedSessionId: 'baka-1',
      activeHandle: { sessionId: 'baka-1', title: () => 'Baka' },
      sources,
      labels: { bakaTitle: 'Luna', untitledTitle: 'Untitled conversation' },
    }),
    'Luna',
  );
  assert.equal(
    resolveSessionWindowTitle({
      selectedSessionId: 'baka-1',
      activeHandle: { sessionId: 'baka-1', title: () => 'Baka' },
      sources,
      labels: { bakaTitle: 'Baka', untitledTitle: 'Untitled conversation' },
    }),
    'Baka',
  );
  assert.equal(
    resolveSessionWindowTitle({
      selectedSessionId: 's-2',
      activeHandle: null,
      sources,
      labels: { bakaTitle: 'Luna', untitledTitle: 'Untitled conversation' },
    }),
    'Sprint Plan',
  );
});
