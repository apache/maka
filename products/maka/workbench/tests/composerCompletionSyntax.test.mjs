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
  completionToken,
  fileInvocation,
  isWindowsWorkspacePath,
  parseFileCompletionQuery,
  referenceEdit,
} from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';

test('quoted file completion leaves the following line intact after a trailing backslash', () => {
  const prefix = 'Open @"docs';
  const caret = { start: prefix.length, end: prefix.length };
  for (const newline of ['\n', '\r', '\r\n']) {
    const suffix = `\\${newline}Keep this entire sentence "please".`;
    const text = prefix + suffix;
    const token = completionToken(text, caret);
    assert.equal(token?.query, 'docs');
    const edit = referenceEdit(text, caret, token, fileInvocation('docs/README.md'));
    assert.equal(
      text.slice(0, edit.start) + edit.text + text.slice(edit.end),
      'Open @docs/README.md ' + suffix,
    );
  }
});

test('quoted file completion keeps typed backslash paths instead of JSON escapes', () => {
  // The scanner quotes `\` with the next character; `\"` and `\\` collapse,
  // while path separators survive: JSON escapes reject `C:\Users` and rewrite
  // `C:\temp` into `C:<TAB>emp`.
  const caret = (text) => ({ start: text.length, end: text.length });

  const windows = completionToken('Open @"C:\\Users\\docs', caret('Open @"C:\\Users\\docs'));
  assert.equal(windows?.kind, 'file');
  assert.equal(windows?.query, 'C:\\Users\\docs');

  const escapes = completionToken('Open @"C:\\temp\\file', caret('Open @"C:\\temp\\file'));
  assert.equal(escapes?.kind, 'file');
  assert.equal(escapes?.query, 'C:\\temp\\file');

  const posix = completionToken('Open @"reports\\draft', caret('Open @"reports\\draft'));
  assert.equal(posix?.kind, 'file');
  assert.equal(posix?.query, 'reports\\draft');

  const escapedQuote = completionToken('Open @"a\\"b', caret('Open @"a\\"b'));
  assert.equal(escapedQuote?.kind, 'file');
  assert.equal(escapedQuote?.query, 'a"b');
});

test('parseFileCompletionQuery normalizes Windows backslashes for .\\, ~\\, and nested paths', () => {
  const decode = (dir) => (dir ? Buffer.from(dir.bytesBase64, 'base64').toString('utf8') : null);

  const rel = parseFileCompletionQuery('.\\src\\main', null, true);
  assert.equal(rel.query, 'main');
  assert.equal(decode(rel.directory), 'src');

  const home = parseFileCompletionQuery('~\\Desktop\\proj', null, true);
  assert.equal(home.query, 'proj');
  assert.equal(decode(home.directory), '~/Desktop');

  const homeRoot = parseFileCompletionQuery('~\\', null, true);
  assert.equal(homeRoot.query, '');
  assert.equal(decode(homeRoot.directory), '~');

  const dotRoot = parseFileCompletionQuery('.\\', null, true);
  assert.equal(dotRoot.query, '');
  assert.equal(dotRoot.directory, null);

  const hintPath = { bytesBase64: 'aGludA==' };
  const hinted = parseFileCompletionQuery('src\\lib', { prefix: 'src', path: hintPath }, true);
  assert.equal(hinted.query, 'lib');
  assert.deepEqual(hinted.directory, hintPath);

  // On Unix, backslashes stay literal filename characters.
  const unixLiteral = parseFileCompletionQuery('reports\\draft/readme', null, false);
  assert.equal(unixLiteral.query, 'readme');
  assert.equal(decode(unixLiteral.directory), 'reports\\draft');
});

test('isWindowsWorkspacePath selects path rules from the workspace Host rather than client OS', () => {
  const decode = (dir) => (dir ? Buffer.from(dir.bytesBase64, 'base64').toString('utf8') : null);

  // Windows Host (local or remote from a non-Windows client): drive and UNC paths.
  for (const workspace of ['C:\\Users\\Alice\\repo', 'D:/work/repo', '\\\\server\\share\\repo']) {
    assert.equal(isWindowsWorkspacePath(workspace), true, workspace);
    const parsed = parseFileCompletionQuery('src\\main', null, isWindowsWorkspacePath(workspace));
    assert.equal(parsed.query, 'main');
    assert.equal(decode(parsed.directory), 'src');
  }

  // POSIX Host (local or remote Linux/WSL from a Windows client): preserve literal backslashes.
  for (const workspace of ['/home/alice/repo', '/Users/alice/repo', '']) {
    assert.equal(isWindowsWorkspacePath(workspace), false, workspace);
    const parsed = parseFileCompletionQuery(
      'reports\\draft/file',
      null,
      isWindowsWorkspacePath(workspace),
    );
    assert.equal(parsed.query, 'file');
    assert.equal(decode(parsed.directory), 'reports\\draft');
  }
});
