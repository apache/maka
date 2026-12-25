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
import { drainCleanups } from './settingsTestHost.mjs';

const { createSkillSettings } = await import('../app/skillSettingsState.ts');

function makeOperations() {
  const signal = globalThis.__makaTestNsh.signal;
  return {
    error: signal(''),
    notice: signal(''),
    report(reason) {
      this.error.set(String(reason));
    },
    run(fn) {
      return fn();
    },
    mutate() {
      return Promise.resolve({ kind: 'applied' });
    },
  };
}

test('changing skill source clears discovery and ignores stale results', async () => {
  let resolveOld;
  const oldScan = new Promise((resolve) => {
    resolveOld = resolve;
  });
  const host = {
    query(service, method, input) {
      if (service !== 'skills' || method !== 'discoverSource')
        throw new Error(`unexpected query ${service}.${method}`);
      if (input.source === '/old') return oldScan;
      return Promise.resolve({
        source: { source: input.source },
        skills: [{ directory: 'skill-a', name: 'Skill A', description: 'A skill' }],
      });
    },
  };
  const scope = { workspace: () => null, busy: () => false };
  const owner = createSkillSettings(host, makeOperations(), scope);
  try {
    const stale = owner.discover('/old');
    owner.changeSource('/new');
    assert.equal(owner.sourceText(), '/new');
    resolveOld({
      source: { source: '/old' },
      skills: [{ directory: 'stale', name: 'Stale', description: 'Old source' }],
    });
    await stale;
    assert.equal(owner.discovered(), null);

    await owner.discover('/new');
    assert.equal(owner.discovered()?.source.source, '/new');
    owner.choose('skill-a');
    assert.deepEqual(owner.selected(), ['skill-a']);
    owner.error.set('stale error');

    owner.changeSource('/other');
    assert.equal(owner.discovered(), null);
    assert.deepEqual(owner.selected(), []);
    assert.equal(owner.error(), '');
  } finally {
    owner.deactivate();
    drainCleanups();
  }
});
