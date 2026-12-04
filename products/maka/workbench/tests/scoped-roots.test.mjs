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
  checkoutKey,
  creationTarget,
  groupLogicalProjects,
  mergeCatalogHeads,
  normalizeRepositoryIdentity,
  evaluateAutoLoad,
  sessionKey,
  shouldAutoLoadMore,
  toggleCollapsedGroup,
} from '../app/scopedRoots.ts';

const session = (
  id,
  updatedAt,
  { pinned = false, path = '/workspace', projectId, worktree } = {},
) => ({
  id,
  updatedAt,
  pinned,
  workspace: { path, projectId, worktree: worktree ? { directory: worktree } : null },
});
const source = (rootId, sessions, after = null) => ({ rootId, sessions, after });
const row = (rootId, session) => ({ ref: { rootId, sessionId: session.id }, session });
const ids = (rows) => rows.map(({ ref }) => [ref.rootId, ref.sessionId]);
const project = (id, name, path) => ({
  reference: { id },
  available: true,
  archived: false,
  name,
  path,
});
const root = (rootId, kind, connected) => ({
  rootId,
  kind,
  connected,
  name: rootId,
  hostFs: false,
  endpoints: ['agent'],
});

test('an explicit creation target remains unavailable if its Root disappears or has not loaded', () => {
  const local = root('wsl', 'local', true);
  const offline = root('home', 'remote', false);
  assert.equal(creationTarget([local], 'home'), undefined);
  assert.equal(creationTarget([local, offline], 'home'), offline);
  assert.equal(creationTarget([local, offline], undefined), local);
});

test('the same session ID on two Roots has distinct rows, with deterministic pinned-first ordering', () => {
  const result = mergeCatalogHeads(
    [
      source('b', [session('same', 20), session('later', 10)]),
      source('a', [session('pin', 1, { pinned: true }), session('same', 20)]),
    ],
    5,
  );
  assert.deepEqual(ids(result.rows), [
    ['a', 'pin'],
    ['a', 'same'],
    ['b', 'same'],
    ['b', 'later'],
  ]);
  assert.notEqual(sessionKey(result.rows[1].ref), sessionKey(result.rows[2].ref));
  assert.equal(result.hasMore, false);
});

test('an exhausted source with a cursor gates the other heads until its next page is known', () => {
  const short = source('a', [session('a1', 40)], 'a1');
  const other = source('b', [session('b1', 35), session('b2', 10)], 'b2');
  const pending = mergeCatalogHeads([short, other], 3);
  assert.deepEqual(ids(pending.rows), [['a', 'a1']]);
  assert.equal(pending.waitingFor, 'a');

  const complete = mergeCatalogHeads(
    [source('a', [...short.sessions, session('a2', 38)]), other],
    3,
  );
  assert.deepEqual(ids(complete.rows), [
    ['a', 'a1'],
    ['a', 'a2'],
    ['b', 'b1'],
  ]);
  assert.equal(complete.waitingFor, null);
  assert.equal(complete.hasMore, true);
});

test('the merge compares only exposed heads and preserves a Host cursor order that differs from updatedAt', () => {
  const result = mergeCatalogHeads(
    [
      source('a', [session('first-on-a', 30), session('second-on-a', 60)]),
      source('b', [session('first-on-b', 45)]),
    ],
    4,
  );
  assert.deepEqual(ids(result.rows), [
    ['b', 'first-on-b'],
    ['a', 'first-on-a'],
    ['a', 'second-on-a'],
  ]);
});

test('repository identity strips credentials, normalizes default ports and distinguishes unrelated origins', () => {
  const canonical = 'github.com/apache/maka';
  for (const remote of [
    'https://name:secret@GITHUB.COM:443/Apache/Maka.git/?token=secret#fragment',
    'ssh://git@github.com:22/apache/maka',
    'git@github.com:apache/maka.git',
    { host: 'github.com', owner: 'apache', repo: 'maka' },
  ]) {
    assert.equal(normalizeRepositoryIdentity(remote), canonical);
  }
  assert.notEqual(
    normalizeRepositoryIdentity('ssh://git@example.com:2222/org/repo'),
    normalizeRepositoryIdentity('git@example.com:org/repo'),
  );
  assert.equal(normalizeRepositoryIdentity('/local/path/repo.git'), null);
  assert.equal(normalizeRepositoryIdentity('C:\\code\\repo'), null);
  assert.equal(normalizeRepositoryIdentity('file:///local/path/repo.git'), null);
});

test('one logical repository preserves each Root and checkout and leaves unidentified paths scoped', () => {
  const rows = [
    row('desk', session('same', 40, { path: '/code/maka', projectId: 'p' })),
    row(
      'laptop',
      session('same', 39, {
        path: '/mnt/code/maka',
        worktree: '/mnt/worktree/maka',
        projectId: 'p',
      }),
    ),
    row('desk', session('other', 38, { path: '/same' })),
    row('laptop', session('other', 37, { path: '/same' })),
  ];
  const groups = groupLogicalProjects(
    rows,
    new Map([
      ['desk', [project('p', 'Maka', '/code/maka')]],
      ['laptop', [project('p', 'Maka other', '/mnt/code/maka')]],
    ]),
    new Map([
      [checkoutKey('desk', '/code/maka'), 'github.com/apache/maka'],
      [checkoutKey('laptop', '/mnt/worktree/maka'), 'github.com/apache/maka'],
      [checkoutKey('laptop', '/mnt/code/maka'), 'github.com/apache/maka'],
    ]),
  );
  assert.deepEqual(groups[0].checkouts, [
    { rootId: 'desk', path: '/code/maka', projectId: 'p' },
    { rootId: 'laptop', path: '/mnt/code/maka', projectId: 'p' },
  ]);
  assert.deepEqual(ids(groups[0].sessions), [
    ['desk', 'same'],
    ['laptop', 'same'],
  ]);
  assert.deepEqual(
    groups.slice(1).map((group) => group.checkouts[0].rootId),
    ['desk', 'laptop'],
  );
});

test('sessions from deleted or unidentified worktrees roll up into their registered project group', () => {
  const rows = [
    row('host', session('main', 40, { path: '/Users/dev/maka', projectId: 'p-maka' })),
    row(
      'host',
      session('deleted-wt', 39, {
        path: '/Users/dev/maka/.worktrees/old-pr',
        projectId: 'p-maka',
      }),
    ),
    row(
      'host',
      session('deleted-wt-2', 38, {
        path: '/Users/dev/maka',
        worktree: '/Users/dev/maka/.worktrees/other-pr',
        projectId: 'p-maka',
      }),
    ),
    row('host', session('non-git-a', 37, { path: '/Users/dev/notes', projectId: 'p-notes' })),
    row('host', session('non-git-b', 36, { path: '/Users/dev/notes/sub', projectId: 'p-notes' })),
  ];
  const projects = new Map([
    [
      'host',
      [
        project('p-maka', 'maka', '/Users/dev/maka'),
        project('p-notes', 'notes', '/Users/dev/notes'),
      ],
    ],
  ]);
  // Main repo resolved, deleted worktrees failed (null), non-git project has no remote.
  const identities = new Map([
    [checkoutKey('host', '/Users/dev/maka'), 'github.com/apache/maka'],
    [checkoutKey('host', '/Users/dev/maka/.worktrees/old-pr'), null],
    [checkoutKey('host', '/Users/dev/maka/.worktrees/other-pr'), null],
    [checkoutKey('host', '/Users/dev/notes'), null],
  ]);
  const groups = groupLogicalProjects(rows, projects, identities);
  assert.equal(groups.length, 2);
  assert.equal(groups[0].name, 'maka');
  assert.deepEqual(groups[0].checkouts, [
    { rootId: 'host', path: '/Users/dev/maka', projectId: 'p-maka' },
  ]);
  assert.deepEqual(ids(groups[0].sessions), [
    ['host', 'main'],
    ['host', 'deleted-wt'],
    ['host', 'deleted-wt-2'],
  ]);
  assert.equal(groups[1].name, 'notes');
  assert.deepEqual(groups[1].checkouts, [
    { rootId: 'host', path: '/Users/dev/notes', projectId: 'p-notes' },
  ]);
  assert.deepEqual(ids(groups[1].sessions), [
    ['host', 'non-git-a'],
    ['host', 'non-git-b'],
  ]);
});

test('sidebar auto-load triggers near bottom or when content is shorter than viewport', () => {
  assert.equal(shouldAutoLoadMore(0, 1000, 0), false);
  assert.equal(shouldAutoLoadMore(0, 0, 600), false);
  assert.equal(shouldAutoLoadMore(0, 2000, 600), false);
  assert.equal(shouldAutoLoadMore(1159, 2000, 600), false);
  assert.equal(shouldAutoLoadMore(1160, 2000, 600), true);
  assert.equal(shouldAutoLoadMore(0, 400, 600), true);
});

test('toggleCollapsedGroup collapses and expands project groups immutably', () => {
  const empty = new Set();
  const collapsed = toggleCollapsedGroup(empty, 'repo:maka');
  assert.equal(empty.has('repo:maka'), false);
  assert.equal(collapsed.has('repo:maka'), true);
  const expanded = toggleCollapsedGroup(collapsed, 'repo:maka');
  assert.equal(expanded.has('repo:maka'), false);
});

test('auto-load advances through a large collapsed project spanning multiple pages to reveal the next project', () => {
  // Simulate 5 pages belonging to a collapsed/capped project (0 visible row increase),
  // followed by page 6 revealing a new project (+2 visible rows).
  const pageVisibleDeltas = [0, 0, 0, 0, 0, 2];
  let visibleRows = 12; // full viewport (10 rows)
  let page = 0;
  let request = { startVisibleRows: visibleRows, contextKey: 'all:all', pagesWithoutProgress: 0 };

  while (page < pageVisibleDeltas.length) {
    const step = evaluateAutoLoad({
      request,
      contextKey: 'all:all',
      visibleRows,
      viewportRows: 10,
      hasMore: page < pageVisibleDeltas.length,
      loading: false,
      blocked: false,
    });
    assert.equal(step.kind, 'fetch', `expected page ${page + 1} to keep fetching`);
    visibleRows += pageVisibleDeltas[page];
    page += 1;
    request = { ...request, pagesWithoutProgress: request.pagesWithoutProgress + 1 };
  }

  assert.equal(page, 6);
  assert.equal(visibleRows, 14);
  const settled = evaluateAutoLoad({
    request,
    contextKey: 'all:all',
    visibleRows,
    viewportRows: 10,
    hasMore: true,
    loading: false,
    blocked: false,
  });
  assert.equal(settled.kind, 'clear');

  // Once cleared and viewport is filled, no eager fetch fires without a new scroll demand.
  const idle = evaluateAutoLoad({
    request: null,
    contextKey: 'all:all',
    visibleRows,
    viewportRows: 10,
    hasMore: true,
    loading: false,
    blocked: false,
  });
  assert.equal(idle.kind, 'idle');
});
