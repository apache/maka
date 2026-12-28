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
  formatQuickToolsApprovalRows,
  parseQuickToolsApprovalRows,
  parseQuickToolsBindingClientId,
  parseSettingsApprovalChanges,
} from '../app/settingsApprovalDiff.ts';

test('parses single and multiple field diffs including booleans and nulls', () => {
  assert.deepEqual(parseSettingsApprovalChanges('update[language: "auto" -> "zh-CN"]'), [
    { field: 'language', before: '"auto"', after: '"zh-CN"' },
  ]);

  assert.deepEqual(
    parseSettingsApprovalChanges(
      'update[language: "auto" -> "ja", memory.agentReadEnabled: false -> true, compactionPrompt: null -> "Keep diffs concise", shell.titles: true -> false]',
    ),
    [
      { field: 'language', before: '"auto"', after: '"ja"' },
      { field: 'memory.agentReadEnabled', before: 'false', after: 'true' },
      { field: 'compactionPrompt', before: 'null', after: '"Keep diffs concise"' },
      { field: 'shell.titles', before: 'true', after: 'false' },
    ],
  );
});

test('handles lossless JSON strings with commas, arrows, colons, brackets, newlines, and long tails', () => {
  const prefix = 'A'.repeat(72);
  const beforePrompt = JSON.stringify(`${prefix}\nold, a -> b: [x]`);
  const afterPrompt = JSON.stringify(`${prefix}\nnew "quoted", c -> d, [y]`);
  const beforeName = JSON.stringify('');
  const afterName = JSON.stringify('Alex\\Kim');
  const method = `update[compactionPrompt: ${beforePrompt} -> ${afterPrompt}, personalization.displayName: ${beforeName} -> ${afterName}]`;
  assert.deepEqual(parseSettingsApprovalChanges(method), [
    {
      field: 'compactionPrompt',
      before: beforePrompt,
      after: afterPrompt,
    },
    {
      field: 'personalization.displayName',
      before: beforeName,
      after: afterName,
    },
  ]);
});

test('rejects malformed tokens, trailing garbage, and unrelated service methods so UI falls back safely', () => {
  assert.equal(parseSettingsApprovalChanges(''), null);
  assert.equal(parseSettingsApprovalChanges('update[]'), null);
  assert.equal(parseSettingsApprovalChanges('other[language: "auto" -> "en"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "auto"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "unterminated -> "en"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[bad field: "a" -> "b"]'), null);
  assert.equal(parseSettingsApprovalChanges('update[language: "auto" -> "en", ]'), null);
  assert.equal(parseSettingsApprovalChanges('update[compactionPrompt: "abc"... -> "def"]'), null);
  assert.equal(
    parseSettingsApprovalChanges('update[compactionPrompt: "abc" trailing -> "def"]'),
    null,
  );
  assert.equal(parseSettingsApprovalChanges('update[language: undefined -> "en"]'), null);
});

test('parses QuickToolsSettingsUpdate command keys with slashes, hyphens, and cleared aliases', () => {
  assert.deepEqual(
    parseSettingsApprovalChanges(
      'update[launcherShortcut: "alt+space" -> "cmd+shift+space", commands.clipboard-history-ui/tool/clipboard.alias: "cb" -> null, screenshot.color: "#FF3B30" -> "#2A8FFF"]',
    ),
    [
      { field: 'launcherShortcut', before: '"alt+space"', after: '"cmd+shift+space"' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.alias',
        before: '"cb"',
        after: 'null',
      },
      { field: 'screenshot.color', before: '"#FF3B30"', after: '"#2A8FFF"' },
    ],
  );
});

test('formats QuickTools approval diff rows into plain user-facing labels and values', () => {
  const rows = formatQuickToolsApprovalRows(
    [
      { field: 'toolsEnabled', before: false, after: true },
      { field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+k' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.alias',
        before: 'cb',
        after: null,
      },
      { field: 'screenshot.color', before: '#FF3B30', after: '#2A8FFF' },
      { field: 'screenshot.size', before: 'medium', after: 'large' },
      { field: 'clipboardHistoryLimit', before: 50, after: 100 },
    ],
    {
      translate: (key, values) => (values ? key.replace('{command}', values.command ?? '') : key),
      formatShortcut: (shortcut) => shortcut.toUpperCase(),
      resolveCommandTitle: (entryKey) =>
        entryKey === 'clipboard-history-ui/tool/clipboard' ? 'Clipboard history' : undefined,
    },
  );

  assert.deepEqual(rows, [
    { field: 'toolsEnabled', label: 'Quick tools', before: 'Off', after: 'On' },
    {
      field: 'launcherShortcut',
      label: 'Quick launcher shortcut',
      before: 'ALT+SPACE',
      after: 'CMD+SHIFT+K',
    },
    {
      field: 'commands.clipboard-history-ui/tool/clipboard.alias',
      label: 'Command alias · Clipboard history',
      before: 'cb',
      after: 'None',
    },
    {
      field: 'screenshot.color',
      label: 'Screenshot mark color',
      before: 'Red',
      after: 'Blue',
      swatchBefore: '#FF3B30',
      swatchAfter: '#2A8FFF',
    },
    {
      field: 'screenshot.size',
      label: 'Screenshot line width',
      before: 'Medium',
      after: 'Thick',
    },
    {
      field: 'clipboardHistoryLimit',
      label: 'Clipboard history limit',
      before: '50',
      after: '100',
    },
  ]);
});

test('parses QuickTools ServiceApproval binding clientId and formatted diff rows directly from method', () => {
  assert.equal(
    parseQuickToolsBindingClientId('quick_tools:update:12:desktop-macos-abc'),
    'desktop-macos-abc',
  );
  assert.equal(
    parseQuickToolsBindingClientId('quick_tools:update:3:client:with:colons'),
    'client:with:colons',
  );
  assert.equal(parseQuickToolsBindingClientId('settings:update:1'), null);
  assert.equal(parseQuickToolsBindingClientId('quick_tools:update:bad:desktop-1'), null);
  assert.equal(parseQuickToolsBindingClientId('quick_tools:update:1:'), null);

  const rows = parseQuickToolsApprovalRows(
    'update[toolsEnabled: false -> true, commands.clipboard-history-ui/tool/clipboard.alias: null -> "cb", screenshot.color: "#FF3B30" -> "#2A8FFF"]',
    {
      translate: (key, values) => (values ? key.replace('{command}', values.command ?? '') : key),
      formatShortcut: (shortcut) => shortcut.toUpperCase(),
      resolveCommandTitle: (entryKey) =>
        entryKey === 'clipboard-history-ui/tool/clipboard' ? 'Clipboard history' : undefined,
    },
  );

  assert.deepEqual(rows, [
    { field: 'toolsEnabled', label: 'Quick tools', before: 'Off', after: 'On' },
    {
      field: 'commands.clipboard-history-ui/tool/clipboard.alias',
      label: 'Command alias · Clipboard history',
      before: 'None',
      after: 'cb',
    },
    {
      field: 'screenshot.color',
      label: 'Screenshot mark color',
      before: 'Red',
      after: 'Blue',
      swatchBefore: '#FF3B30',
      swatchAfter: '#2A8FFF',
    },
  ]);
  assert.equal(parseQuickToolsApprovalRows('invalid', { translate: (k) => k }), null);

  const imeRows = formatQuickToolsApprovalRows(
    [
      { field: 'defaultInputSource', before: null, after: 'com.apple.keylayout.ABC' },
      { field: 'defaultInputSource', before: 'com.apple.keylayout.ABC', after: null },
    ],
    {
      translate: (k) => k,
      formatInputSource: (id) => (id === 'com.apple.keylayout.ABC' ? 'ABC' : id),
    },
  );
  assert.deepEqual(imeRows, [
    {
      field: 'defaultInputSource',
      label: 'Default input method',
      before: 'Keep current',
      after: 'ABC',
    },
    {
      field: 'defaultInputSource',
      label: 'Default input method',
      before: 'ABC',
      after: 'Keep current',
    },
  ]);
});
