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
import './settingsTestHost.mjs';

const { DEFAULT_SETTINGS_PAGE_ORDER, sortSettingsPages } = await import(
  '../app/settingsPageOrder.ts'
);
const { default: settingsPackage } = await import(
  '../../../../plugins/settings/settings/package.ts'
);

const owner = ['maka', 'settings'];
const page = (id, instance = owner) => ({ id, instance: { instance } });
const builtIn = Object.entries(settingsPackage.application.ui.contributions)
  .filter(([, contribution]) => contribution.kind === 'settings')
  .map(([id]) => id);
const ids = (pages) => pages.map((item) => item.id);

test('every page the Settings package contributes has a place in the default order', () => {
  assert.deepEqual([...DEFAULT_SETTINGS_PAGE_ORDER].sort(), [...builtIn].sort());
});

test('built-in pages follow the default order however the Host lists them', () => {
  const expected = [
    'general',
    'connections',
    'roles',
    'memory',
    'skills',
    'mcp',
    'plugins',
    'web-search',
    'channels',
    'dictation',
    'remote-access',
    'network',
    'imports',
    'storage',
    'system-permissions',
  ];
  const alphabetical = [...builtIn].sort();
  for (const listed of [builtIn, alphabetical, alphabetical.toReversed()]) {
    assert.deepEqual(
      ids(
        sortSettingsPages(
          listed.map((id) => page(id)),
          owner,
        ),
      ),
      expected,
    );
  }
});

test('hiding any page keeps the others in order', () => {
  const alphabetical = [...builtIn].sort();
  for (const hidden of [
    ...builtIn.map((id) => [id]),
    ['dictation', 'remote-access', 'system-permissions'],
  ]) {
    const shown = alphabetical.filter((id) => !hidden.includes(id)).map((id) => page(id));
    assert.deepEqual(
      ids(sortSettingsPages(shown, owner)),
      DEFAULT_SETTINGS_PAGE_ORDER.filter((id) => !hidden.includes(id)),
    );
  }
});

test('plugin pages follow built-in pages in a stable order, even when they reuse an id', () => {
  const pages = [
    page('zeta', ['plugin-a']),
    page('general', ['plugin-b']),
    page('storage'),
    page('alpha', ['plugin-b']),
    page('general'),
    page('alpha', ['plugin-a']),
  ];
  const expected = [
    page('general'),
    page('storage'),
    page('alpha', ['plugin-a']),
    page('alpha', ['plugin-b']),
    page('general', ['plugin-b']),
    page('zeta', ['plugin-a']),
  ];
  assert.deepEqual(sortSettingsPages(pages, owner), expected);
  assert.deepEqual(sortSettingsPages(pages.toReversed(), owner), expected);
});

test('sorting leaves its input untouched', () => {
  const pages = Object.freeze([page('storage'), page('general')]);
  assert.deepEqual(ids(sortSettingsPages(pages, owner)), ['general', 'storage']);
  assert.deepEqual(ids(pages), ['storage', 'general']);
});
