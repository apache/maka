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
import { createHost } from '../../web-nsh/host.js';

async function browser(t, initialState = { route: 'chat' }) {
  const window = new EventTarget();
  const entries = [{ state: initialState, url: '/app' }];
  const events = [];
  let pending = 0;
  const history = {
    get state() {
      return entries.at(-1).state;
    },
    pushState(state) {
      entries.push({ state, url: entries.at(-1).url });
    },
    replaceState(state, _, url = entries.at(-1).url) {
      entries[entries.length - 1] = { state, url };
    },
    back() {
      pending++;
    },
  };
  Object.assign(globalThis, {
    window,
    history,
    document: new EventTarget(),
    location: { pathname: '/app', search: '' },
  });
  const host = await createHost({ hostEvent: (name) => events.push(name) });
  t.after(() => {
    host.dispose();
    for (const key of ['window', 'history', 'document', 'location']) delete globalThis[key];
  });
  return {
    events,
    entries,
    history,
    host,
    menu: (open) => host.call('sidebarMenu', { open }),
    pending: () => pending,
    finishBack() {
      assert.equal(pending, 1);
      assert.ok(entries.length > 1, 'back must not leave Maka');
      pending--;
      entries.pop();
      window.dispatchEvent(new Event('popstate'));
    },
  };
}

test('reload with an open sidebar stays in the app and retains other history state', async (t) => {
  const tab = await browser(t, { route: 'chat', sidebarMenu: true });
  await tab.menu(false);
  assert.equal(tab.pending(), 0);
  assert.deepEqual(tab.history.state, { route: 'chat' });
  assert.equal(tab.entries.length, 1);
});

test('closing and reopening before popstate leaves one live menu and one usable Back', async (t) => {
  const tab = await browser(t);
  await tab.menu(true);
  await tab.menu(false);
  await tab.menu(true);
  tab.finishBack();
  assert.deepEqual(tab.events, []);
  assert.equal(tab.entries.length, 2);
  tab.history.back();
  tab.finishBack();
  assert.deepEqual(tab.events, ['sidebarBack']);
  await tab.menu(false);
  assert.equal(tab.pending(), 0);
});

test('hash replacement keeps the current menu and the final console route through Back', async (t) => {
  const tab = await browser(t);
  await tab.menu(true);
  await tab.host.call('hashReplace', { hash: '#fleet' });
  assert.equal(tab.history.state.sidebarMenu, true);
  assert.equal(tab.history.state.route, 'chat');
  await tab.menu(false);
  await tab.host.call('hashReplace', { hash: '#storage' });
  tab.finishBack();
  assert.deepEqual(tab.entries, [{ url: '/app#storage', state: { route: 'chat' } }]);
  assert.deepEqual(tab.events, []);
});
