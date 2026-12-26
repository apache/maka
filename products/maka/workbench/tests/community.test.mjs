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
import { communityRepository, communitySearchUrl, inspectCommunity } from '../app/community.ts';

test('GitHub search keeps the selected topic, pagination and filters under client control', async () => {
  const { url } = communitySearchUrl('看板 topic:else archived:true', 40, 'room');
  const search = new URL(url);
  assert.equal(search.origin, 'https://api.github.com');
  assert.deepEqual(Object.fromEntries(search.searchParams), {
    q: 'topic:maka-room-plugin archived:false fork:true 看板 topic else archived true',
    page: '40',
    per_page: '25',
    sort: 'stars',
    order: 'desc',
  });
  assert.throws(() => communitySearchUrl('', 41, 'default'), /page/);
  for (const name of ['acme/..', 'a/b/c', 'org/repo?branch=main', 'host/%2e']) {
    await assert.rejects(inspectCommunity(name, 'en'), /repository name/);
  }
});

test('unreleased HEAD supplies display metadata but cannot create a release or advertise an update', () => {
  const head = {
    version: '9.0.0',
    displayName: 'Timer',
    application: {
      ui: {
        contributions: {
          timer: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        },
      },
    },
  };
  const repo = (release) => communityRepository('acme/timer', 'en', 'About', release, head);
  const unavailable = repo(null);
  assert.equal(unavailable.installable, false);
  assert.equal(unavailable.version, null);
  assert.equal(unavailable.category, 'quick');
  assert.equal(repo({ tag: 'rolling', manifest: null }).version, null);
  assert.equal(repo({ tag: 'v1.2.3-rc.1+4', manifest: null }).version, 'v1.2.3-rc.1+4');
});

test('published room metadata takes precedence and keeps companion spaces and localizations', () => {
  const manifest = {
    id: 'acme.board',
    version: '1.2.3',
    displayName: 'Board',
    localizations: { 'zh-CN': { displayName: '看板', description: '任务' } },
    roomSpaces: [
      {},
      {
        id: 'room',
        displayName: ' Board ',
        defaultCompanionSpaces: ['chat', null],
        capabilities: ['draw', 42],
      },
    ],
  };
  const found = communityRepository(
    'acme/board',
    'zh-CN',
    'repo',
    { tag: 'rolling', manifest },
    null,
  );
  assert.deepEqual(found, {
    name: 'acme/board',
    title: '看板',
    description: '任务',
    id: 'acme.board',
    version: '1.2.3',
    category: 'room',
    installable: true,
    roomSpaces: [
      {
        id: 'room',
        displayName: 'Board',
        description: '',
        defaultCompanionSpaces: ['chat'],
        capabilities: ['draw'],
      },
    ],
  });
});
