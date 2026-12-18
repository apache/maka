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
  const unixLiteral = parseFileCompletionQuery('src\\main', null, false);
  assert.equal(unixLiteral.query, 'src\\main');
  assert.equal(unixLiteral.directory, null);
});
