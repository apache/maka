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
  collectSharedSwitchFootnotes,
  disabledQuickToolPrefixes,
  formatQuickToolSummary,
  groupQuickTools,
  isPureQuickToolUiInstance,
  LEGACY_DISABLED_PLUGINS_KEY,
  migrateDisabledPlugins,
  migrateLegacyDisabledPlugins,
  planLegacyDisabledMigration,
  quickToolGroups,
  quickToolToggleTargets,
  resolveQuickToolPage,
  standaloneQuickTools,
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
    async removeItem(key) {
      map.delete(key);
    },
  };
}

test('migrateDisabledPlugins rewrites legacy conversations, notes, and full quick-library sub-keys in place', () => {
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
      JSON.stringify(['quick-notes-ui']),
      JSON.stringify(['quick-library-ui']),
      JSON.stringify(['calculator-ui']),
    ]),
  );

  const second = migrateDisabledPlugins(first.value);
  assert.equal(second.migrated, false);
  assert.deepEqual(second.value, first.value);
});

test('migrateDisabledPlugins maps legacy quick-library notes to quick-notes-ui and drops partial library sub-keys', () => {
  const notesOnly = migrateDisabledPlugins([
    JSON.stringify(['quick-library-ui', 'notes']),
    JSON.stringify(['symbols-ui']),
  ]);
  assert.equal(notesOnly.migrated, true);
  assert.deepEqual(notesOnly.value, [
    JSON.stringify(['symbols-ui']),
    JSON.stringify(['quick-notes-ui']),
  ]);

  const partial = migrateDisabledPlugins([
    JSON.stringify(['quick-library-ui', 'links']),
    JSON.stringify(['symbols-ui']),
  ]);
  assert.equal(partial.migrated, true);
  assert.deepEqual(partial.value, [JSON.stringify(['symbols-ui'])]);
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
    'quick-notes-ui/tool/notes': { alias: 'memo' },
  });
  assert.equal(migrateChoices(choices.value).migrated, false);

  const fromMidNotes = migrateChoices({
    'quick-library-ui/notes/notes': { alias: 'n' },
  });
  assert.equal(fromMidNotes.migrated, true);
  assert.deepEqual(fromMidNotes.value, { 'quick-notes-ui/tool/notes': { alias: 'n' } });

  const usage = migrateUsage({
    'quick-library-ui/tool/links': { uses: 3, lastUsed: 100 },
    'quick-library-ui/tool/notes': { uses: 2, lastUsed: 90 },
  });
  assert.equal(usage.migrated, true);
  assert.deepEqual(usage.value, {
    'quick-library-ui/links/links': { uses: 3, lastUsed: 100 },
    'quick-notes-ui/tool/notes': { uses: 2, lastUsed: 90 },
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
    'quick-library-ui/notes/uuid-note-2': { uses: 3, lastUsed: 250 },
    'quick-library-ui/tool/uuid-deleted': { uses: 9, lastUsed: 50 },
    'calculator-ui/tool/calc': { uses: 3, lastUsed: 300 },
  };
  assert.equal(hasLegacyLibraryItemUsage(raw), true);

  // Without library lookup (e.g. failed read), quick-library-ui/tool/<uuid> keys stay untouched,
  // while unambiguous quick-library-ui/notes/<uuid> keys still migrate immediately.
  const deferred = migrateUsage(raw, null);
  assert.equal(deferred.migrated, true);
  assert.equal(deferred.value['quick-notes-ui/tool/uuid-note-2']?.uses, 3);
  assert.equal(deferred.value['quick-library-ui/tool/uuid-note']?.uses, 5);

  const migrated = migrateUsage(raw, libraryKinds);
  assert.equal(migrated.migrated, true);
  assert.deepEqual(migrated.value, {
    'quick-library-ui/links/uuid-link': { uses: 4, lastUsed: 100 },
    'quick-library-ui/snippets/uuid-snip': { uses: 3, lastUsed: 120 },
    'quick-notes-ui/tool/uuid-note': { uses: 5, lastUsed: 200 },
    'quick-notes-ui/tool/uuid-note-2': { uses: 3, lastUsed: 250 },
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

test('tools with their own titled settings pages stand alone, whether or not their plugin is on', () => {
  const tool = { kind: 'view', contract: 'maka.quick-launcher.tool' };
  const page = (fallback) => ({ kind: 'settings', title: { fallback } });
  const library = {
    links: tool,
    linksSettings: page('Quick Links'),
    snippets: tool,
    snippetsSettings: page('Text Snippets'),
  };
  for (const disabled of [false, true])
    assert.deepEqual(
      standaloneQuickTools(
        makeManaged({ path: ['quick-library-ui'], disabled, contributions: library }),
      ),
      [
        { id: 'links', title: { fallback: 'Quick Links' } },
        { id: 'snippets', title: { fallback: 'Text Snippets' } },
      ],
    );

  for (const contributions of [
    // Two tools without pages of their own, as Quick Notes has.
    { tool, todos: tool },
    { links: tool, linksSettings: page('Quick Links'), snippets: tool },
    { tool, preferences: page('Preferences') },
    { tool, toolSettings: page('Only tool') },
    {},
  ])
    assert.deepEqual(standaloneQuickTools(makeManaged({ path: ['other-ui'], contributions })), []);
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

test('isPureQuickToolUiInstance distinguishes pure Quick Tool plugins from stage/root/command/renderer plugins', () => {
  assert.equal(
    isPureQuickToolUiInstance({
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        panel: { kind: 'view', contract: 'maka.quick-launcher.panel' },
        prefs: { kind: 'settings', title: { fallback: 'Prefs' } },
      },
    }),
    true,
  );
  assert.equal(
    isPureQuickToolUiInstance({
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        stage: { kind: 'stage', title: { fallback: 'Stage' } },
      },
    }),
    false,
  );
  assert.equal(
    isPureQuickToolUiInstance({
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        cmd: { kind: 'command', title: { fallback: 'Cmd' } },
      },
    }),
    false,
  );
  assert.equal(
    isPureQuickToolUiInstance({
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        renderer: { kind: 'tool_renderer', presentation: 'custom' },
      },
    }),
    false,
  );
  assert.equal(
    isPureQuickToolUiInstance({
      contributions: {
        prefs: { kind: 'settings', title: { fallback: 'Only Settings' } },
      },
    }),
    false,
  );
});

test('planLegacyDisabledMigration and migrateLegacyDisabledPlugins migrate once and converge damaged JSON', async () => {
  const instances = [
    makeManaged({
      instance: ['id-chat'],
      path: ['quick-chat-ui'],
      packageId: 'maka.quick-chat',
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
    makeManaged({
      instance: ['id-already'],
      path: ['symbols-ui'],
      packageId: 'maka.symbols',
      disabled: true,
      contributions: { tool: { kind: 'view', contract: 'maka.quick-launcher.tool' } },
    }),
  ];
  assert.deepEqual(
    planLegacyDisabledMigration(
      [JSON.stringify(['conversations-ui']), JSON.stringify(['symbols-ui'])],
      instances,
    ),
    { targetsToDisable: [['id-chat']] },
  );

  let revision = 1;
  const disabled = new Set(['id-already']);
  const deployment = {
    async instances() {
      return {
        source: { stateDomain: 'local', deployment: 'app', revision },
        instances: instances.map((item) => ({
          ...item,
          disabled: disabled.has(item.instance[0]),
        })),
      };
    },
    async setEnabled(input) {
      for (const id of [input.instance, ...(input.related ?? [])]) {
        if (!input.enabled) disabled.add(id[0]);
      }
      revision += 1;
      return { status: 'committed', value: { stateDomain: 'local', deployment: 'app', revision } };
    },
  };

  const storage = makeMemoryStorage({
    [LEGACY_DISABLED_PLUGINS_KEY]: JSON.stringify([JSON.stringify(['conversations-ui'])]),
  });
  const first = await migrateLegacyDisabledPlugins(storage, deployment);
  assert.equal(first.migrated, true);
  assert.equal(disabled.has('id-chat'), true);
  assert.equal(storage.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);

  const second = await migrateLegacyDisabledPlugins(storage, deployment);
  assert.equal(second.migrated, false);

  const damaged = makeMemoryStorage({ [LEGACY_DISABLED_PLUGINS_KEY]: '{"not":"an array"}' });
  assert.equal((await migrateLegacyDisabledPlugins(damaged, deployment)).migrated, true);
  assert.equal(damaged.map.has(LEGACY_DISABLED_PLUGINS_KEY), false);
});

test('planLegacyDisabledMigration expands raw whole-group quick-library-ui to quick-notes-ui without expanding partial sub-keys', () => {
  const instances = [
    makeManaged({
      instance: ['id-lib'],
      path: ['quick-library-ui'],
      packageId: 'maka.quick-library',
      contributions: {
        links: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        snippets: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      },
    }),
    makeManaged({
      instance: ['id-notes'],
      path: ['quick-notes-ui'],
      packageId: 'maka.quick-notes',
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      },
    }),
  ];

  // Whole-group disable written before quick-notes-ui split out disables both quick-library-ui and quick-notes-ui.
  assert.deepEqual(planLegacyDisabledMigration([JSON.stringify(['quick-library-ui'])], instances), {
    targetsToDisable: [['id-lib'], ['id-notes']],
  });

  // Disabling only links + snippets leaves quick-notes-ui enabled.
  assert.deepEqual(
    planLegacyDisabledMigration(
      [
        JSON.stringify(['quick-library-ui', 'links']),
        JSON.stringify(['quick-library-ui', 'snippets']),
      ],
      instances,
    ),
    { targetsToDisable: [['id-lib']] },
  );
});

test('migrateChoices and migrateUsage upgrade legacy bot quick-launcher keys to baka in place', () => {
  const choices = migrateChoices({
    'quick-chat-ui/tool/bot': { shortcut: 'mod+shift+b', alias: 'bk' },
    'conversations-ui/quickConversations/bot': { alias: 'old' },
    'maka.quick-chat/bot': { alias: 'cmd' },
  });
  assert.equal(choices.migrated, true);
  assert.deepEqual(choices.value, {
    'quick-chat-ui/tool/baka': { shortcut: 'mod+shift+b', alias: 'bk' },
    'maka.quick-chat/baka': { alias: 'cmd' },
  });
  assert.equal(migrateChoices(choices.value).migrated, false);

  const usage = migrateUsage({
    'quick-chat-ui/tool/bot': { uses: 3, lastUsed: 100 },
    'conversations-ui/quickConversations/bot': { uses: 2, lastUsed: 200 },
    'maka.quick-chat/bot': { uses: 1, lastUsed: 150 },
  });
  assert.equal(usage.migrated, true);
  assert.deepEqual(usage.value, {
    'quick-chat-ui/tool/baka': { uses: 5, lastUsed: 200 },
    'maka.quick-chat/baka': { uses: 1, lastUsed: 150 },
  });
  assert.equal(migrateUsage(usage.value).migrated, false);
});

test('formatQuickToolSummary emits at most one core dimension in priority order and excludes shared-switch prose', () => {
  const commandsLabel = (count) => `${count} commands`;

  // Disabled plugin shows no summary.
  assert.equal(
    formatQuickToolSummary({
      enabled: false,
      commandCount: 3,
      shortcuts: ['⌘⇧A'],
      aliases: ['ss'],
      commandsLabel,
    }),
    undefined,
  );

  // Shortcut takes priority over alias and command count.
  assert.equal(
    formatQuickToolSummary({
      enabled: true,
      commandCount: 3,
      shortcuts: ['⌘⇧A', '⌘⇧B'],
      aliases: ['ss'],
      commandsLabel,
    }),
    '⌘⇧A',
  );

  // Alias takes priority over command count when no shortcut is bound.
  assert.equal(
    formatQuickToolSummary({
      enabled: true,
      commandCount: 2,
      shortcuts: [],
      aliases: ['note'],
      commandsLabel,
    }),
    'note',
  );

  // Command count appears when more than one command exists without shortcut/alias.
  assert.equal(
    formatQuickToolSummary({
      enabled: true,
      commandCount: 2,
      shortcuts: [],
      aliases: [],
      commandsLabel,
    }),
    '2 commands',
  );

  // Single command without shortcut or alias stays clean.
  assert.equal(
    formatQuickToolSummary({
      enabled: true,
      commandCount: 1,
      shortcuts: [],
      aliases: [],
      commandsLabel,
    }),
    undefined,
  );

  assert.deepEqual(
    collectSharedSwitchFootnotes([
      {
        key: 'screenshot-ui/tool',
        title: 'Screenshot',
        group: { id: 'g-shot' },
        sharesSwitchWith: [],
      },
      {
        key: 'quick-library-ui/links',
        title: 'Quick Links',
        group: { id: 'g-library' },
        sharesSwitchWith: ['Text Snippets'],
      },
      {
        key: 'quick-library-ui/snippets',
        title: 'Text Snippets',
        group: { id: 'g-library' },
        sharesSwitchWith: ['Quick Links'],
      },
      // Three-tool shared group also collapses to a single combined footnote.
      {
        key: 'suite-ui/a',
        title: 'Alpha',
        group: { id: 'g-suite' },
        sharesSwitchWith: ['Beta', 'Gamma'],
      },
      {
        key: 'suite-ui/b',
        title: 'Beta',
        group: { id: 'g-suite' },
        sharesSwitchWith: ['Alpha', 'Gamma'],
      },
      {
        key: 'suite-ui/c',
        title: 'Gamma',
        group: { id: 'g-suite' },
        sharesSwitchWith: ['Alpha', 'Beta'],
      },
      // Separate group with overlapping title retains its own distinct group key.
      {
        key: 'community-links/tool',
        title: 'Quick Links',
        group: { id: 'g-community' },
        sharesSwitchWith: ['Extra'],
      },
      // Entries without a group object deduplicate by sorted member names.
      { key: 'ungrouped/one', title: 'One', group: null, sharesSwitchWith: ['Two'] },
      { key: 'ungrouped/two', title: 'Two', group: null, sharesSwitchWith: ['One'] },
    ]),
    [
      { key: 'g-library', names: ['Quick Links', 'Text Snippets'] },
      { key: 'g-suite', names: ['Alpha', 'Beta', 'Gamma'] },
      { key: 'g-community', names: ['Quick Links', 'Extra'] },
      { key: 'members:One\0Two', names: ['One', 'Two'] },
    ],
  );
});
