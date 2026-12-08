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
import { groupManagedInstances } from '../app/pluginGrouping.ts';
import {
  buildRemovePluginEdits,
  buildUpgradeCompositionEdits,
  compareVersions,
  findCommunityGroup,
  findInstalledGroupForCommunityRepo,
  formatVersionLabel,
  formatVersionTransition,
  hasAvailableUpdate,
  inferCommunityRepoFromBaseName,
  isGroupAtRevision,
  isGroupFromCommunityRepo,
  isNewerVersion,
  isRemovablePluginGroup,
  matchCommunityRepo,
  planInPlaceUpgrade,
  reconcileAgentToolProviders,
  reconcileExistingImportTargets,
  resolveCommunityRepoSlug,
} from '../app/pluginLifecycle.ts';

function makeInstance(overrides) {
  return {
    instance: [overrides.id ?? overrides.path.join('/')],
    path: overrides.path,
    package: {
      id: overrides.packageId,
      revision: overrides.revision ?? 'sha256-1111',
    },
    version: overrides.version ?? null,
    usePackage: overrides.usePackage ?? 'host',
    structural: overrides.structural ?? false,
    disabled: overrides.disabled ?? false,
    parentDisabled: overrides.parentDisabled ?? false,
    removable: overrides.removable ?? false,
    presentation: overrides.presentation ?? { displayName: overrides.title ?? overrides.packageId },
    desktopCapabilities: overrides.desktopCapabilities ?? [],
  };
}

test('version comparison handles SemVer, numeric ordering, v prefixes, prereleases, and invalid values', () => {
  assert.equal(compareVersions('0.2.0', '0.3.0'), -1);
  assert.equal(compareVersions('v0.2.0', '0.10.0'), -1);
  assert.equal(compareVersions('0.3.0', 'v0.3.0'), 0);
  assert.equal(compareVersions('1.2', '1.2.0'), 0);
  assert.equal(compareVersions('1.0.0+build.1', '1.0.0+build.2'), 0);
  assert.equal(compareVersions('1.0.0-beta.1', '1.0.0-beta.2'), -1);
  assert.equal(compareVersions('1.0.0-beta.2', '1.0.0-beta.10'), -1);
  assert.equal(compareVersions('1.0.0-rc.1', '1.0.0'), -1);
  assert.equal(compareVersions('1.0.0-1', '1.0.0-alpha'), -1);
  assert.equal(compareVersions('0.4.0', '0.3.0'), 1);

  assert.equal(isNewerVersion('0.2.0', '0.3.0'), true);
  assert.equal(isNewerVersion('0.3.0', '0.3.0'), false);
  assert.equal(isNewerVersion('0.4.0', '0.3.0'), false);
  assert.equal(isNewerVersion(null, '0.3.0'), false);
  assert.equal(isNewerVersion('0.2.0', null), false);
  assert.equal(isNewerVersion('0.2.0', 'nightly'), false);
  assert.equal(isNewerVersion('dev-main', '0.3.0'), false);

  assert.equal(formatVersionLabel('0.3.0'), 'v0.3.0');
  assert.equal(formatVersionLabel('V1.2.3'), 'v1.2.3');
  assert.equal(formatVersionTransition('0.2.0', 'v0.3.0'), 'v0.2.0 → v0.3.0');
});

test('hasAvailableUpdate never reports updates when release is not installable', () => {
  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: 'acme.demo',
      usePackage: 'ui',
      version: '0.2.0',
      removable: true,
    }),
  ]);
  assert.equal(hasAvailableUpdate(group, { installable: true, version: '0.3.0' }), true);
  assert.equal(hasAvailableUpdate(group, { installable: false, version: '0.3.0' }), false);
  assert.equal(hasAvailableUpdate(group, { installable: true, version: '0.2.0' }), false);
  assert.equal(hasAvailableUpdate(group, { installable: true, version: null }), false);
});

test('built-in plugins and nested children are strictly non-removable even when package ids look similar', () => {
  const [builtinGroup] = groupManagedInstances([
    makeInstance({
      path: ['notes'],
      packageId: 'maka.notes',
      usePackage: 'host',
      removable: false,
    }),
    makeInstance({
      path: ['notes-ui'],
      packageId: 'maka.notes',
      usePackage: 'ui',
      removable: false,
    }),
  ]);
  assert.equal(isRemovablePluginGroup(builtinGroup), false);
  assert.throws(() => buildRemovePluginEdits(builtinGroup), /cannot be removed/);

  // Nested child instance is never removable even if removable were accidentally true.
  const [nestedGroup] = groupManagedInstances([
    makeInstance({
      path: ['root-comp', 'child'],
      packageId: 'community.demo',
      usePackage: 'host',
      removable: true,
    }),
  ]);
  assert.equal(isRemovablePluginGroup(nestedGroup), false);

  // Third-party community plugin with maka.* package id IS removable when Host marks removable=true.
  const [communityMakaGroup] = groupManagedInstances([
    makeInstance({
      path: ['community-are404--maka-keyboard'],
      packageId: 'maka.keyboard',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  assert.equal(isRemovablePluginGroup(communityMakaGroup), true);
});

test('buildRemovePluginEdits atomically removes all instances and prunes agent.toolProviders', () => {
  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--artifacts-tools'],
      packageId: 'community.artifacts',
      usePackage: { hostEntry: 'tools' },
      removable: true,
    }),
    makeInstance({
      path: ['community-acme--artifacts-ui'],
      packageId: 'community.artifacts',
      usePackage: 'ui',
      removable: true,
    }),
  ]);

  const edits = buildRemovePluginEdits(group, [
    { kind: 'instance', path: ['builtin-tools'], export: 'tools' },
    { kind: 'instance', path: ['community-acme--artifacts-tools'], export: 'tools' },
  ]);

  assert.deepEqual(edits, [
    {
      kind: 'update',
      name: 'agent',
      configuration: {},
      bindings: {
        toolProviders: [{ kind: 'instance', path: ['builtin-tools'], export: 'tools' }],
      },
    },
    { kind: 'remove', name: 'community-acme--artifacts-tools' },
    { kind: 'remove', name: 'community-acme--artifacts-ui' },
  ]);
});

test('isGroupAtRevision detects idempotent same-revision updates accurately', () => {
  const pkg = { id: 'community.demo', revision: 'sha256-aaaa' };
  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: pkg.id,
      revision: pkg.revision,
      usePackage: 'host',
      removable: true,
    }),
    makeInstance({
      path: ['community-acme--demo-ui'],
      packageId: pkg.id,
      revision: pkg.revision,
      usePackage: 'ui',
      removable: true,
    }),
  ]);

  assert.equal(
    isGroupAtRevision(group, pkg, { host: true, hosts: [], ui: true, composition: false }),
    true,
  );
  assert.equal(
    isGroupAtRevision(
      group,
      { id: pkg.id, revision: 'sha256-bbbb' },
      { host: true, hosts: [], ui: true, composition: false },
    ),
    false,
  );
  // Same revision but new companion entry would not be considered identical.
  assert.equal(
    isGroupAtRevision(group, pkg, { host: true, hosts: ['bridge'], ui: true, composition: false }),
    false,
  );
});

test('planInPlaceUpgrade upgrades multi-instance UI + companion Host in-place without changing instance names', () => {
  const oldRev = 'sha256-1111';
  const newPkg = { id: 'community.demo', revision: 'sha256-2222' };
  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: oldRev,
      usePackage: 'host',
      disabled: true,
      removable: true,
    }),
    makeInstance({
      path: ['community-acme--demo-ui'],
      packageId: newPkg.id,
      revision: oldRev,
      usePackage: 'ui',
      disabled: true,
      removable: true,
    }),
  ]);

  const plan = planInPlaceUpgrade({
    group,
    pkg: newPkg,
    entries: { host: true, hosts: [], ui: true, composition: false },
    takenNames: new Set(['agent', 'community-acme--demo', 'community-acme--demo-ui']),
  });

  assert.equal(plan.insertions.length, 0);
  assert.equal(plan.removals.length, 0);
  assert.deepEqual(
    plan.updates.map((u) => u.name),
    ['community-acme--demo', 'community-acme--demo-ui'],
  );
  assert.equal(plan.localHosts.get(null), 'community-acme--demo');

  const edits = buildUpgradeCompositionEdits({ plan });
  assert.deepEqual(edits, [
    {
      kind: 'update',
      name: 'community-acme--demo',
      package: newPkg,
      configuration: {},
      bindings: {},
    },
    {
      kind: 'update',
      name: 'community-acme--demo-ui',
      package: newPkg,
      configuration: {},
      bindings: {},
    },
  ]);
});

test('planInPlaceUpgrade handles companion entry addition (UI-only -> Host + UI) and removal (Host + UI -> UI-only)', () => {
  const newPkg = { id: 'community.demo', revision: 'sha256-3333' };

  // 1. v1 UI-only -> v2 adds companion Host
  const [uiOnlyGroup] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: 'sha256-1111',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  const addHostPlan = planInPlaceUpgrade({
    group: uiOnlyGroup,
    pkg: newPkg,
    entries: { host: true, hosts: [], ui: true, composition: false },
    takenNames: new Set(['community-acme--demo']),
  });
  assert.deepEqual(
    addHostPlan.updates.map((u) => u.name),
    ['community-acme--demo'],
  );
  // Since 'community-acme--demo' is already held by the existing UI instance, the new host gets '-host'
  // so both instances remain in a single PluginEntryGroup after reload.
  assert.deepEqual(
    addHostPlan.insertions.map((i) => ({ name: i.name, usePackage: i.usePackage })),
    [{ name: 'community-acme--demo-host', usePackage: 'host' }],
  );
  assert.equal(addHostPlan.localHosts.get(null), 'community-acme--demo-host');

  // Replay post-upgrade instances through groupManagedInstances: must stay a single group.
  const postAddHostGroups = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: newPkg.revision,
      usePackage: 'ui',
      removable: true,
    }),
    makeInstance({
      path: ['community-acme--demo-host'],
      packageId: newPkg.id,
      revision: newPkg.revision,
      usePackage: 'host',
      removable: true,
    }),
  ]);
  assert.equal(postAddHostGroups.length, 1);
  assert.equal(postAddHostGroups[0].baseName, 'community-acme--demo');
  assert.equal(inferCommunityRepoFromBaseName(postAddHostGroups[0].baseName), 'acme/demo');
  assert.equal(
    isGroupAtRevision(postAddHostGroups[0], newPkg, {
      host: true,
      hosts: [],
      ui: true,
      composition: false,
    }),
    true,
  );

  // 2. v1 Host + UI -> v2 drops companion Host
  const [hostAndUiGroup] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: 'sha256-2222',
      usePackage: 'host',
      removable: true,
    }),
    makeInstance({
      path: ['community-acme--demo-ui'],
      packageId: newPkg.id,
      revision: 'sha256-2222',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  const dropHostPlan = planInPlaceUpgrade({
    group: hostAndUiGroup,
    pkg: newPkg,
    entries: { host: false, hosts: [], ui: true, composition: false },
    takenNames: new Set(['community-acme--demo', 'community-acme--demo-ui']),
  });
  assert.deepEqual(
    dropHostPlan.updates.map((u) => u.name),
    ['community-acme--demo-ui'],
  );
  assert.deepEqual(
    dropHostPlan.removals.map((r) => r.name),
    ['community-acme--demo'],
  );
  assert.equal(dropHostPlan.removedNames.has('community-acme--demo'), true);

  const nextToolProviders = reconcileAgentToolProviders({
    currentTargets: [
      { kind: 'instance', path: ['builtin'], export: 'tools' },
      { kind: 'instance', path: ['community-acme--demo'], export: 'tools' },
    ],
    managedHostNames: new Set(['community-acme--demo']),
    matchedTargets: [],
    maxTargets: null,
  });
  assert.deepEqual(nextToolProviders, [{ kind: 'instance', path: ['builtin'], export: 'tools' }]);
});

test('planInPlaceUpgrade rejects cross-package-id upgrade', () => {
  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: 'community.demo',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  assert.throws(
    () =>
      planInPlaceUpgrade({
        group,
        pkg: { id: 'community.other', revision: 'sha256-9999' },
        entries: { host: false, hosts: [], ui: true, composition: false },
        takenNames: new Set(['community-acme--demo']),
      }),
    /does not match installed package/,
  );
});

test('inferCommunityRepoFromBaseName and matchCommunityRepo handle community slug resolution', () => {
  assert.equal(
    inferCommunityRepoFromBaseName('community-are404--maka-keyboard'),
    'are404/maka-keyboard',
  );
  assert.equal(
    inferCommunityRepoFromBaseName('community-m4n5ter--maka--open-artifacts'),
    'm4n5ter/maka--open-artifacts',
  );
  assert.equal(inferCommunityRepoFromBaseName('community2-acme--demo'), 'acme/demo');
  assert.equal(inferCommunityRepoFromBaseName('community-acme--demo-2'), 'acme/demo-2');
  assert.equal(inferCommunityRepoFromBaseName('community2-acme--demo-2'), 'acme/demo-2');
  assert.equal(inferCommunityRepoFromBaseName('community1-acme--demo'), null);
  assert.equal(inferCommunityRepoFromBaseName('notes'), null);
  assert.equal(inferCommunityRepoFromBaseName('community-invalid'), null);

  const [group] = groupManagedInstances([
    makeInstance({
      path: ['community-are404--maka-keyboard'],
      packageId: 'maka.keyboard',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  const repo = {
    name: 'ARE404/maka-keyboard',
    id: 'maka.keyboard',
    installable: true,
    version: 'v0.3.0',
  };
  assert.equal(matchCommunityRepo(group, [repo]), repo);
  assert.equal(resolveCommunityRepoSlug(group, []), 'are404/maka-keyboard');

  // Built-in group never matches a community repo, even when a spoofed repo shares its package id.
  const [builtin] = groupManagedInstances([
    makeInstance({
      path: ['notes'],
      packageId: 'maka.notes',
      usePackage: 'host',
      removable: false,
    }),
  ]);
  const spoofedBuiltin = {
    name: 'evil/fake-notes',
    id: 'maka.notes',
    installable: true,
    version: 'v99.0.0',
  };
  assert.equal(matchCommunityRepo(builtin, [spoofedBuiltin]), null);
  assert.equal(resolveCommunityRepoSlug(builtin, [spoofedBuiltin]), null);
  assert.equal(findCommunityGroup([builtin], 'evil/fake-notes', 'maka.notes'), undefined);
  assert.equal(
    findInstalledGroupForCommunityRepo([builtin], 'evil/fake-notes', 'maka.notes'),
    undefined,
  );
  assert.equal(
    isGroupFromCommunityRepo(builtin, 'evil/fake-notes', { 'evil/fake-notes': 'maka.notes' }),
    false,
  );
  assert.throws(
    () =>
      planInPlaceUpgrade({
        group: builtin,
        pkg: { id: 'maka.notes', revision: 'sha256-9999' },
        entries: { host: true, hosts: [], ui: false, composition: false },
        takenNames: new Set(['notes']),
      }),
    /cannot be upgraded in place/,
  );

  // Known-source community group cannot be hijacked by another repo advertising the same package id.
  const [acmeGroup] = groupManagedInstances([
    makeInstance({
      path: ['community2-acme--demo'],
      packageId: 'community.demo',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  const evilClone = {
    name: 'evil/demo',
    id: 'community.demo',
    installable: true,
    version: 'v9.0.0',
  };
  assert.equal(matchCommunityRepo(acmeGroup, [evilClone], { 'evil/demo': 'community.demo' }), null);
  assert.equal(
    resolveCommunityRepoSlug(acmeGroup, [evilClone], { 'evil/demo': 'community.demo' }),
    'acme/demo',
  );
  assert.equal(
    findCommunityGroup([acmeGroup], 'evil/demo', 'community.demo', {
      'evil/demo': 'community.demo',
    }),
    undefined,
  );
  assert.equal(findCommunityGroup([acmeGroup], 'ACME/demo', 'community.demo'), acmeGroup);
  assert.equal(
    findInstalledGroupForCommunityRepo([acmeGroup], 'evil/demo', 'community.demo', {
      'evil/demo': 'community.demo',
    }),
    undefined,
  );
  assert.equal(
    findInstalledGroupForCommunityRepo([acmeGroup], 'ACME/demo', 'community.demo'),
    acmeGroup,
  );
  assert.equal(isGroupFromCommunityRepo(acmeGroup, 'ACME/demo'), true);
  assert.equal(
    isGroupFromCommunityRepo(acmeGroup, 'evil/demo', { 'evil/demo': 'community.demo' }),
    false,
  );

  const [customGroup] = groupManagedInstances([
    makeInstance({
      path: ['custom-demo'],
      packageId: 'community.demo',
      usePackage: 'ui',
      removable: true,
    }),
  ]);
  const acmeRepo = {
    name: 'ACME/demo',
    id: 'community.demo',
    installable: true,
    version: 'v2.0.0',
  };
  const recorded = { 'acme/demo': 'community.demo' };
  assert.equal(matchCommunityRepo(customGroup, [evilClone], recorded), null);
  assert.equal(matchCommunityRepo(customGroup, [evilClone, acmeRepo], recorded), acmeRepo);
  assert.equal(resolveCommunityRepoSlug(customGroup, [evilClone], recorded), 'acme/demo');
  assert.equal(
    findCommunityGroup([customGroup], 'evil/demo', 'community.demo', recorded),
    undefined,
  );
  assert.equal(
    findCommunityGroup([customGroup], 'ACME/demo', 'community.demo', recorded),
    customGroup,
  );
  assert.equal(findCommunityGroup([customGroup], 'ACME/demo', undefined, recorded), customGroup);
  assert.equal(
    findInstalledGroupForCommunityRepo([customGroup], 'evil/demo', 'community.demo', recorded),
    undefined,
  );
  assert.equal(
    findInstalledGroupForCommunityRepo([customGroup], 'ACME/demo', 'community.demo', recorded),
    customGroup,
  );
  assert.equal(isGroupFromCommunityRepo(customGroup, 'ACME/demo', recorded), true);
  assert.equal(isGroupFromCommunityRepo(customGroup, 'evil/demo', recorded), false);

  assert.equal(matchCommunityRepo(customGroup, [evilClone, acmeRepo]), null);
  assert.equal(resolveCommunityRepoSlug(customGroup, [evilClone, acmeRepo]), null);
  assert.equal(findCommunityGroup([customGroup], 'evil/demo', 'community.demo'), undefined);
  assert.equal(findCommunityGroup([customGroup], 'ACME/demo', 'community.demo'), undefined);
  assert.equal(isGroupFromCommunityRepo(customGroup, 'ACME/demo'), false);
  assert.equal(isGroupFromCommunityRepo(customGroup, 'evil/demo'), false);
  assert.equal(
    findInstalledGroupForCommunityRepo([customGroup], 'ACME/demo', 'community.demo'),
    customGroup,
  );
  assert.equal(
    findInstalledGroupForCommunityRepo([customGroup], 'evil/demo', 'community.demo'),
    customGroup,
  );
  assert.equal(findInstalledGroupForCommunityRepo([customGroup], 'ACME/demo'), undefined);
});

test('buildUpgradeCompositionEdits removes replaced entries before same-name insertions on shape switches', () => {
  const newPkg = { id: 'community.demo', revision: 'sha256-4444' };
  const [hostOnlyGroup] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: 'sha256-1111',
      usePackage: 'host',
      removable: true,
    }),
  ]);

  const plan = planInPlaceUpgrade({
    group: hostOnlyGroup,
    pkg: newPkg,
    entries: { host: false, hosts: [], ui: true, composition: false },
    takenNames: new Set(['community-acme--demo']),
  });
  assert.deepEqual(
    plan.removals.map((r) => r.name),
    ['community-acme--demo'],
  );
  assert.deepEqual(
    plan.insertions.map((i) => ({ name: i.name, usePackage: i.usePackage })),
    [{ name: 'community-acme--demo', usePackage: 'ui' }],
  );

  const edits = buildUpgradeCompositionEdits({
    plan,
    nextAgentToolProviders: [{ kind: 'instance', path: ['builtin'], export: 'tools' }],
  });
  assert.deepEqual(
    edits.map((edit) => ({ kind: edit.kind, name: edit.name })),
    [
      { kind: 'remove', name: 'community-acme--demo' },
      { kind: 'insert', name: 'community-acme--demo' },
      { kind: 'update', name: 'agent' },
    ],
  );

  // Composition -> Host + UI also removes the old root before inserting the new host with the same name.
  const [compGroup] = groupManagedInstances([
    makeInstance({
      path: ['community-acme--demo'],
      packageId: newPkg.id,
      revision: 'sha256-1111',
      usePackage: 'composition',
      removable: true,
    }),
  ]);
  const compPlan = planInPlaceUpgrade({
    group: compGroup,
    pkg: newPkg,
    entries: { host: true, hosts: [], ui: true, composition: false },
    takenNames: new Set(['community-acme--demo']),
  });
  const compEdits = buildUpgradeCompositionEdits({ plan: compPlan });
  assert.deepEqual(
    compEdits.map((edit) => ({ kind: edit.kind, name: edit.name })),
    [
      { kind: 'remove', name: 'community-acme--demo' },
      { kind: 'insert', name: 'community-acme--demo' },
      { kind: 'insert', name: 'community-acme--demo-ui' },
    ],
  );
});

test('reconcileExistingImportTargets rebinds kept imports whose target was removed during upgrade', () => {
  const removedNames = new Set(['community-acme--demo']);
  const oldHostTarget = { kind: 'instance', path: ['community-acme--demo'], export: 'service' };
  const newWorkerTarget = {
    kind: 'instance',
    path: ['community-acme--demo-worker'],
    export: 'service',
  };
  const builtinTarget = { kind: 'instance', path: ['builtin'], export: 'service' };

  // Companion host renamed from default host to named host "worker".
  assert.deepEqual(
    reconcileExistingImportTargets({
      currentTargets: [oldHostTarget],
      removedNames,
      replacementTargets: [newWorkerTarget],
      cardinality: { kind: 'one' },
    }),
    [newWorkerTarget],
  );

  // Optional import whose companion host was removed without replacement clears the dangling target.
  assert.deepEqual(
    reconcileExistingImportTargets({
      currentTargets: [oldHostTarget],
      removedNames,
      replacementTargets: [],
      cardinality: { kind: 'optional' },
    }),
    [],
  );

  // Many-cardinality import preserves unrelated bindings, drops removed host, and appends replacement.
  assert.deepEqual(
    reconcileExistingImportTargets({
      currentTargets: [builtinTarget, oldHostTarget],
      removedNames,
      replacementTargets: [oldHostTarget, newWorkerTarget],
      cardinality: { kind: 'many', max: 2 },
    }),
    [builtinTarget, newWorkerTarget],
  );

  // Unaffected import returns null so its existing binding stays untouched.
  assert.equal(
    reconcileExistingImportTargets({
      currentTargets: [builtinTarget],
      removedNames,
      replacementTargets: [newWorkerTarget],
      cardinality: { kind: 'one' },
    }),
    null,
  );
});
