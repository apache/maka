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
  buildAppAndFileMenuSections,
  buildDockMenuItems,
  buildRestartMenuItem,
  canRestartFromParams,
} from '../app/desktopMenuCore.ts';

test('canRestartFromParams only accepts explicit boolean true', () => {
  assert.equal(canRestartFromParams({ canRestart: true }), true);
  assert.equal(canRestartFromParams({ canRestart: false }), false);
  assert.equal(canRestartFromParams({ canRestart: 'true' }), false);
  assert.equal(canRestartFromParams({}), false);
  assert.equal(canRestartFromParams(null), false);
  assert.equal(canRestartFromParams(undefined), false);
});

test('buildRestartMenuItem respects capability, installing lock, and callback dispatch', () => {
  let restarted = 0;
  assert.equal(
    buildRestartMenuItem({
      canRestart: false,
      installing: false,
      label: 'Restart Maka',
      onRestart: () => {
        restarted += 1;
      },
    }),
    false,
  );

  const installingItem = buildRestartMenuItem({
    canRestart: true,
    installing: true,
    label: 'Restart Maka',
    onRestart: () => {
      restarted += 1;
    },
  });
  assert.deepEqual(installingItem, { label: 'Restart Maka', disabled: true });

  const activeItem = buildRestartMenuItem({
    canRestart: true,
    installing: false,
    label: 'Restart Maka',
    onRestart: () => {
      restarted += 1;
    },
  });
  assert.notEqual(activeItem, false);
  assert.equal(activeItem.label, 'Restart Maka');
  assert.equal(activeItem.disabled, undefined);
  activeItem.onSelect();
  assert.equal(restarted, 1);
});

test('buildDockMenuItems exposes Restart Maka on Dock menu only when restart is supported', () => {
  let restarted = 0;
  assert.equal(
    buildDockMenuItems({
      canRestart: false,
      installing: false,
      restartLabel: 'Restart Maka',
      onRestart: () => {
        restarted += 1;
      },
    }),
    null,
  );

  const active = buildDockMenuItems({
    canRestart: true,
    installing: false,
    restartLabel: 'Restart Maka',
    onRestart: () => {
      restarted += 1;
    },
  });
  assert.equal(active?.length, 1);
  assert.equal(active?.[0]?.label, 'Restart Maka');
  active?.[0]?.onSelect?.();
  assert.equal(restarted, 1);

  const installing = buildDockMenuItems({
    canRestart: true,
    installing: true,
    restartLabel: 'Restart Maka',
    onRestart: () => {
      restarted += 1;
    },
  });
  assert.deepEqual(installing, [{ label: 'Restart Maka', disabled: true }]);
});

test('buildAppAndFileMenuSections places Restart Maka immediately above Quit on macOS and non-macOS', () => {
  const makeSections = (mac, canRestart) => {
    let restarted = 0;
    const restart = buildRestartMenuItem({
      canRestart,
      installing: false,
      label: 'Restart Maka',
      onRestart: () => {
        restarted += 1;
      },
    });
    const sections = buildAppAndFileMenuSections({
      mac,
      appLabel: 'Maka',
      fileLabel: 'File',
      newConversationLabel: 'New conversation',
      chooseWorkspaceLabel: 'Choose workspace…',
      browseSessionsLabel: 'Browse sessions',
      settings: { label: 'Settings…' },
      update: false,
      restart,
      quit: { label: 'Quit Maka' },
      onNewConversation: () => {},
      onChooseWorkspace: () => {},
      onBrowseSessions: () => {},
    });
    return { sections, getRestarted: () => restarted };
  };

  const macSupported = makeSections(true, true);
  const macAppMenu = macSupported.sections[0];
  const macFileMenu = macSupported.sections[1];
  assert.ok(macAppMenu);
  const macAppItems = macAppMenu.submenu.filter(Boolean);
  const macQuitIndex = macAppItems.findIndex((item) => 'role' in item && item.role === 'quit');
  assert.ok(macQuitIndex > 0);
  assert.equal(macAppItems[macQuitIndex - 1].label, 'Restart Maka');
  macAppItems[macQuitIndex - 1].onSelect();
  assert.equal(macSupported.getRestarted(), 1);
  assert.equal(
    macFileMenu.submenu
      .filter(Boolean)
      .some((item) => 'label' in item && item.label === 'Restart Maka'),
    false,
  );

  const macUnsupported = makeSections(true, false);
  assert.equal(
    macUnsupported.sections[0].submenu
      .filter(Boolean)
      .some((item) => 'label' in item && item.label === 'Restart Maka'),
    false,
  );

  const winSupported = makeSections(false, true);
  assert.equal(winSupported.sections[0], false);
  const winFileItems = winSupported.sections[1].submenu.filter(Boolean);
  const winQuitIndex = winFileItems.findIndex(
    (item) => 'label' in item && item.label === 'Quit Maka',
  );
  assert.ok(winQuitIndex > 0);
  assert.equal(winFileItems[winQuitIndex - 1].label, 'Restart Maka');
  winFileItems[winQuitIndex - 1].onSelect();
  assert.equal(winSupported.getRestarted(), 1);

  const winUnsupported = makeSections(false, false);
  assert.equal(
    winUnsupported.sections[1].submenu
      .filter(Boolean)
      .some((item) => 'label' in item && item.label === 'Restart Maka'),
    false,
  );
});
