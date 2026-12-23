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
  fileUriToLocalPath,
  findNeighbor,
  formatShellLabel,
  reconcileShellTabs,
  removePane,
  resolveTerminalFileTarget,
  sanitizeTerminalPaste,
  setSplitRatio,
  shortDirName,
  splitPane,
  terminalShortcut,
  usePowerShellQuoting,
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
      command: '"/bin/zsh" -l',
    }),
    { label: 'cargo test · maka', tooltip: 'cargo test\n/Users/m4n5ter/maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'm4n5ter@mac: ~/maka',
      cwd: '/Users/m4n5ter/maka',
      command: '"/bin/zsh" -l',
    }),
    { label: 'zsh · maka', tooltip: '/Users/m4n5ter/maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'm4n5ter@M4N5TER: ~',
      cwd: '/home/m4n5ter',
      command: '"/bin/bash" -l',
    }),
    { label: 'bash · ~', tooltip: '/home/m4n5ter' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'user@host:/srv/app',
      cwd: '/srv/app',
      command: '"/bin/sh" -l',
    }),
    { label: 'sh · app', tooltip: '/srv/app' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'm4n5ter@M4N5TER: ~',
      cwd: '/home/m4n5ter',
      command: 'exec "$SHELL" -l',
    }),
    { label: 'shell · ~', tooltip: '/home/m4n5ter' },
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

test('Windows terminal file arguments follow the launched shell', () => {
  const bash = usePowerShellQuoting(true, '"C:\\Program Files\\Git\\bin\\BASH.EXE" -l');
  assert.equal(bash, false);
  assert.equal(escapeShellPath('C:\\tmp\\report.txt', bash), "'C:\\tmp\\report.txt'");
  assert.equal(escapeShellPath("C:\\tmp\\O'Brien.txt", bash), "'C:\\tmp\\O'\\''Brien.txt'");
  const powershell = usePowerShellQuoting(
    true,
    "& 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' -NoLogo",
  );
  assert.equal(powershell, true);
  for (const quote of ["'", '‘', '’', '‚', '‛']) {
    assert.equal(
      escapeShellPath(`C:\\tmp\\O${quote}Brien.txt`, powershell),
      `'C:\\tmp\\O${quote}${quote}Brien.txt'`,
    );
  }
  assert.equal(usePowerShellQuoting(true, undefined), true);
  assert.equal(usePowerShellQuoting(false, 'pwsh'), false);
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

test('terminalShortcut preserves macOS Cmd bindings and frees Ctrl shell chords on Windows/Linux', () => {
  assert.equal(terminalShortcut('find', true), 'mod+f');
  assert.equal(terminalShortcut('clear', true), 'mod+k');
  assert.equal(terminalShortcut('selectAll', true), 'mod+a');
  assert.equal(terminalShortcut('splitRight', true), 'mod+d');
  assert.equal(terminalShortcut('splitDown', true), 'shift+mod+d');
  assert.equal(terminalShortcut('newTab', true), 'mod+t');
  assert.equal(terminalShortcut('closePane', true), 'mod+w');

  assert.equal(terminalShortcut('find', false), 'shift+mod+f');
  assert.equal(terminalShortcut('clear', false), 'shift+mod+k');
  assert.equal(terminalShortcut('selectAll', false), 'shift+mod+a');
  assert.equal(terminalShortcut('copy', false), 'shift+mod+c');
  assert.equal(terminalShortcut('paste', false), 'shift+mod+v');
  assert.equal(terminalShortcut('prevPrompt', false), 'shift+mod+up');
  assert.equal(terminalShortcut('nextPrompt', false), 'shift+mod+down');
  assert.equal(terminalShortcut('splitRight', false), 'shift+mod+d');
  assert.equal(terminalShortcut('splitDown', false), 'alt+shift+mod+d');
  assert.equal(terminalShortcut('newTab', false), 'shift+mod+t');
  assert.equal(terminalShortcut('closePane', false), 'shift+mod+w');
  assert.equal(terminalShortcut('toggleZoom', false), 'shift+mod+enter');
});

test('formatShellLabel and shortDirName handle Windows shells, paths, and OSC titles without breaking POSIX', () => {
  assert.equal(shortDirName('C:\\Users\\alice'), '~');
  assert.equal(shortDirName('C:\\Users\\alice\\'), '~');
  assert.equal(shortDirName('C:\\'), 'C:\\');
  assert.equal(shortDirName('C:/'), 'C:\\');
  assert.equal(shortDirName('\\\\server\\share\\repo'), 'repo');
  assert.equal(shortDirName('/tmp/foo\\bar'), 'foo\\bar');

  assert.deepEqual(
    formatShellLabel({
      oscTitle: 'C:\\Users\\alice\\maka',
      cwd: 'C:\\Users\\alice\\maka',
      command: "& 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' -NoLogo",
    }),
    { label: 'pwsh · maka', tooltip: 'C:\\Users\\alice\\maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: '',
      cwd: 'C:\\Users\\alice\\maka',
      command: '"C:\\Program Files\\Git\\bin\\bash.exe" -l',
    }),
    { label: 'bash · maka', tooltip: 'C:\\Users\\alice\\maka' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: '',
      cwd: 'C:\\Users\\alice',
      command: '"C:\\Windows\\System32\\cmd.exe" /d /q',
    }),
    { label: 'cmd · ~', tooltip: 'C:\\Users\\alice' },
  );
  assert.deepEqual(
    formatShellLabel({
      oscTitle: '',
      cwd: 'C:\\Users\\alice',
      command: '%ComSpec% /d /q',
    }),
    { label: 'shell · ~', tooltip: 'C:\\Users\\alice' },
  );
});

test('fileUriToLocalPath preserves UNC shares on Windows and hostnamed POSIX URIs on macOS/Linux', () => {
  assert.equal(
    fileUriToLocalPath('file:///C:/Users/dev/My%20File.txt', true),
    'C:\\Users\\dev\\My File.txt',
  );
  assert.equal(
    fileUriToLocalPath('file://localhost/C:/Users/dev/a.txt', true),
    'C:\\Users\\dev\\a.txt',
  );
  assert.equal(
    fileUriToLocalPath('file://MY-PC/C:/Users/dev/a.txt', true),
    'C:\\Users\\dev\\a.txt',
  );
  assert.equal(
    fileUriToLocalPath('file://fileserver/share/My%20Docs/a.txt', true),
    '\\\\fileserver\\share\\My Docs\\a.txt',
  );
  assert.equal(
    fileUriToLocalPath('file://macbook.local/Users/dev/a.txt', false),
    '/Users/dev/a.txt',
  );
  assert.equal(
    fileUriToLocalPath('file:///Users/dev/My%20File.txt', false),
    '/Users/dev/My File.txt',
  );
});

test('resolveTerminalFileTarget handles Windows case-insensitivity, root clamping, UNC, and MSYS paths', () => {
  assert.deepEqual(
    resolveTerminalFileTarget(
      'c:\\users\\dev\\maka\\sub\\..\\src\\main.rs',
      'C:\\Users\\dev\\maka',
      'C:\\Users\\dev\\maka',
    ),
    { kind: 'workspace', relativePath: 'src/main.rs' },
  );
  assert.deepEqual(
    resolveTerminalFileTarget(
      'src\\app\\Terminal.tsx',
      'C:\\Users\\dev\\maka',
      'C:\\Users\\dev\\maka',
    ),
    { kind: 'workspace', relativePath: 'src/app/Terminal.tsx' },
  );
  assert.deepEqual(
    resolveTerminalFileTarget(
      '../../../../outside.txt',
      'C:\\Users\\dev\\maka',
      'C:\\Users\\dev\\maka',
    ),
    { kind: 'external', absolutePath: 'C:/outside.txt' },
  );
  assert.deepEqual(
    resolveTerminalFileTarget(
      '/c/Users/dev/maka/src/main.rs',
      '/c/Users/dev/maka',
      'C:\\Users\\dev\\maka',
    ),
    { kind: 'workspace', relativePath: 'src/main.rs' },
  );
  assert.deepEqual(
    resolveTerminalFileTarget('\\\\srv\\share\\sub\\..\\a.txt', 'C:\\Users\\dev', 'C:\\Users\\dev'),
    { kind: 'external', absolutePath: '\\\\srv\\share\\a.txt' },
  );
  // Drive-rooted single-backslash path resolves against the current drive root, not cwd.
  assert.deepEqual(
    resolveTerminalFileTarget(
      '\\Users\\dev\\maka\\src\\main.rs',
      'C:\\Users\\dev\\maka\\sub',
      'C:\\Users\\dev\\maka',
    ),
    { kind: 'workspace', relativePath: 'src/main.rs' },
  );
  // Remote Linux/POSIX workspace keeps /c/... and literal backslashes intact.
  assert.deepEqual(resolveTerminalFileTarget('/c/data/a\\b.txt', '/c/data', '/c/data'), {
    kind: 'workspace',
    relativePath: 'a\\b.txt',
  });
});
