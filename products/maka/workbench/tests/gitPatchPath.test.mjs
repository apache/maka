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
  parseGitDiffHeaderPaths,
  unquoteGitName,
  unquoteGitPath,
  workspacePatchPath,
} from '../app/gitPatchPath.ts';

test('a workspace key matches the patch before display substitutions', () => {
  const path = { bytesBase64: Buffer.from('中\u0085.txt').toString('base64') };
  assert.equal(
    workspacePatchPath(path, '中\uFFFD.txt'),
    unquoteGitPath('"b/\\344\\270\\255\\302\\205.txt"'),
  );
});

test('quoted gitWorkspaceDiff names decode to the status path label', () => {
  assert.equal(unquoteGitPath('"b/\\344\\270\\255.txt"'), '中.txt');
  assert.equal(unquoteGitPath('"a/\\344\\270\\255 \\346\\226\\207.txt"'), '中 文.txt');
  assert.equal(unquoteGitPath('"b/sp ace.txt"'), 'sp ace.txt');
  assert.equal(unquoteGitPath('"b/back\\\\slash.txt"'), 'back\\slash.txt');
  assert.equal(unquoteGitPath('"b/q\\"uote.txt"'), 'q"uote.txt');
  assert.equal(unquoteGitPath('"b/\\377.txt"'), '\uFFFD.txt');
});

test('unquoted names and /dev/null keep their meaning', () => {
  assert.equal(unquoteGitPath('b/中.txt'), '中.txt');
  assert.equal(unquoteGitPath('/dev/null'), '');
  assert.equal(unquoteGitName('a/kept.txt'), 'a/kept.txt');
  assert.equal(unquoteGitName('"a/\\344\\270\\255.txt"'), 'a/中.txt');
});

test('parseGitDiffHeaderPaths resolves header-only, spaced, quoted, and CRLF diff --git lines', () => {
  assert.deepEqual(parseGitDiffHeaderPaths('diff --git a/empty.txt b/empty.txt'), {
    oldPath: 'empty.txt',
    newPath: 'empty.txt',
  });
  assert.deepEqual(parseGitDiffHeaderPaths('diff --git a/bin/run.sh b/bin/run.sh\r'), {
    oldPath: 'bin/run.sh',
    newPath: 'bin/run.sh',
  });
  assert.deepEqual(parseGitDiffHeaderPaths('diff --git a/dir/my file.txt b/dir/my file.txt'), {
    oldPath: 'dir/my file.txt',
    newPath: 'dir/my file.txt',
  });
  assert.deepEqual(
    parseGitDiffHeaderPaths('diff --git "a/\\344\\270\\255.txt" "b/\\344\\270\\255.txt"'),
    {
      oldPath: '中.txt',
      newPath: '中.txt',
    },
  );
  assert.deepEqual(parseGitDiffHeaderPaths('diff --git a/a/old.txt b/a/new.txt'), {
    oldPath: 'a/old.txt',
    newPath: 'a/new.txt',
  });
  assert.equal(parseGitDiffHeaderPaths('--- a/empty.txt'), null);
});
