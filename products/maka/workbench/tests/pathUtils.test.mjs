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
import { workspaceLabel } from '../app/automationsCore.ts';
import { pathBasename, splitPathSegments } from '../app/pathUtils.ts';
import { workspaceDifferenceLabel } from '../app/sessionFamilyState.ts';

test('splitPathSegments splits POSIX, Windows drive, UNC, and mixed separators', () => {
  assert.deepEqual(splitPathSegments('/Users/alice/maka/'), ['Users', 'alice', 'maka']);
  assert.deepEqual(splitPathSegments('/home/alice/reports\\draft/'), [
    'home',
    'alice',
    'reports\\draft',
  ]);
  assert.deepEqual(splitPathSegments('C:\\Users\\Alice\\maka\\'), ['C:', 'Users', 'Alice', 'maka']);
  assert.deepEqual(splitPathSegments('\\\\server\\share\\repo'), ['server', 'share', 'repo']);
  assert.deepEqual(splitPathSegments('C:\\Users/Alice\\maka'), ['C:', 'Users', 'Alice', 'maka']);
  assert.deepEqual(splitPathSegments('/'), []);
  assert.deepEqual(splitPathSegments('\\'), []);
  assert.deepEqual(splitPathSegments(''), []);
});

test('pathBasename extracts leaf names across POSIX, Windows drive, and UNC paths', () => {
  assert.equal(pathBasename('/Users/alice/maka'), 'maka');
  assert.equal(pathBasename('/Users/alice/maka/'), 'maka');
  assert.equal(pathBasename('/home/alice/reports\\draft'), 'reports\\draft');
  assert.equal(pathBasename('/home/alice/reports\\draft/'), 'reports\\draft');
  assert.equal(pathBasename('C:\\Users\\Alice\\maka'), 'maka');
  assert.equal(pathBasename('C:\\Users\\Alice\\maka\\'), 'maka');
  assert.equal(pathBasename('\\\\server\\share\\maka'), 'maka');
  assert.equal(pathBasename('C:\\'), 'C:');
  assert.equal(pathBasename('/'), '/');
  assert.equal(pathBasename(''), '');
});

test('workspaceLabel handles Windows drive and UNC paths without showing full raw paths', () => {
  assert.equal(workspaceLabel('C:\\Users\\Alice\\demo'), 'demo');
  assert.equal(workspaceLabel('C:\\Users\\Alice\\demo\\'), 'demo');
  assert.equal(workspaceLabel('\\\\server\\share\\demo'), 'demo');
  assert.equal(workspaceLabel('/Users/alice/demo/'), 'demo');
  assert.equal(workspaceLabel('/home/alice/reports\\draft'), 'reports\\draft');
  assert.equal(workspaceLabel('/'), '/');
  assert.equal(workspaceLabel(null), '');
  assert.equal(workspaceLabel(undefined), '');
});

test('workspaceDifferenceLabel detects .worktrees and leaf names on Windows and POSIX paths', () => {
  assert.equal(
    workspaceDifferenceLabel(
      'C:\\Users\\Alice\\repo\\.worktrees\\feat-1',
      'C:\\Users\\Alice\\repo',
    ),
    'wt/feat-1',
  );
  assert.equal(
    workspaceDifferenceLabel(
      'C:\\Users\\Alice\\repo\\.worktrees\\feat-1\\',
      'C:\\Users\\Alice\\repo',
    ),
    'wt/feat-1',
  );
  assert.equal(
    workspaceDifferenceLabel('C:\\Users\\Alice\\other-repo', 'C:\\Users\\Alice\\repo'),
    'other-repo',
  );
  assert.equal(
    workspaceDifferenceLabel('/Users/alice/repo/.worktrees/feat-1', '/Users/alice/repo'),
    'wt/feat-1',
  );
  assert.equal(
    workspaceDifferenceLabel('/home/alice/reports\\draft', '/home/alice/main'),
    'reports\\draft',
  );
  assert.equal(
    workspaceDifferenceLabel('/home/alice/repo/.worktrees/reports\\draft', '/home/alice/repo'),
    'wt/reports\\draft',
  );
  assert.equal(workspaceDifferenceLabel('C:\\Users\\Alice\\repo', 'C:\\Users\\Alice\\repo'), '');
});
