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
  allocateGroupBase,
  entryLabel,
  groupEnabledState,
  groupManagedInstances,
  visibleDetailFieldSections,
} from '../app/pluginGrouping.ts';

function makeInstance(overrides) {
  return {
    instance: [overrides.id ?? overrides.path.join('/')],
    path: overrides.path,
    package: {
      id: overrides.packageId,
      revision: overrides.revision ?? 'sha256-aaa',
    },
    usePackage: overrides.usePackage ?? 'host',
    structural: overrides.structural ?? false,
    disabled: overrides.disabled ?? false,
    parentDisabled: overrides.parentDisabled ?? false,
    presentation: overrides.presentation ?? { displayName: overrides.title ?? overrides.packageId },
    desktopCapabilities: overrides.desktopCapabilities ?? [],
  };
}

test('merges multi-entry community plugin instances into one group with stable ordering', () => {
  const ui = makeInstance({
    path: ['community-m4n5ter--maka-open-artifacts-ui'],
    packageId: 'community.open-artifacts',
    usePackage: 'ui',
    title: 'Open Artifacts',
  });
  const tools = makeInstance({
    path: ['community-m4n5ter--maka-open-artifacts-tools'],
    packageId: 'community.open-artifacts',
    usePackage: { hostEntry: 'tools' },
    title: 'Open Artifacts',
  });
  const bridge = makeInstance({
    path: ['community-m4n5ter--maka-open-artifacts-bridge'],
    packageId: 'community.open-artifacts',
    usePackage: { hostEntry: 'bridge' },
    title: 'Open Artifacts',
  });

  const groups = groupManagedInstances([ui, tools, bridge]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].baseName, 'community-m4n5ter--maka-open-artifacts');
  assert.deepEqual(
    groups[0].members.map((m) => entryLabel(m)),
    ['bridge', 'tools', 'ui'],
  );
  assert.equal(groups[0].primary.path[0], 'community-m4n5ter--maka-open-artifacts-bridge');
});

test('merges built-in host + ui pairs into one group', () => {
  const notesUi = makeInstance({
    path: ['notes-ui'],
    packageId: 'maka.notes',
    usePackage: 'ui',
    title: 'Notes',
  });
  const notesHost = makeInstance({
    path: ['notes'],
    packageId: 'maka.notes',
    usePackage: 'host',
    title: 'Notes',
  });

  const groups = groupManagedInstances([notesUi, notesHost]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].baseName, 'notes');
  assert.deepEqual(
    groups[0].members.map((m) => entryLabel(m)),
    ['host', 'ui'],
  );
  assert.equal(groups[0].primary.path[0], 'notes');
});

test('keeps distinct same-package instances separate (e.g. multiple acp executors or second install)', () => {
  const claude = makeInstance({
    path: ['acp-claude'],
    packageId: 'maka.agent.acp-executor',
    usePackage: 'host',
  });
  const codex = makeInstance({
    path: ['acp-codex'],
    packageId: 'maka.agent.acp-executor',
    usePackage: 'host',
  });
  const firstTools = makeInstance({
    path: ['community-foo--bar-tools'],
    packageId: 'community.bar',
    usePackage: { hostEntry: 'tools' },
  });
  const secondTools = makeInstance({
    path: ['community-foo--bar-tools-2'],
    packageId: 'community.bar',
    usePackage: { hostEntry: 'tools' },
  });

  const groups = groupManagedInstances([claude, codex, firstTools, secondTools]);
  assert.equal(groups.length, 4);
});

test('never merges nested composition children even with same package id', () => {
  const childA = makeInstance({
    path: ['root', 'child-a'],
    packageId: 'maka.child',
    usePackage: 'host',
  });
  const childB = makeInstance({
    path: ['root', 'child-b'],
    packageId: 'maka.child',
    usePackage: 'ui',
  });

  const groups = groupManagedInstances([childA, childB]);
  assert.equal(groups.length, 2);
});

test('allocateGroupBase avoids partial suffix collision while preserving community repo slugs', () => {
  const taken = new Set(['community-org--tool-ui']);
  const base = allocateGroupBase('community-org--tool', ['', '-ui'], taken);
  assert.equal(base, 'community2-org--tool');

  const existing = makeInstance({
    path: ['community-org--tool-ui'],
    packageId: 'community.tool-ui-only',
    usePackage: 'ui',
  });
  const installedHost = makeInstance({
    path: [base],
    packageId: 'community.tool',
    usePackage: 'host',
  });
  const installedUi = makeInstance({
    path: [`${base}-ui`],
    packageId: 'community.tool',
    usePackage: 'ui',
  });

  const groups = groupManagedInstances([existing, installedHost, installedUi]);
  assert.equal(groups.length, 2);
  const toolGroup = groups.find((g) => g.primary.package.id === 'community.tool');
  assert.equal(toolGroup.members.length, 2);
  assert.equal(toolGroup.baseName, 'community2-org--tool');

  assert.equal(
    allocateGroupBase('community-org--tool-2', [''], new Set(['community-org--tool-2'])),
    'community2-org--tool-2',
  );
  assert.equal(
    allocateGroupBase('community2-org--tool', [''], new Set(['community2-org--tool'])),
    'community3-org--tool',
  );
  assert.equal(
    allocateGroupBase('custom-plugin', [''], new Set(['custom-plugin'])),
    'custom-plugin-2',
  );
});

test('reports partial enabled state accurately', () => {
  const a = makeInstance({ path: ['p'], packageId: 'pkg', disabled: false });
  const b = makeInstance({ path: ['p-ui'], packageId: 'pkg', usePackage: 'ui', disabled: true });

  assert.deepEqual(groupEnabledState([a, b]), {
    allDisabled: false,
    allEnabled: false,
    partial: true,
    allParentDisabled: false,
  });
  assert.deepEqual(groupEnabledState([a]), {
    allDisabled: false,
    allEnabled: true,
    partial: false,
    allParentDisabled: false,
  });
  assert.deepEqual(groupEnabledState([b]), {
    allDisabled: true,
    allEnabled: false,
    partial: false,
    allParentDisabled: false,
  });
});

test('groups companion -host entry with existing UI instance without splitting literal -host repos', () => {
  // UI-only -> Host + UI upgrade allocates "<base>-host" while UI retains "<base>".
  const upgradedUi = makeInstance({
    path: ['community-acme--demo'],
    packageId: 'community.demo',
    usePackage: 'ui',
  });
  const upgradedHost = makeInstance({
    path: ['community-acme--demo-host'],
    packageId: 'community.demo',
    usePackage: 'host',
  });
  const upgradedGroups = groupManagedInstances([upgradedUi, upgradedHost]);
  assert.equal(upgradedGroups.length, 1);
  assert.equal(upgradedGroups[0].baseName, 'community-acme--demo');
  assert.deepEqual(
    upgradedGroups[0].members.map((m) => m.path[0]),
    ['community-acme--demo-host', 'community-acme--demo'],
  );

  // A repo literally named "acme/my-host" with Host + UI must stay grouped under "community-acme--my-host".
  const literalHost = makeInstance({
    path: ['community-acme--my-host'],
    packageId: 'community.my-host',
    usePackage: 'host',
  });
  const literalUi = makeInstance({
    path: ['community-acme--my-host-ui'],
    packageId: 'community.my-host',
    usePackage: 'ui',
  });
  const literalGroups = groupManagedInstances([literalHost, literalUi]);
  assert.equal(literalGroups.length, 1);
  assert.equal(literalGroups[0].baseName, 'community-acme--my-host');

  // A standalone host-only repo literally ending in "-host" keeps its full baseName.
  const standaloneHost = groupManagedInstances([literalHost]);
  assert.equal(standaloneHost.length, 1);
  assert.equal(standaloneHost[0].baseName, 'community-acme--my-host');
});

test('visibleDetailFieldSections omits empty root pages but preserves nested group pages', () => {
  const emptyHost = { instance: makeInstance({ path: ['empty'] }), page: { fields: [] } };
  const configuredHost = {
    instance: makeInstance({ path: ['configured'] }),
    page: { fields: [{ key: 'token' }] },
  };

  assert.deepEqual(visibleDetailFieldSections(null), []);
  assert.deepEqual(visibleDetailFieldSections({ kind: 'group', pages: [emptyHost] }), []);
  assert.deepEqual(
    visibleDetailFieldSections({ kind: 'group', pages: [emptyHost, configuredHost] }),
    [configuredHost],
  );
  assert.deepEqual(
    visibleDetailFieldSections({
      kind: 'nested',
      instance: emptyHost.instance,
      page: emptyHost.page,
    }),
    [emptyHost],
  );
});
