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

import test from 'node:test';
import assert from 'node:assert/strict';
import {
  createLegacyQuickNotesMigrator,
  formatLegacyQuickNoteMarkdown,
  migrateLegacyQuickNotes,
} from '../app/quick-notes-migration.ts';
import {
  invalidatePreviewCache,
  noteFolder,
  noteSummaryDetail,
  stripFrontmatter,
  upsertPreviewCache,
} from '../../../../plugins/application/quick-notes/notes.ts';

function memoryStorage(initial) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
  };
}

test('migrateLegacyQuickNotes migrates usage first, creates Host notes with original UUIDs, and preserves links/snippets', async () => {
  const storage = memoryStorage({
    'maka.quick-library.items': JSON.stringify([
      { id: 'link-1', kind: 'link', name: 'Docs', value: 'https://example.com' },
      { id: 'note-1', kind: 'note', name: 'Release', value: 'Ship 0.3' },
      { id: 'note-2', kind: 'note', name: 'Already headed', value: '# Already headed\n\nBody' },
      { id: 'snip-1', kind: 'snippet', name: 'Sign', value: 'Thanks' },
    ]),
    'maka.quick-launcher.usage': JSON.stringify({
      'quick-library-ui/tool/note-1': { uses: 4, lastUsed: 100 },
      'quick-library-ui/notes/note-2': { uses: 2, lastUsed: 200 },
      'quick-library-ui/tool/link-1': { uses: 3, lastUsed: 150 },
    }),
  });
  const created = [];

  const result = await migrateLegacyQuickNotes({
    storage,
    async createNote(input) {
      created.push(input);
    },
  });

  assert.deepEqual(result, { migratedCount: 2, cleanedLibrary: true });
  assert.deepEqual(created, [
    { id: 'note-1', title: 'Release', content: '# Release\n\nShip 0.3' },
    { id: 'note-2', title: 'Already headed', content: '# Already headed\n\nBody' },
  ]);

  const remaining = JSON.parse(storage.map.get('maka.quick-library.items'));
  assert.deepEqual(
    remaining.map((item) => item.id),
    ['link-1', 'snip-1'],
  );

  const migratedUsage = JSON.parse(storage.map.get('maka.quick-launcher.usage'));
  assert.deepEqual(migratedUsage, {
    'quick-notes-ui/tool/note-1': { uses: 4, lastUsed: 100 },
    'quick-notes-ui/tool/note-2': { uses: 2, lastUsed: 200 },
    'quick-library-ui/links/link-1': { uses: 3, lastUsed: 150 },
  });
});

test('migrateLegacyQuickNotes treats notes_already_exists as idempotent and keeps legacy data on transient failure', async () => {
  const initialLibrary = JSON.stringify([
    { id: 'note-1', kind: 'note', name: 'First', value: 'One' },
    { id: 'note-2', kind: 'note', name: 'Second', value: 'Two' },
  ]);
  const storage = memoryStorage({ 'maka.quick-library.items': initialLibrary });
  let attempts = 0;

  await assert.rejects(
    migrateLegacyQuickNotes({
      storage,
      async createNote(input) {
        attempts += 1;
        if (input.id === 'note-2') throw new Error('host_disconnected');
      },
    }),
    /host_disconnected/,
  );
  assert.equal(attempts, 2);
  assert.equal(storage.map.get('maka.quick-library.items'), initialLibrary);

  const secondPass = [];
  const retry = await migrateLegacyQuickNotes({
    storage,
    async createNote(input) {
      secondPass.push(input.id);
      if (input.id === 'note-1') {
        throw new Error('notes_already_exists: note note-1 already exists');
      }
    },
  });
  assert.deepEqual(secondPass, ['note-1', 'note-2']);
  assert.deepEqual(retry, { migratedCount: 2, cleanedLibrary: true });
  assert.deepEqual(JSON.parse(storage.map.get('maka.quick-library.items')), []);
});

test('createLegacyQuickNotesMigrator deduplicates concurrent callers and skips when notes service is absent', async () => {
  const storage = memoryStorage({
    'maka.quick-library.items': JSON.stringify([
      { id: 'note-1', kind: 'note', name: 'Scratch', value: 'Hello' },
    ]),
  });
  let calls = 0;
  let available = false;
  const run = createLegacyQuickNotesMigrator(
    storage,
    async () => {
      calls += 1;
      await new Promise((resolve) => setTimeout(resolve, 10));
    },
    async () => available,
  );

  await run();
  assert.equal(calls, 0);

  available = true;
  await Promise.all([run(), run(), run()]);
  assert.equal(calls, 1);

  await run();
  assert.equal(calls, 1);
});

test('quick-notes helpers strip frontmatter, format details, and enforce bounded LRU preview cache', () => {
  assert.equal(
    stripFrontmatter('---\ntitle: Plan\ntags: [work]\n---\n\n# Plan\n\nBody text'),
    '# Plan\n\nBody text',
  );
  assert.equal(formatLegacyQuickNoteMarkdown('Empty', '   '), '# Empty\n\n');
  assert.equal(noteFolder('projects/maka/spec'), 'projects/maka');
  assert.equal(noteFolder('root-note'), null);
  assert.equal(noteSummaryDetail({ id: 'work/spec', tags: ['eng', 'ui'] }), 'work · #eng #ui');
  assert.equal(
    noteSummaryDetail({ id: 'work/spec', tags: ['eng'] }, '  matched   line\nhere  '),
    'matched line here',
  );

  let cache = new Map();
  cache = upsertPreviewCache(cache, 'a', '1', 2);
  cache = upsertPreviewCache(cache, 'b', '2', 2);
  cache = upsertPreviewCache(cache, 'a', '1-fresh', 2);
  cache = upsertPreviewCache(cache, 'c', '3', 2);
  assert.deepEqual([...cache.keys()], ['a', 'c']);

  assert.equal(invalidatePreviewCache(cache, ['missing']), null);
  const invalidated = invalidatePreviewCache(cache, ['a']);
  assert.deepEqual([...invalidated.keys()], ['c']);
});
