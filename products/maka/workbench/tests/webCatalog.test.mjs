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

const { buildWebUiCatalog, WEB_UI_PACKAGES } = await import(
  '../../web-nsh/src/webCatalogManifest.ts'
);
const { filterLaunchpadStages, WORKSPACE_FILES_PACKAGE_ID } = await import(
  '../app/stage/launchpadCore.ts'
);
const { supportsDictation } = await import('../app/dictationPreferences.ts');

const { default: workbenchPackage } = await import('../package.ts');
const { default: conversationsPackage } = await import(
  '../../../../plugins/agent/conversations/package.ts'
);
const { default: composerPackage } = await import('../../../../plugins/agent/composer/package.ts');
const { default: workspaceFilesPackage } = await import(
  '../../../../plugins/workspace/workspace-files/package.ts'
);
const { default: notesPackage } = await import('../../../../plugins/application/notes/package.ts');
const { default: settingsPackage } = await import(
  '../../../../plugins/settings/settings/package.ts'
);

const PACKAGES_BY_ID = new Map([
  [workbenchPackage.id, workbenchPackage],
  [conversationsPackage.id, conversationsPackage],
  [composerPackage.id, composerPackage],
  [workspaceFilesPackage.id, workspaceFilesPackage],
  [notesPackage.id, notesPackage],
  [settingsPackage.id, settingsPackage],
]);

test('buildWebUiCatalog derives every plugin contribution directly from its package.ts manifest', () => {
  const catalog = buildWebUiCatalog();
  assert.equal(catalog.instances.length, PACKAGES_BY_ID.size);
  assert.deepEqual(
    Object.values(WEB_UI_PACKAGES)
      .map((pkg) => pkg.id)
      .sort(),
    catalog.instances.map((entry) => entry.package.id).sort(),
  );

  for (const entry of catalog.instances) {
    const manifest = PACKAGES_BY_ID.get(entry.package.id);
    assert.ok(manifest, `unexpected package in web catalog: ${entry.package.id}`);
    assert.equal(entry.module, manifest.application.ui.module);
    assert.deepEqual(entry.presentation, {
      displayName: manifest.displayName,
      icon: manifest.icon,
      description: manifest.description,
    });
    assert.deepEqual(entry.contributions, manifest.application.ui.contributions);
  }

  const byPackageId = new Map(catalog.instances.map((entry) => [entry.package.id, entry]));
  assert.ok('terminals' in byPackageId.get('maka.agent.workspace-files').contributions);
  assert.ok('dictation' in byPackageId.get('maka.agent.settings').contributions);
  assert.ok('note-search' in byPackageId.get('maka.notes').contributions);
  assert.ok('note-patch' in byPackageId.get('maka.notes').contributions);
});

test('web stage launchpad hides interactive terminals while preserving other workspace stages', () => {
  const catalog = buildWebUiCatalog();
  const stageContributions = catalog.instances.flatMap((instance) =>
    Object.entries(instance.contributions)
      .filter(([, declaration]) => declaration.kind === 'stage')
      .map(([id, declaration]) => ({ id, declaration, instance })),
  );

  const webIds = filterLaunchpadStages(stageContributions, true, {
    allowInteractiveTerminal: false,
  }).map((item) => item.id);
  assert.equal(webIds.includes('terminals'), false);
  assert.ok(webIds.includes('agent-terminals'));
  assert.ok(webIds.includes('changes'));
  assert.ok(webIds.includes('files'));
  assert.ok(webIds.includes('notes'));

  const desktopIds = filterLaunchpadStages(stageContributions, true, {
    allowInteractiveTerminal: true,
  }).map((item) => item.id);
  assert.ok(desktopIds.includes('terminals'));

  const noWorkspaceIds = filterLaunchpadStages(stageContributions, false, {
    allowInteractiveTerminal: true,
  })
    .filter((item) => item.instance.package?.id === WORKSPACE_FILES_PACKAGE_ID)
    .map((item) => item.id);
  assert.deepEqual(noWorkspaceIds, []);
});

test('supportsDictation is false on web so Settings hides the declared dictation page', () => {
  const previous = globalThis.__makaTestNsh.platform.os;
  try {
    globalThis.__makaTestNsh.platform.os = 'web';
    assert.equal(supportsDictation(), false);
    globalThis.__makaTestNsh.platform.os = 'macos';
    assert.equal(supportsDictation(), true);
  } finally {
    globalThis.__makaTestNsh.platform.os = previous;
  }
});
