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
  disabledQuickToolPrefixes,
  groupQuickTools,
  LEGACY_DISABLED_PLUGINS_KEY,
  LegacyDisabledMigrationError,
  migrateDisabledPlugins,
  migrateLegacyDisabledPlugins,
  pruneLegacyDisabledPlugins,
  quickToolGroups,
  quickToolToggleTargets,
  resolveQuickToolPage,
} from '../app/quick-tools-state.ts';
import { migrateChoices } from '../app/quick-commands.ts';
import {
  hasLegacyLibraryItemUsage,
  migrateUsage,
  parseLibraryToolKinds,
} from '../app/quick-results.ts';

function makeManaged(overrides) {
  return {
    instance: overrides.instance ?? overrides.path,
    path: overrides.path,
    package: {
      id: overrides.packageId,
      revision: overrides.revision ?? 'sha256-test',
    },
    presentation: overrides.presentation ?? {
      displayName: overrides.title ?? overrides.packageId,
      description: '',
    },
    usePackage: overrides.usePackage ?? 'ui',
    structural: overrides.structural ?? false,
    disabled: overrides.disabled ?? false,
    parentDisabled: overrides.parentDisabled ?? false,
    desktopCapabilities: overrides.desktopCapabilities ?? [],
    contributions: overrides.contributions ?? {},
  };
}

function makeMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
    async removeItem(key) {
      map.delete(key);
    },
  };
}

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

test('quickToolToggleTargets toggles dedicated built-in and community host+UI groups while protecting hybrid/root instances', () => {
  const calcUi = makeManaged({
    instance: ['id-calc'],
    path: ['calculator-ui'],
    packageId: 'maka.calculator',
    contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
  });
  const communityHost = makeManaged({
    instance: ['id-comm-host'],
    path: ['community-acme--quick'],
    packageId: 'community.quick',
    usePackage: 'host',
  });
  const communityUi = makeManaged({
    instance: ['id-comm-ui'],
    path: ['community-acme--quick-ui'],
    packageId: 'community.quick',
    usePackage: 'ui',
    contributions: {
      tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      panel: { kind: 'view', contract: 'maka.quick-launcher.panel' },
      prefs: { kind: 'settings', title: { fallback: 'Prefs' } },
    },
  });
  const hybridHost = makeManaged({
    instance: ['id-hybrid-host'],
    path: ['hybrid'],
    packageId: 'community.hybrid',
    usePackage: 'host',
  });
  const hybridUi = makeManaged({
    instance: ['id-hybrid-ui'],
    path: ['hybrid-ui'],
    packageId: 'community.hybrid',
    usePackage: 'ui',
    contributions: {
      tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      stage: { kind: 'stage', title: { fallback: 'Main Stage' } },
    },
  });
  const parentBlocked = makeManaged({
    instance: ['id-child'],
    path: ['parent', 'quick-ui'],
    packageId: 'community.child',
    disabled: true,
    parentDisabled: true,
    contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
  });
  const coreOnly = makeManaged({
    instance: ['id-conv'],
    path: ['conversations-ui'],
    packageId: 'maka.conversations',
    contributions: { session: { kind: 'view', contract: 'maka.conversations.session' } },
  });

  const groups = quickToolGroups([
    calcUi,
    communityHost,
    communityUi,
    hybridHost,
    hybridUi,
    parentBlocked,
    coreOnly,
  ]);
  assert.equal(groups.length, 4);

  const calcGroup = groups.find((g) => g.primary.package.id === 'maka.calculator');
  assert.deepEqual(
    quickToolToggleTargets(calcGroup, false).map((m) => m.instance),
    [['id-calc']],
  );

  const communityGroup = groups.find((g) => g.primary.package.id === 'community.quick');
  assert.deepEqual(
    quickToolToggleTargets(communityGroup, false).map((m) => m.instance),
    [['id-comm-host'], ['id-comm-ui']],
  );

  const hybridGroup = groups.find((g) => g.primary.package.id === 'community.hybrid');
  assert.deepEqual(quickToolToggleTargets(hybridGroup, false), []);

  const blockedGroup = groups.find((g) => g.primary.package.id === 'community.child');
  assert.deepEqual(quickToolToggleTargets(blockedGroup, true), []);
});

test('disabledQuickToolPrefixes collects all disabled quick tool contribution paths from Deployment', () => {
  const instances = [
    makeManaged({
      instance: ['id-lib'],
      path: ['quick-library-ui'],
      packageId: 'maka.quick-library',
      disabled: true,
      contributions: {
        links: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        snippets: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        notes: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        linksSettings: { kind: 'settings', title: { fallback: 'Links' } },
      },
    }),
    makeManaged({
      instance: ['id-calc'],
      path: ['calculator-ui'],
      packageId: 'maka.calculator',
      disabled: false,
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
    makeManaged({
      instance: ['id-child'],
      path: ['sub', 'tool-ui'],
      packageId: 'community.sub',
      disabled: false,
      parentDisabled: true,
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
  ];

  assert.deepEqual(disabledQuickToolPrefixes(instances), [
    'quick-library-ui/links/',
    'quick-library-ui/snippets/',
    'quick-library-ui/notes/',
    'sub/tool-ui/tool/',
  ]);
});

test('migrateLegacyDisabledPlugins migrates in place once, handles CAS conflict retry, and removes legacy key', async () => {
  let revision = 4;
  let conflictOnce = true;
  const disabledSet = new Set(['id-already']);
  const calls = [];
  const baseInstances = () => [
    makeManaged({
      instance: ['id-chat'],
      path: ['quick-chat-ui'],
      packageId: 'maka.quick-chat',
      disabled: disabledSet.has('id-chat'),
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
    makeManaged({
      instance: ['id-lib'],
      path: ['quick-library-ui'],
      packageId: 'maka.quick-library',
      disabled: disabledSet.has('id-lib'),
      contributions: {
        links: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        snippets: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        notes: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      },
    }),
    makeManaged({
      instance: ['id-already'],
      path: ['symbols-ui'],
      packageId: 'maka.symbols',
      disabled: disabledSet.has('id-already'),
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
  ];
  const deployment = {
    async instances() {
      return {
        source: { stateDomain: 'local', deployment: 'app', revision },
        instances: baseInstances(),
      };
    },
    async setEnabled(input) {
      calls.push(input);
      if (conflictOnce) {
        conflictOnce = false;
        revision += 1;
        return { status: 'conflict', currentRevision: revision };
      }
      assert.equal(input.expectedRevision, revision);
      for (const id of [input.instance, ...(input.related ?? [])]) {
        if (!input.enabled) disabledSet.add(id[0]);
      }
      revision += 1;
      return {
        status: 'committed',
        value: { stateDomain: 'local', deployment: 'app', revision },
      };
    },
  };

  const storage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([
      JSON.stringify(['conversations-ui']),
      JSON.stringify(['quick-library-ui', 'links']),
      JSON.stringify(['quick-library-ui', 'snippets']),
      JSON.stringify(['quick-library-ui', 'notes']),
      JSON.stringify(['symbols-ui']),
      JSON.stringify(['nonexistent-ui']),
    ]),
  });

  const first = await migrateLegacyDisabledPlugins(storage, deployment);
  assert.equal(first.migrated, true);
  assert.equal(storage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);
  assert.equal(calls.length, 2);
  assert.deepEqual(
    new Set([calls[1].instance[0], ...(calls[1].related ?? []).map((id) => id[0])]),
    new Set(['id-chat', 'id-lib']),
  );
  assert.equal(disabledSet.has('id-chat'), true);
  assert.equal(disabledSet.has('id-lib'), true);

  // Second run is a no-op (idempotent).
  const second = await migrateLegacyDisabledPlugins(storage, deployment);
  assert.equal(second.migrated, false);
  assert.equal(calls.length, 2);
});

test('migrateLegacyDisabledPlugins cleans up obsolete empty or already-disabled keys without mutating deployment', async () => {
  let mutated = false;
  const deployment = {
    async instances() {
      return {
        source: { stateDomain: 'local', deployment: 'app', revision: 1 },
        instances: [
          makeManaged({
            instance: ['id-calc'],
            path: ['calculator-ui'],
            packageId: 'maka.calculator',
            disabled: true,
            contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
          }),
        ],
      };
    },
    async setEnabled() {
      mutated = true;
      return {
        status: 'committed',
        value: { stateDomain: 'local', deployment: 'app', revision: 2 },
      };
    },
  };

  const storage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([
      JSON.stringify(['calculator-ui']),
      JSON.stringify(['removed-plugin-ui']),
    ]),
  });
  const result = await migrateLegacyDisabledPlugins(storage, deployment);
  assert.equal(result.migrated, true);
  assert.equal(mutated, false);
  assert.equal(storage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);
});

test('migrateLegacyDisabledPlugins raises structured errors on rejection/conflict and converges damaged JSON', async () => {
  const makeDeployment = (mode) => ({
    async instances() {
      return {
        source: { stateDomain: 'local', deployment: 'app', revision: 1 },
        instances: [
          makeManaged({
            instance: ['id-calc'],
            path: ['calculator-ui'],
            packageId: 'maka.calculator',
            disabled: false,
            contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
          }),
        ],
      };
    },
    async setEnabled() {
      if (mode === 'conflict') return { status: 'conflict', currentRevision: 2 };
      return { status: 'rejected', reason: 'instance_unavailable', diagnostic: 'locked' };
    },
  });

  const rejectedStorage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([JSON.stringify(['calculator-ui'])]),
  });
  await assert.rejects(
    () => migrateLegacyDisabledPlugins(rejectedStorage, makeDeployment('rejected')),
    (err) =>
      err instanceof LegacyDisabledMigrationError &&
      err.code === 'rejected' &&
      err.reason === 'locked',
  );
  assert.equal(rejectedStorage.map.has(LEGACY_DISABLED_PLUGINS_KEY), true);

  const conflictStorage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([JSON.stringify(['calculator-ui'])]),
  });
  await assert.rejects(
    () => migrateLegacyDisabledPlugins(conflictStorage, makeDeployment('conflict')),
    (err) => err instanceof LegacyDisabledMigrationError && err.code === 'conflict',
  );
  assert.equal(conflictStorage.map.has(LEGACY_DISABLED_PLUGINS_KEY), true);

  // Corrupted legacy JSON converges by deleting the unreadable key instead of wedging startup forever.
  const damagedStorage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: '{"not":"an array"}',
  });
  const damaged = await migrateLegacyDisabledPlugins(damagedStorage, makeDeployment('rejected'));
  assert.equal(damaged.migrated, true);
  assert.equal(damaged.damaged, true);
  assert.equal(damagedStorage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);
});

test('migrateLegacyDisabledPlugins retries transient errors via hook and preserves key when retries exhaust', async () => {
  let calls = 0;
  let succeedOnSecond = true;
  const deployment = {
    async instances() {
      return {
        source: { stateDomain: 'local', deployment: 'app', revision: 1 },
        instances: [
          makeManaged({
            instance: ['id-calc'],
            path: ['calculator-ui'],
            packageId: 'maka.calculator',
            disabled: false,
            contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
          }),
        ],
      };
    },
    async setEnabled() {
      calls += 1;
      if (calls === 1 || !succeedOnSecond) {
        throw new Error('client journal still has active preparation');
      }
      return {
        status: 'committed',
        value: { stateDomain: 'local', deployment: 'app', revision: 2 },
      };
    },
  };

  const storage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([JSON.stringify(['calculator-ui'])]),
  });
  const res = await migrateLegacyDisabledPlugins(storage, deployment, {
    shouldRetryError: async () => true,
  });
  assert.equal(res.migrated, true);
  assert.equal(calls, 2);
  assert.equal(storage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);

  succeedOnSecond = false;
  const stuckStorage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([JSON.stringify(['calculator-ui'])]),
  });
  await assert.rejects(
    () =>
      migrateLegacyDisabledPlugins(stuckStorage, deployment, {
        shouldRetryError: async () => true,
      }),
    /client journal still has active preparation/,
  );
  assert.equal(stuckStorage.map.has(LEGACY_DISABLED_PLUGINS_KEY), true);
});

test('pruneLegacyDisabledPlugins removes explicitly toggled plugins so residual migration cannot revert user intent', async () => {
  const storage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([
      JSON.stringify(['conversations-ui']),
      JSON.stringify(['calculator-ui']),
    ]),
  });
  const prunedFirst = await pruneLegacyDisabledPlugins(storage, [['quick-chat-ui']]);
  assert.equal(prunedFirst, true);
  assert.deepEqual(JSON.parse(storage.map.get(LEGACY_DISABLED_PLUGINS_KEY)), [
    JSON.stringify(['calculator-ui']),
  ]);

  const prunedSecond = await pruneLegacyDisabledPlugins(storage, [['calculator-ui']]);
  assert.equal(prunedSecond, true);
  assert.equal(storage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);

  const prunedEmpty = await pruneLegacyDisabledPlugins(storage, [['calculator-ui']]);
  assert.equal(prunedEmpty, false);
});
