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
import { hasCustomBakaDisplayName, resolveBakaDisplayName } from '../app/bakaAppearance.ts';
import {
  formatBakaOutboxNotification,
  resolveNotificationBakaTitle,
  resolveNotificationSessionTitle,
} from '../app/notificationCore.ts';

test('resolveBakaDisplayName trims custom names and falls back on empty or blank input', () => {
  assert.equal(resolveBakaDisplayName('Luna', 'Baka'), 'Luna');
  assert.equal(resolveBakaDisplayName('  小助手  ', 'Baka'), '小助手');
  assert.equal(resolveBakaDisplayName('', 'Baka'), 'Baka');
  assert.equal(resolveBakaDisplayName('   \t\n  ', 'Baka'), 'Baka');
  assert.equal(resolveBakaDisplayName(null, 'Baka'), 'Baka');
  assert.equal(resolveBakaDisplayName(undefined, 'Baka'), 'Baka');

  assert.equal(hasCustomBakaDisplayName({ displayName: 'Luna' }), true);
  assert.equal(hasCustomBakaDisplayName({ displayName: '  Luna  ' }), true);
  assert.equal(hasCustomBakaDisplayName({ displayName: '   ' }), false);
  assert.equal(hasCustomBakaDisplayName({ displayName: null }), false);
  assert.equal(hasCustomBakaDisplayName(null), false);
});

test('formatBakaOutboxNotification uses custom Baka name and reflects renames dynamically', () => {
  let currentName = '  Luna  ';
  const first = formatBakaOutboxNotification('**Task completed**: report is ready', {
    bakaName: currentName,
    defaultBakaName: 'Baka',
    fallbackBody: 'Turn finished',
  });
  assert.deepEqual(first, {
    title: 'Luna',
    body: 'Task completed: report is ready',
  });

  currentName = '小丸子';
  const afterRename = formatBakaOutboxNotification('', {
    bakaName: currentName,
    defaultBakaName: 'Baka',
    fallbackBody: 'Turn finished',
  });
  assert.deepEqual(afterRename, {
    title: '小丸子',
    body: 'Turn finished',
  });
});

test('formatBakaOutboxNotification falls back to default Baka name when unset or whitespace', () => {
  for (const blank of [null, undefined, '', '   ', '\t\n']) {
    assert.equal(resolveNotificationBakaTitle(blank, 'Baka'), 'Baka');
    const notice = formatBakaOutboxNotification('New reply', {
      bakaName: blank,
      defaultBakaName: 'Baka',
      fallbackBody: 'Turn finished',
    });
    assert.deepEqual(notice, { title: 'Baka', body: 'New reply' });
  }
});

test('resolveNotificationSessionTitle substitutes custom Baka name for Baka and its child or side sessions', () => {
  const byId = new Map([['ordinary-root', { title: 'Refactor API' }]]);

  assert.equal(
    resolveNotificationSessionTitle(
      { id: 'baka-1', title: 'Baka' },
      { byId, untitledTitle: 'Untitled conversation', bakaSessionId: 'baka-1', bakaTitle: 'Luna' },
    ),
    'Luna',
  );

  assert.equal(
    resolveNotificationSessionTitle(
      {
        id: 'side-1',
        title: 'Why did build fail?',
        parentTitle: 'Baka',
        branch: { sessionId: 'baka-1', side: true },
      },
      { byId, untitledTitle: 'Untitled conversation', bakaSessionId: 'baka-1', bakaTitle: 'Luna' },
    ),
    'Luna › Why did build fail?',
  );

  assert.equal(
    resolveNotificationSessionTitle(
      {
        id: 'side-2',
        title: 'Follow-up',
        branch: { sessionId: 'baka-1', side: true },
      },
      { byId, untitledTitle: 'Untitled conversation', bakaSessionId: 'baka-1', bakaTitle: 'Luna' },
    ),
    'Luna › Follow-up',
  );

  assert.equal(
    resolveNotificationSessionTitle(
      {
        id: 'child-1',
        title: 'Daily digest',
        parentSessionId: 'baka-1',
        parentTitle: 'Baka',
      },
      { byId, untitledTitle: 'Untitled conversation', bakaSessionId: 'baka-1', bakaTitle: 'Luna' },
    ),
    'Luna › Daily digest',
  );

  assert.equal(
    resolveNotificationSessionTitle(
      {
        id: 'ordinary-side',
        title: 'Check edge case',
        branch: { sessionId: 'ordinary-root', side: true },
      },
      { byId, untitledTitle: 'Untitled conversation', bakaSessionId: 'baka-1', bakaTitle: 'Luna' },
    ),
    'Refactor API › Check edge case',
  );
});
