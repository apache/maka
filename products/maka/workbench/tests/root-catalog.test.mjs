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
import { registerHooks } from 'node:module';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
const stubs = {
  nsh: `export const signal = (initial) => {
      let value = initial;
      const read = () => value;
      read.set = (next) => { value = next; };
      read.update = (fn) => { value = fn(value); };
      return read;
    };
    export const computed = (fn) => fn;
    export const effect = () => {};
    export const cleanup = () => {};
    export const platform = { idiom: 'desktop' };`,
  rootClient: `export const readMirror = async () => ({ kind: 'unavailable' });
    export const rootClient = () => { throw new Error('unexpected rootClient call'); };`,
  makaServer: `export const mirrorPage = async () => ({ reply: { kind: 'unavailable' }, restarted: false });`,
  locale: `export const tr = (key) => key;`,
};

const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'nsh') {
      return { url: `data:text/javascript,${encodeURIComponent(stubs.nsh)}`, shortCircuit: true };
    }
    if (context.parentURL?.startsWith(appRoot.href)) {
      if (specifier === './rootClient') {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.rootClient)}`,
          shortCircuit: true,
        };
      }
      if (specifier === './locale') {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.locale)}`,
          shortCircuit: true,
        };
      }
      if (specifier.endsWith('/plugins/shared/makaServer')) {
        return {
          url: `data:text/javascript,${encodeURIComponent(stubs.makaServer)}`,
          shortCircuit: true,
        };
      }
      if (specifier.startsWith('.') && !/\.\w+$/.test(specifier)) {
        return next(`${specifier}.ts`, context);
      }
    }
    return next(specifier, context);
  },
});

const { mergeRootCatalogHead, mergeRootCatalogPage } = await import(
  new URL('rootCatalog.ts', appRoot)
);
hooks.deregister();

const session = (id, updatedAt = 1) => ({
  id,
  kind: 'agent',
  title: id,
  updatedAt,
  pinned: false,
  activity: 'idle',
  workspace: { path: '/repo' },
});

test('mergeRootCatalogHead preserves loaded tail pages across live head updates without shrinking', () => {
  const page1 = mergeRootCatalogHead(undefined, {
    revision: 'rev-1',
    after: 'c1',
    sessions: [session('s1', 100), session('s2', 90)],
  });
  const extended = mergeRootCatalogPage(page1, {
    revision: 'rev-1',
    after: 'c2',
    sessions: [session('s3', 80), session('s4', 70)],
  });
  assert.deepEqual(
    extended.sessions.map((s) => s.id),
    ['s1', 's2', 's3', 's4'],
  );
  assert.equal(extended.fetchedCount, 4);

  // Live update refreshes head ordering while keeping tail rows mounted.
  const afterUpdate = mergeRootCatalogHead(extended, {
    revision: 'rev-2',
    after: 'c1-v2',
    sessions: [session('s2', 110), session('s1', 100)],
  });
  assert.deepEqual(
    afterUpdate.sessions.map((s) => s.id),
    ['s2', 's1', 's3', 's4'],
  );
  assert.equal(afterUpdate.fetchedCount, 2);
  assert.equal(afterUpdate.headSize, 2);

  // A second consecutive live update keeps the preserved tail intact.
  const afterSecondUpdate = mergeRootCatalogHead(afterUpdate, {
    revision: 'rev-3',
    after: 'c1-v3',
    sessions: [session('s2', 120), session('s1', 100)],
  });
  assert.deepEqual(
    afterSecondUpdate.sessions.map((s) => s.id),
    ['s2', 's1', 's3', 's4'],
  );
});

test('mergeRootCatalogHead deduplicates promoted tail sessions and never ghosts deleted head sessions', () => {
  const page1 = mergeRootCatalogHead(undefined, {
    revision: 'rev-1',
    after: 'c1',
    sessions: [session('s1'), session('s2')],
  });
  const extended = mergeRootCatalogPage(page1, {
    revision: 'rev-1',
    after: 'c2',
    sessions: [session('s3'), session('s4')],
  });

  // s1 is deleted, so s3 slides into Page 1; s1 must not reappear in the tail and s3 must not duplicate.
  const afterDelete = mergeRootCatalogHead(extended, {
    revision: 'rev-2',
    after: 'c1-v2',
    sessions: [session('s2'), session('s3')],
  });
  assert.deepEqual(
    afterDelete.sessions.map((s) => s.id),
    ['s2', 's3', 's4'],
  );

  // When all sessions now fit on Page 1 (after === null), the stale tail is dropped cleanly.
  const collapsed = mergeRootCatalogHead(extended, {
    revision: 'rev-3',
    after: null,
    sessions: [session('s2')],
  });
  assert.deepEqual(
    collapsed.sessions.map((s) => s.id),
    ['s2'],
  );
  assert.equal(collapsed.fetchedCount, 1);
});

test('mergeRootCatalogPage replaces stale preserved tail without duplicating sessions', () => {
  const page1 = mergeRootCatalogHead(undefined, {
    revision: 'rev-1',
    after: 'c1',
    sessions: [session('s1'), session('s2')],
  });
  const page2 = mergeRootCatalogPage(page1, {
    revision: 'rev-1',
    after: 'c2',
    sessions: [session('s3'), session('s4')],
  });
  const page3 = mergeRootCatalogPage(page2, {
    revision: 'rev-1',
    after: 'c3',
    sessions: [session('s5'), session('s6')],
  });

  // Live update resets fetchedCount to 2 while preserving s3..s6.
  const headUpdated = mergeRootCatalogHead(page3, {
    revision: 'rev-2',
    after: 'c1-v2',
    sessions: [session('s1', 200), session('s2', 190)],
  });
  assert.equal(headUpdated.fetchedCount, 2);
  assert.deepEqual(
    headUpdated.sessions.map((s) => s.id),
    ['s1', 's2', 's3', 's4', 's5', 's6'],
  );

  // Extending rev-2 fetches fresh Page 2 (s3, s4) and retains deduplicated Page 3 (s5, s6).
  const refreshedPage2 = mergeRootCatalogPage(headUpdated, {
    revision: 'rev-2',
    after: 'c2-v2',
    sessions: [session('s3', 85), session('s4', 75)],
  });
  assert.equal(refreshedPage2.fetchedCount, 4);
  assert.deepEqual(
    refreshedPage2.sessions.map((s) => s.id),
    ['s1', 's2', 's3', 's4', 's5', 's6'],
  );

  // Reaching the end of the catalog (after === null) drops any remaining stale tail.
  const terminal = mergeRootCatalogPage(refreshedPage2, {
    revision: 'rev-2',
    after: null,
    sessions: [session('s5', 65)],
  });
  assert.equal(terminal.fetchedCount, 5);
  assert.deepEqual(
    terminal.sessions.map((s) => s.id),
    ['s1', 's2', 's3', 's4', 's5'],
  );
});
