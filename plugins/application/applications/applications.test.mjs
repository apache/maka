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
import { search } from '../../shared/quick-search.ts';
import {
  applicationDisplayName,
  applicationFileName,
  applicationListsEqual,
  applicationSearchTerms,
  macApplicationTrashDescriptor,
} from './applications.ts';

test('application name helpers prefer localized display name and search both Chinese and English terms', () => {
  const apps = [
    { path: '/Applications/WeChat.app', localizedName: '微信' },
    { path: '/System/Library/CoreServices/Finder.app', localizedName: '访达' },
    { path: '/System/Applications/Calendar.app', localizedName: '日历' },
    { path: '/Applications/Safari.app', localizedName: 'Safari浏览器' },
    { path: '/Applications/Ghostty.app', localizedName: null },
    { path: '/Applications/Slack.app', localizedName: 'slack' },
  ];

  assert.equal(applicationFileName('/Applications/WeChat.app'), 'WeChat');
  assert.equal(applicationDisplayName(apps[0]), '微信');
  assert.equal(applicationDisplayName(apps[4]), 'Ghostty');
  assert.deepEqual(applicationSearchTerms(apps[0]), ['微信', 'WeChat']);
  assert.deepEqual(applicationSearchTerms(apps[4]), ['Ghostty']);
  assert.deepEqual(applicationSearchTerms(apps[5]), ['slack']);

  const searchPaths = (query) =>
    search(apps, query, ['app', 'apps'], applicationSearchTerms, true).map(({ item }) => item.path);

  assert.deepEqual(searchPaths('微信'), ['/Applications/WeChat.app']);
  assert.deepEqual(searchPaths('WeChat'), ['/Applications/WeChat.app']);
  assert.deepEqual(searchPaths('访达'), ['/System/Library/CoreServices/Finder.app']);
  assert.deepEqual(searchPaths('Finder'), ['/System/Library/CoreServices/Finder.app']);
  assert.deepEqual(searchPaths('日历'), ['/System/Applications/Calendar.app']);
  assert.deepEqual(searchPaths('Calendar'), ['/System/Applications/Calendar.app']);
  assert.deepEqual(searchPaths('浏览器'), ['/Applications/Safari.app']);
  assert.deepEqual(searchPaths('Safari'), ['/Applications/Safari.app']);
  assert.deepEqual(searchPaths('Ghostty'), ['/Applications/Ghostty.app']);
});

test('applicationListsEqual skips updates only when list contents match', () => {
  const sameMac = (a, b) =>
    a.path === b.path && (a.localizedName ?? null) === (b.localizedName ?? null);

  const list = [
    { path: '/Applications/WeChat.app', localizedName: '微信' },
    { path: '/Applications/Ghostty.app', localizedName: null },
  ];

  assert.equal(
    applicationListsEqual(
      list,
      [
        { path: '/Applications/WeChat.app', localizedName: '微信' },
        { path: '/Applications/Ghostty.app', localizedName: undefined },
      ],
      sameMac,
    ),
    true,
  );
  assert.equal(
    applicationListsEqual(
      list,
      [
        { path: '/Applications/WeChat.app', localizedName: 'WeChat' },
        { path: '/Applications/Ghostty.app', localizedName: null },
      ],
      sameMac,
    ),
    false,
  );
  assert.equal(applicationListsEqual(list, list.slice(0, 1), sameMac), false);
});

test('macApplicationTrashDescriptor gates on removable and distinguishes running apps', () => {
  const tr = (key, params = {}) =>
    key.replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? ''));

  assert.equal(
    macApplicationTrashDescriptor(
      { path: '/System/Library/CoreServices/Finder.app', removable: false },
      false,
      tr,
    ),
    null,
  );
  assert.equal(macApplicationTrashDescriptor({ path: '/Applications/Maka.app' }, true, tr), null);

  const userApp = { path: '/Applications/WeChat.app', localizedName: '微信', removable: true };
  const idle = macApplicationTrashDescriptor(userApp, false, tr);
  const running = macApplicationTrashDescriptor(userApp, true, tr);
  assert.ok(idle && running);
  assert.ok(idle.confirm.includes('微信'));
  assert.notEqual(idle.confirm, running.confirm);
});
