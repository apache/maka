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
