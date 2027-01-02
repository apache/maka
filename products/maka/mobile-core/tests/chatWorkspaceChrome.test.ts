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
import type { MenuItem } from 'nsh/desktop';
import {
  chatHeaderMenu,
  isActiveBakaOutboxHead,
  resolveChatSubtitleLine,
  showChatFilesEntry,
} from '../app/screens/chats/chatWorkspaceChrome.ts';

const labels = {
  creatingFork: 'Creating fork…',
  sideQuestion: 'Side Question',
  sideQuestionWithTitle: (title: string) => 'Side Question · ' + title,
  defaultWorkspace: 'Default workspace',
};

test('Baka chat hides workspace path in subtitle on single-host and shows only host name on multi-host', () => {
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: true,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice',
      multiHost: false,
      labels,
    }),
    '',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: true,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice',
      multiHost: true,
      labels,
    }),
    'Mac Studio',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: false,
      labels,
    }),
    'maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: true,
      labels,
    }),
    'Mac Studio · maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      manualLabel: 'Manual',
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: false,
      labels,
    }),
    'Manual · maka',
  );
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      manualLabel: 'Manual',
      hostName: 'Mac Studio',
      workspacePath: '/Users/alice/maka',
      multiHost: true,
      labels,
    }),
    'Manual · Mac Studio · maka',
  );
});

test('Baka chat hides Files & Changes header button, overflow menu, /files command, and keyboard accessory', () => {
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBaka: true }), {
    headerButton: false,
    menuItem: false,
    composerCommand: false,
    keyboardAccessory: false,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: false, isBaka: false }), {
    headerButton: true,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
  assert.deepEqual(showChatFilesEntry({ isRoom: true, isBaka: false }), {
    headerButton: false,
    menuItem: true,
    composerCommand: true,
    keyboardAccessory: true,
  });
});

test('isActiveBakaOutboxHead identifies only the current active Baka and treats restored former Bakas as ordinary chats', () => {
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-current' }, 'baka-current'), true);
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-new' }, 'baka-former'), false);
  assert.equal(isActiveBakaOutboxHead({ sessionId: null }, 'baka-former'), false);
  assert.equal(isActiveBakaOutboxHead({ sessionId: 'baka-current' }, 'ordinary-1'), false);
});

test('a Windows workspace keeps its host and leaf without exposing parent directories', () => {
  assert.equal(
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Win',
      workspacePath: 'C:\\Users\\Demo\\Projects\\ServerTools\\',
      multiHost: true,
      labels,
    }),
    'Win · ServerTools',
  );
});

test('workspace subtitles distinguish a literal POSIX backslash from a UNC separator', () => {
  const subtitle = (workspacePath: string) =>
    resolveChatSubtitleLine({
      forking: false,
      side: false,
      isBaka: false,
      hostName: 'Lab',
      workspacePath,
      multiHost: true,
      labels,
    });
  assert.equal(subtitle('/home/demo/release\\weekly'), 'Lab · release\\weekly');
  assert.equal(subtitle('\\\\server\\share\\weekly'), 'Lab · weekly');
});

function menuSection(section: MenuItem) {
  assert.ok('submenu' in section && section.inline && section.submenu?.length);
  return section.submenu.map((item) => {
    assert.ok(item && 'label' in item);
    return item;
  });
}

test('iOS overflow preserves scoped actions and flags in a shorter Baka menu', () => {
  const selected: string[] = [];
  const actions = [
    'new-chat',
    'search',
    'preview:run:7',
    'automations',
    'select-messages',
    'baka-work',
    'goal',
    'sides',
    'pending',
    'queue:run:7',
    'thinking',
    'turns',
    'usage',
    'message-details',
    'refresh',
    'stop:run:7',
    'restart-baka:host:7',
  ].map((id) => ({
    id,
    label: id === 'baka-work' ? 'Tasks · 2 need you' : id,
    disabled: id === 'thinking',
    destructive: id.startsWith('restart-baka:') || id.startsWith('stop:'),
  }));
  const menu = chatHeaderMenu(
    actions,
    'baka',
    'pending',
    (id) => selected.push(id),
    (key) => key,
  );
  const top = menu.flatMap(menuSection);
  assert.ok(top.length <= 9);
  assert.ok(top.some((item) => item.label === 'Tasks · 2 need you'));
  assert.equal(top.at(-1)?.label, 'stop:run:7');
  assert.equal(top.at(-1)?.destructive, true);
  assert.ok(!top.some((item) => item.label === 'restart-baka:host:7'));
  for (const item of top) {
    for (const leaf of item.submenu ?? [item]) {
      assert.ok(leaf && 'onSelect' in leaf && leaf.onSelect);
      if (leaf.label === 'restart-baka:host:7') assert.equal(leaf.destructive, true);
      if (leaf.label === 'thinking') assert.equal(leaf.disabled, true);
      leaf.onSelect();
    }
  }
  assert.deepEqual(selected.sort(), actions.map((action) => action.id).sort());
});

test('files stay reachable with a member switcher and single actions need no submenu', () => {
  const actions = ['files', 'fork'].map((id) => ({ id, label: id }));
  const labels = (primary: string) =>
    chatHeaderMenu(actions, 'agent', primary, assert.fail, (key) => key)
      .flatMap(menuSection)
      .map((item) => item.label);
  assert.deepEqual(labels('files'), ['fork']);
  assert.deepEqual(labels('work-members'), ['files', 'fork']);
});

test('only ordinary chats expose Automations directly without duplicating the action', () => {
  const selected: string[] = [];
  for (const scope of ['agent', 'baka', 'room'] as const) {
    const label = scope === 'room' ? 'Scheduled messages' : 'Automations';
    const menu = chatHeaderMenu(
      [
        { id: 'automations', label },
        { id: 'goal', label: 'Goal' },
      ],
      scope,
      undefined,
      (id) => selected.push(id),
      (key) => key,
    ).flatMap(menuSection);
    assert.equal(
      menu.some((item) => item.label === label),
      scope === 'agent',
    );
    const matches = menu
      .flatMap((item) => item.submenu ?? [item])
      .filter((item) => item && 'label' in item && item.label === label);
    assert.equal(matches.length, 1);
    const action = matches[0];
    assert.ok(action && 'onSelect' in action && action.onSelect);
    action.onSelect();
  }
  assert.deepEqual(selected, ['automations', 'automations', 'automations']);
});
