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
import { workingFileEntries } from '../app/workingChanges.ts';

const path = (name) => ({ bytesBase64: Buffer.from(name).toString('base64') });
const entry = (area, name, digest) => ({ area, path: path(name), kind: 'modified', digest });
const HEAD_TO_INDEX = '100644:f70f10e..100644:223b783';
const status = (worktreeBlob) => [
  entry('staged', 'f.txt', HEAD_TO_INDEX),
  entry('staged', 's.txt', '100644:5abb5bb..100644:655c6e6'),
  entry('worktree', 'f.txt', `100644:223b783..100644:${worktreeBlob}`),
  entry('worktree', 'w.txt', '100644:c170993..100644:5ceab26'),
];
const rowDigest = (entries, name) =>
  workingFileEntries(entries).find((row) => row.path.bytesBase64 === path(name).bytesBase64)
    ?.digest;

test('a partially staged file row changes digest when only its worktree side changes', () => {
  const rows = workingFileEntries(status('3cc58df'));
  assert.deepEqual(
    rows.map((row) => Buffer.from(row.path.bytesBase64, 'base64').toString()),
    ['f.txt', 's.txt', 'w.txt'],
  );
  assert.equal(rowDigest(status('3cc58df'), 'f.txt'), rowDigest(status('3cc58df'), 'f.txt'));
  assert.notEqual(rowDigest(status('1784810'), 'f.txt'), rowDigest(status('3cc58df'), 'f.txt'));
});

test('single-area rows keep the status entry digest', () => {
  assert.equal(rowDigest(status('3cc58df'), 's.txt'), '100644:5abb5bb..100644:655c6e6');
  assert.equal(rowDigest(status('3cc58df'), 'w.txt'), '100644:c170993..100644:5ceab26');
});
