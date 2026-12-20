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
  collectRefs,
  escapeShellPath,
  findNeighbor,
  formatShellLabel,
  reconcileShellTabs,
  removePane,
  resolveTerminalFileTarget,
  sanitizeTerminalPaste,
  setSplitRatio,
  shortDirName,
  splitPane,
} from '../app/terminalLayout.ts';

test('binary split tree splits, resizes, navigates neighbors, and collapses cleanly', () => {
  let root = { kind: 'pane', ref: 's1' };
  root = splitPane(root, 's1', 'row', 's2', 'sp1');
  root = splitPane(root, 's2', 'col', 's3', 'sp2');
  assert.deepEqual(collectRefs(root), ['s1', 's2', 's3']);

  assert.equal(findNeighbor(root, 's1', 'right'), 's2');
  assert.equal(findNeighbor(root, 's2', 'left'), 's1');
  assert.equal(findNeighbor(root, 's2', 'down'), 's3');
  assert.equal(findNeighbor(root, 's3', 'up'), 's2');
  assert.equal(findNeighbor(root, 's3', 'left'), 's1');
  assert.equal(findNeighbor(root, 's1', 'left'), null);

  root = setSplitRatio(root, 'sp1', 0.99);
  assert.equal(root.ratio, 0.85);

  const afterRemove = removePane(root, 's2');
  assert.deepEqual(collectRefs(afterRemove), ['s1', 's3']);
  assert.equal(findNeighbor(afterRemove, 's1', 'right'), 's3');
});

test('reconcileShellTabs places split panes, replaces restarted panes, and prunes closed shells', () => {
  let seq = 0;
  const nextId = () => `id-${++seq}`;
  let tabs = reconcileShellTabs([], ['s1'], nextId);
  assert.equal(tabs.length, 1);
  assert.equal(tabs[0].activeRef, 's1');

  tabs = reconcileShellTabs(tabs, ['s1', 's2'], nextId, {
    ref: 's2',
    target: { kind: 'split', targetRef: 's1', direction: 'row' },
  });
  assert.equal(tabs.length, 1);
  assert.deepEqual(collectRefs(tabs[0].root), ['s1', 's2']);
  assert.equal(tabs[0].activeRef, 's2');

  // Replace exited pane s2 in-place with s3.
  tabs = reconcileShellTabs(tabs, ['s1', 's3'], nextId, {
    ref: 's3',
    target: { kind: 'replace', targetRef: 's2' },
  });
  assert.equal(tabs.length, 1);
  assert.deepEqual(collectRefs(tabs[0].root), ['s1', 's3']);

  // Close s3 collapses split back to s1.
  tabs = reconcileShellTabs(tabs, ['s1'], nextId);
  assert.equal(tabs.length, 1);
  assert.equal(tabs[0].root.kind, 'pane');
  assert.equal(tabs[0].activeRef, 's1');
});

test('formatShellLabel builds dynamic process · shortDir labels', () => {
  assert.equal(shortDirName('/Users/m4n5ter/maka'), 'maka');
  assert.equal(shortDirName('/Users/m4n5ter'), '~');
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'cargo test',
      cwd: '/Users/m4n5ter/maka',
      command: 'exec "$SHELL" -l',
    }),
    { label: 'cargo test · maka', tooltip: 'cargo test\n/Users/m4n5ter/maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'm4n5ter@mac: ~/maka',
      cwd: '/Users/m4n5ter/maka',
      command: '/bin/zsh -l',
    }),
    { label: 'zsh · maka', tooltip: '/Users/m4n5ter/maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'm4n5ter@M4n5terdeMacBook-Pro:~/maka-stage-terminal-canvas/products/maka/workbench',
      cwd: '/Users/m4n5ter/maka-stage-terminal-canvas/products/maka/workbench',
      command: 'exec "$SHELL" -l',
    }),
    {
      label: 'zsh · workbench',
      tooltip: '/Users/m4n5ter/maka-stage-terminal-canvas/products/maka/workbench',
    },
  );
});

test('resolveTerminalFileTarget resolves relative paths via live CWD into workspace or external', () => {
  assert.deepEqual(
    resolveTerminalFileTarget(
      'app/Terminal.tsx',
      '/Users/dev/maka/products/maka/workbench',
      '/Users/dev/maka',
    ),
    { kind: 'workspace', relativePath: 'products/maka/workbench/app/Terminal.tsx' },
  );
  assert.deepEqual(
    resolveTerminalFileTarget('../outside.txt', '/Users/dev/maka', '/Users/dev/maka'),
    { kind: 'external', absolutePath: '/Users/dev/outside.txt' },
  );
  assert.equal(escapeShellPath('/tmp/My Shot (1).png', false), "'/tmp/My Shot (1).png'");
  assert.equal(escapeShellPath("/tmp/it's.txt", false), "'/tmp/it'\\''s.txt'");
  assert.equal(
    escapeShellPath("C:\\My Files\\$env:PATH's.txt", true),
    "'C:\\My Files\\$env:PATH''s.txt'",
  );
  assert.equal(sanitizeTerminalPaste('a\x03b\x1b[201~\t界\r\nz\x7f'), 'ab\t界\rz');
});

test('reconcileShellTabs atomic replace does not spawn a stray tab while old exited ref is still in liveRefs', () => {
  let seq = 1;
  const nextId = () => `n-${seq++}`;
  const initial = reconcileShellTabs([], ['s1'], nextId);
  const replaced = reconcileShellTabs(initial, ['s1', 's2'], nextId, {
    ref: 's2',
    target: { kind: 'replace', targetRef: 's1' },
  });
  assert.equal(replaced.length, 1);
  assert.equal(replaced[0].root.kind, 'pane');
  assert.equal(replaced[0].root.ref, 's2');
  assert.equal(replaced[0].activeRef, 's2');
});
