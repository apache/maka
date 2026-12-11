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

test('macApplicationTrashDescriptor filters non-removable apps and adapts copy for running apps', () => {
  const tr = (key, params = {}) =>
    key.replace(/\{(\w+)\}/g, (_, name) => String(params[name] ?? ''));

  const userApp = {
    path: '/Applications/WeChat.app',
    localizedName: '微信',
    removable: true,
  };
  const systemApp = {
    path: '/System/Library/CoreServices/Finder.app',
    localizedName: '访达',
    removable: false,
  };
  const selfApp = {
    path: '/Applications/Maka.app',
    localizedName: null,
    removable: false,
  };

  assert.equal(macApplicationTrashDescriptor(systemApp, false, tr), null);
  assert.equal(macApplicationTrashDescriptor(selfApp, true, tr), null);
  assert.equal(
    macApplicationTrashDescriptor({ path: '/Applications/NoFlag.app' }, false, tr),
    null,
  );

  assert.deepEqual(macApplicationTrashDescriptor(userApp, false, tr), {
    title: 'Move to Trash',
    confirm: 'Move 微信 to the Trash? You can restore it from the Trash later.',
  });
  assert.deepEqual(macApplicationTrashDescriptor(userApp, true, tr), {
    title: 'Move to Trash',
    confirm: 'Quit 微信 and move it to the Trash? You can restore it from the Trash later.',
  });
});
