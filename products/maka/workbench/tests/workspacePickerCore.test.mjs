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
  extendWorkspaceTrail,
  joinWorkspacePath,
  normalizePastedWorkspacePath,
  parseRecentWorkspaces,
  workspacePathTrail,
} from '../app/workspacePickerCore.ts';

test('parseRecentWorkspaces accepts string and object entries without duplicates', () => {
  assert.deepEqual(
    parseRecentWorkspaces([
      { path: '/work/alpha' },
      '/work/beta',
      { path: '/work/alpha' },
      { path: 42 },
      null,
    ]),
    [{ path: '/work/alpha' }, { path: '/work/beta' }],
  );
  assert.deepEqual(parseRecentWorkspaces(null), []);
});

test('normalizePastedWorkspacePath recognizes pasted folder paths and rejects search text', () => {
  assert.equal(normalizePastedWorkspacePath('  /Users/alice/project/  '), '/Users/alice/project');
  assert.equal(
    normalizePastedWorkspacePath('"/Users/alice/My Project"'),
    '/Users/alice/My Project',
  );
  assert.equal(normalizePastedWorkspacePath('~/project/'), '~/project');
  assert.equal(
    normalizePastedWorkspacePath('C:\\Users\\Alice\\project\\'),
    'C:\\Users\\Alice\\project',
  );
  assert.equal(
    normalizePastedWorkspacePath('\\\\server\\share\\project'),
    '\\\\server\\share\\project',
  );
  assert.equal(
    normalizePastedWorkspacePath('file:///Users/alice/My%20Project'),
    '/Users/alice/My Project',
  );
  assert.equal(normalizePastedWorkspacePath('file://server/share/repo'), '\\\\server\\share\\repo');
  assert.equal(normalizePastedWorkspacePath('//server/share/project/'), '//server/share/project');
  assert.equal(
    normalizePastedWorkspacePath('//server/share/project\\', true),
    '//server/share/project',
  );
  assert.equal(normalizePastedWorkspacePath('//tmp/reports\\'), '//tmp/reports\\');
  assert.equal(normalizePastedWorkspacePath('/tmp/reports\\'), '/tmp/reports\\');
  assert.equal(normalizePastedWorkspacePath('/tmp/\\draft'), '/tmp/\\draft');
  assert.equal(normalizePastedWorkspacePath('project'), null);
  assert.equal(normalizePastedWorkspacePath('~/'), '~/');
});

test('workspacePathTrail builds navigable breadcrumbs for pasted and recent paths', () => {
  assert.deepEqual(workspacePathTrail('/Users/alice/project'), [
    { name: '/', path: '/' },
    { name: 'Users', path: '/Users' },
    { name: 'alice', path: '/Users/alice' },
    { name: 'project', path: '/Users/alice/project' },
  ]);
  assert.deepEqual(workspacePathTrail('~/project'), [
    { name: '~', path: '~' },
    { name: 'project', path: '~/project' },
  ]);
  assert.deepEqual(workspacePathTrail('C:\\Users\\Alice'), [
    { name: 'C:', path: 'C:\\' },
    { name: 'Users', path: 'C:\\Users' },
    { name: 'Alice', path: 'C:\\Users\\Alice' },
  ]);
  assert.deepEqual(workspacePathTrail('//server/share/repo'), [
    { name: '//server/share', path: '//server/share' },
    { name: 'repo', path: '//server/share/repo' },
  ]);
  assert.deepEqual(workspacePathTrail('\\\\server\\share\\repo'), [
    { name: '\\\\server\\share', path: '\\\\server\\share' },
    { name: 'repo', path: '\\\\server\\share\\repo' },
  ]);
  assert.deepEqual(workspacePathTrail('//tmp/reports\\/draft'), [
    { name: '//tmp/reports\\', path: '//tmp/reports\\' },
    { name: 'draft', path: '//tmp/reports\\/draft' },
  ]);
});

test('extendWorkspaceTrail appends relative descendants and falls back for unrelated paths', () => {
  const base = [
    { name: '~', path: '~' },
    { name: 'project', path: '~/project' },
  ];
  assert.deepEqual(extendWorkspaceTrail(base, '~/project', '~/project/packages/app'), [
    ...base,
    { name: 'packages', path: '~/project/packages' },
    { name: 'app', path: '~/project/packages/app' },
  ]);
  assert.deepEqual(
    extendWorkspaceTrail(base, '~/project', '/tmp/other'),
    workspacePathTrail('/tmp/other'),
  );
  assert.equal(joinWorkspacePath('/Users/alice', 'project'), '/Users/alice/project');
  assert.equal(joinWorkspacePath('/Users/alice', '\\draft'), '/Users/alice/\\draft');
  assert.equal(joinWorkspacePath('/tmp/reports\\', 'draft'), '/tmp/reports\\/draft');
  assert.deepEqual(
    extendWorkspaceTrail(
      [
        { name: '/', path: '/' },
        { name: 'tmp', path: '/tmp' },
        { name: 'reports\\', path: '/tmp/reports\\' },
      ],
      '/tmp/reports\\',
      '/tmp/reports\\/draft',
    ),
    [
      { name: '/', path: '/' },
      { name: 'tmp', path: '/tmp' },
      { name: 'reports\\', path: '/tmp/reports\\' },
      { name: 'draft', path: '/tmp/reports\\/draft' },
    ],
  );
  assert.deepEqual(workspacePathTrail('/tmp/reports\\/draft'), [
    { name: '/', path: '/' },
    { name: 'tmp', path: '/tmp' },
    { name: 'reports\\', path: '/tmp/reports\\' },
    { name: 'draft', path: '/tmp/reports\\/draft' },
  ]);
  assert.equal(
    joinWorkspacePath('C:\\Users\\alice', 'project/sub'),
    'C:\\Users\\alice\\project\\sub',
  );
  assert.deepEqual(extendWorkspaceTrail([{ name: '/', path: '/' }], '/tmp', '/tmp/a\\b'), [
    { name: '/', path: '/' },
    { name: 'a\\b', path: '/tmp/a\\b' },
  ]);
  assert.deepEqual(
    extendWorkspaceTrail(
      [{ name: '//tmp/reports\\', path: '//tmp/reports\\' }],
      '//tmp/reports\\',
      '//tmp/reports\\/draft',
    ),
    [
      { name: '//tmp/reports\\', path: '//tmp/reports\\' },
      { name: 'draft', path: '//tmp/reports\\/draft' },
    ],
  );
});
