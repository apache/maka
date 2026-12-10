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
  APPLICATION_REFRESH_TTL_MS,
  applicationDisplayName,
  applicationFileName,
  applicationSearchTerms,
  createApplicationListRefresher,
} from './applications.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks() {
  await Promise.resolve();
  await Promise.resolve();
}

test('refreshes on reopen after TTL without clearing existing items', async () => {
  let clock = 1_000;
  let items = [];
  const errors = [];
  const calls = [];
  const refresher = createApplicationListRefresher({
    load() {
      const pending = deferred();
      calls.push(pending);
      return pending.promise;
    },
    onData(next) {
      items = next;
    },
    onError(error) {
      errors.push(error);
    },
    now: () => clock,
  });

  assert.equal(refresher.refresh(), true);
  assert.equal(calls.length, 1);
  calls[0].resolve(['/Applications/Safari.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Safari.app']);

  // Reopening within TTL reuses the fresh list without rescanning.
  clock += APPLICATION_REFRESH_TTL_MS - 1;
  assert.equal(refresher.refresh(), false);
  assert.equal(calls.length, 1);

  // Reopening once TTL elapses triggers a background refresh while keeping existing items visible.
  clock += 1;
  assert.equal(refresher.refresh(), true);
  assert.equal(calls.length, 2);
  assert.deepEqual(items, ['/Applications/Safari.app']);

  calls[1].resolve(['/Applications/Safari.app', '/Applications/WeChat.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Safari.app', '/Applications/WeChat.app']);
  assert.deepEqual(errors, []);
});

test('deduplicates in-flight refreshes and allows immediate retry after failure', async () => {
  let clock = 0;
  let items = ['/Applications/Initial.app'];
  const errors = [];
  const calls = [];
  const refresher = createApplicationListRefresher({
    load() {
      const pending = deferred();
      calls.push(pending);
      return pending.promise;
    },
    onData(next) {
      items = next;
    },
    onError(error) {
      errors.push(error);
    },
    now: () => clock,
  });

  assert.equal(refresher.refresh(), true);
  assert.equal(refresher.refresh(), false);
  assert.equal(calls.length, 1);

  calls[0].reject(new Error('scan failed'));
  await flushMicrotasks();
  assert.equal(errors.length, 1);
  assert.deepEqual(items, ['/Applications/Initial.app']);

  // Failure must not activate the TTL throttle.
  clock += 10;
  assert.equal(refresher.refresh(), true);
  assert.equal(calls.length, 2);
  calls[1].resolve(['/Applications/Initial.app', '/Applications/Recovered.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Initial.app', '/Applications/Recovered.app']);
});

test('discards out-of-order responses and late errors from superseded requests', async () => {
  let clock = 0;
  let items = [];
  const errors = [];
  const calls = [];
  const refresher = createApplicationListRefresher({
    load() {
      const pending = deferred();
      calls.push(pending);
      return pending.promise;
    },
    onData(next) {
      items = next;
    },
    onError(error) {
      errors.push(error);
    },
    now: () => clock,
  });

  assert.equal(refresher.refresh(), true);
  assert.equal(refresher.refresh({ force: true }), true);
  assert.equal(calls.length, 2);

  clock = 500;
  calls[1].resolve(['/Applications/New.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/New.app']);

  // Stale request resolving later must not overwrite the newer list or push TTL forward.
  clock = 5_000;
  calls[0].resolve(['/Applications/Stale.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/New.app']);

  // TTL is still measured from the newer request (t=500), so t=5000 can refresh again.
  assert.equal(refresher.refresh(), true);
  assert.equal(refresher.refresh({ force: true }), true);
  assert.equal(calls.length, 4);

  // Stale request rejecting while a newer request is in-flight must neither report nor clear in-flight.
  calls[2].reject(new Error('stale error'));
  await flushMicrotasks();
  assert.deepEqual(errors, []);
  assert.equal(refresher.refresh(), false);

  calls[3].resolve(['/Applications/Latest.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Latest.app']);
});

test('dispose ignores late completions and blocks further refreshes', async () => {
  let items = [];
  const errors = [];
  const pending = deferred();
  const refresher = createApplicationListRefresher({
    load: () => pending.promise,
    onData(next) {
      items = next;
    },
    onError(error) {
      errors.push(error);
    },
  });

  assert.equal(refresher.refresh(), true);
  refresher.dispose();
  assert.equal(refresher.refresh(), false);

  pending.resolve(['/Applications/Late.app']);
  await flushMicrotasks();
  assert.deepEqual(items, []);
  assert.deepEqual(errors, []);
});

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

test('refreshes immediately when the wall clock moves backwards', async () => {
  let clock = 10_000;
  let items = [];
  const calls = [];
  const refresher = createApplicationListRefresher({
    load() {
      const pending = deferred();
      calls.push(pending);
      return pending.promise;
    },
    onData(next) {
      items = next;
    },
    onError(error) {
      throw error;
    },
    now: () => clock,
  });

  assert.equal(refresher.refresh(), true);
  calls[0].resolve(['/Applications/Safari.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Safari.app']);

  clock = 5_000;
  assert.equal(refresher.refresh(), true);
  assert.equal(calls.length, 2);
  calls[1].resolve(['/Applications/Safari.app', '/Applications/NewApp.app']);
  await flushMicrotasks();
  assert.deepEqual(items, ['/Applications/Safari.app', '/Applications/NewApp.app']);
});
