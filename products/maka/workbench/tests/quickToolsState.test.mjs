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
import {
  groupQuickTools,
  migrateDisabledPlugins,
  resolveQuickToolPage,
} from '../app/quick-tools-state.ts';
import { migrateChoices } from '../app/quick-commands.ts';
import {
  hasLegacyLibraryItemUsage,
  migrateUsage,
  parseLibraryToolKinds,
} from '../app/quick-results.ts';

test('migrateDisabledPlugins rewrites legacy conversations and full quick-library sub-keys in place', () => {
  const first = migrateDisabledPlugins([
    JSON.stringify(['conversations-ui']),
    JSON.stringify(['quick-library-ui', 'links']),
    JSON.stringify(['quick-library-ui', 'snippets']),
    JSON.stringify(['quick-library-ui', 'notes']),
    JSON.stringify(['calculator-ui']),
  ]);
  assert.equal(first.migrated, true);
  assert.deepEqual(
    new Set(first.value),
    new Set([
      JSON.stringify(['quick-chat-ui']),
      JSON.stringify(['quick-library-ui']),
      JSON.stringify(['calculator-ui']),
    ]),
  );

  const second = migrateDisabledPlugins(first.value);
  assert.equal(second.migrated, false);
  assert.deepEqual(second.value, first.value);
});

test('migrateDisabledPlugins drops partial quick-library sub-keys without disabling the whole plugin', () => {
  const result = migrateDisabledPlugins([
    JSON.stringify(['quick-library-ui', 'notes']),
    JSON.stringify(['symbols-ui']),
  ]);
  assert.equal(result.migrated, true);
  assert.deepEqual(result.value, [JSON.stringify(['symbols-ui'])]);
});

test('migrateChoices and migrateUsage rewrite legacy quick-library entry keys without clobbering new keys', () => {
  const choices = migrateChoices({
    'quick-library-ui/tool/links': { alias: 'go', shortcut: 'alt+l' },
    'quick-library-ui/tool/snippets': { alias: 'old' },
    'quick-library-ui/snippets/snippets': { alias: 'new' },
    'quick-library-ui/tool/notes': { alias: 'memo' },
  });
  assert.equal(choices.migrated, true);
  assert.deepEqual(choices.value, {
    'quick-library-ui/links/links': { alias: 'go', shortcut: 'alt+l' },
    'quick-library-ui/snippets/snippets': { alias: 'new' },
    'quick-library-ui/notes/notes': { alias: 'memo' },
  });
  assert.equal(migrateChoices(choices.value).migrated, false);

  const usage = migrateUsage({
    'quick-library-ui/tool/links': { uses: 3, lastUsed: 100 },
    'quick-library-ui/tool/notes': { uses: 2, lastUsed: 90 },
  });
  assert.equal(usage.migrated, true);
  assert.deepEqual(usage.value, {
    'quick-library-ui/links/links': { uses: 3, lastUsed: 100 },
    'quick-library-ui/notes/notes': { uses: 2, lastUsed: 90 },
  });
  assert.equal(migrateUsage(usage.value).migrated, false);
});

test('migrateUsage rewrites remembered quick-library UUID keys by item kind and purges orphan legacy keys', () => {
  const libraryKinds = parseLibraryToolKinds(
    JSON.stringify([
      { id: 'uuid-link', kind: 'link', name: 'Docs', value: 'https://example.com' },
      { id: 'uuid-snip', kind: 'snippet', name: 'Sig', value: 'Regards' },
      { id: 'uuid-note', kind: 'note', name: 'Todo', value: 'Check PR' },
    ]),
  );
  const raw = {
    'quick-library-ui/tool/uuid-link': { uses: 4, lastUsed: 100 },
    'quick-library-ui/tool/uuid-snip': { uses: 2, lastUsed: 80 },
    'quick-library-ui/snippets/uuid-snip': { uses: 1, lastUsed: 120 },
    'quick-library-ui/tool/uuid-note': { uses: 5, lastUsed: 200 },
    'quick-library-ui/tool/uuid-deleted': { uses: 9, lastUsed: 50 },
    'calculator-ui/tool/calc': { uses: 3, lastUsed: 300 },
  };
  assert.equal(hasLegacyLibraryItemUsage(raw), true);

  // Without library lookup (e.g. failed read), UUID keys are preserved untouched for retry.
  const deferred = migrateUsage(raw, null);
  assert.equal(deferred.migrated, false);
  assert.deepEqual(deferred.value, raw);

  const migrated = migrateUsage(raw, libraryKinds);
  assert.equal(migrated.migrated, true);
  assert.deepEqual(migrated.value, {
    'quick-library-ui/links/uuid-link': { uses: 4, lastUsed: 100 },
    'quick-library-ui/snippets/uuid-snip': { uses: 3, lastUsed: 120 },
    'quick-library-ui/notes/uuid-note': { uses: 5, lastUsed: 200 },
    'calculator-ui/tool/calc': { uses: 3, lastUsed: 300 },
  });
  assert.equal(hasLegacyLibraryItemUsage(migrated.value), false);
  assert.equal(migrateUsage(migrated.value, libraryKinds).migrated, false);
});

test('resolveQuickToolPage matches <toolId>Settings for multi-tool plugins and falls back only for single-tool plugins', () => {
  const libLinks = { id: 'links', instance: { instance: ['lib-id'], path: ['quick-library-ui'] } };
  const libNotes = { id: 'notes', instance: { instance: ['lib-id'], path: ['quick-library-ui'] } };
  const libExtra = { id: 'extra', instance: { instance: ['lib-id'], path: ['quick-library-ui'] } };
  const dict = { id: 'tool', instance: { instance: ['dict-id'], path: ['dictation-ui'] } };
  const allTools = [libLinks, libNotes, libExtra, dict];
  const allSettings = [
    { id: 'linksSettings', instance: { instance: ['lib-id'], path: ['quick-library-ui'] } },
    { id: 'notesSettings', instance: { instance: ['lib-id'], path: ['quick-library-ui'] } },
    { id: 'preferences', instance: { instance: ['dict-id'], path: ['dictation-ui'] } },
  ];

  assert.equal(resolveQuickToolPage(libLinks, allTools, allSettings)?.id, 'linksSettings');
  assert.equal(resolveQuickToolPage(libNotes, allTools, allSettings)?.id, 'notesSettings');
  assert.equal(resolveQuickToolPage(libExtra, allTools, allSettings), undefined);
  assert.equal(resolveQuickToolPage(dict, allTools, allSettings)?.id, 'preferences');
});

test('groupQuickTools preserves single-tool keys and collapses multi-tool instances by path', () => {
  const calc = { key: 'calc/tool', instance: { path: ['calculator-ui'] } };
  const links = { key: 'lib/links', instance: { path: ['quick-library-ui'] } };
  const snippets = { key: 'lib/snippets', instance: { path: ['quick-library-ui'] } };
  const notes = { key: 'lib/notes', instance: { path: ['quick-library-ui'] } };
  const sym = { key: 'sym/tool', instance: { path: ['symbols-ui'] } };

  const groups = groupQuickTools([calc, links, snippets, notes, sym]);
  assert.equal(groups.length, 3);
  assert.equal(groups[0].key, 'calc/tool');
  assert.equal(groups[0].tools.length, 1);
  assert.equal(groups[1].key, JSON.stringify(['quick-library-ui']));
  assert.deepEqual(
    groups[1].tools.map((t) => t.key),
    ['lib/links', 'lib/snippets', 'lib/notes'],
  );
  assert.equal(groups[2].key, 'sym/tool');
});
