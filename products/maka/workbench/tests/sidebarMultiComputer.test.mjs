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
  buildLogicalSessionGroups,
  buildSessionSubtitle,
  collectLogicalGroupUnreadTargets,
  countBakaOpenChoices,
  collectMultiComputerUnreadTargets,
  collectRemoteProjectUnreadTargets,
  hasAnyBakaUnread,
  isAnyBakaSelected,
  mergeMultiComputerSidebar,
  projectComputerPlacement,
  projectHeaderComputer,
  remoteRowKey,
  resolveMultiComputerTargetRoot,
  resolveNewConversationRoute,
  resolveSidebarSearch,
  recallDestination,
} from '../app/sidebarMultiComputer.ts';
import {
  interleavePeerGroups,
  matchesBakaMentionQuery,
  peerSessionMentions,
  sessionInvocation,
  sessionMentionGroups,
  stripSessionReference,
} from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';

test('remote rows keep opaque root and session ids distinct', () => {
  assert.notEqual(
    remoteRowKey({ rootId: 'box:a', sessionId: 'b' }),
    remoteRowKey({ rootId: 'box', sessionId: 'a:b' }),
  );
});

const localRoot = {
  rootId: 'root-local',
  name: 'MacBook',
  kind: 'local',
  connected: true,
  connecting: false,
  mirrored: false,
  hostFs: true,
  endpoints: ['agent'],
  state: 'local',
};

const wslRoot = {
  rootId: 'root-wsl',
  name: 'Ubuntu',
  kind: 'wsl',
  wslDistro: 'Ubuntu',
  connected: true,
  connecting: false,
  mirrored: false,
  hostFs: true,
  endpoints: ['agent'],
  state: 'local',
};

const remoteRoot = {
  rootId: 'root-remote',
  name: 'Mac Studio',
  kind: 'remote',
  connected: false,
  connecting: false,
  mirrored: true,
  hostFs: false,
  endpoints: ['agent'],
  state: 'offline',
};

function makeSession(id, overrides = {}) {
  return {
    id,
    title: `Session ${id}`,
    kind: 'agent',
    activity: 'idle',
    pinned: false,
    archived: false,
    updatedAt: 1000,
    workspace: { path: '/code/maka', projectId: null },
    hasUnread: false,
    hasActiveChildren: false,
    ...overrides,
  };
}

test('single-computer project row collapses to one line when metadata is empty', () => {
  const tokens = buildSessionSubtitle({
    root: localRoot,
    hasMultipleComputers: false,
    hasLocalRoot: true,
    inProject: true,
    projectHeaderShowsComputer: false,
    projectLabel: 'maka',
  });
  assert.deepEqual(tokens, []);
});

test('local computer stays unmarked while non-local computers show their tag', () => {
  const localTokens = buildSessionSubtitle({
    root: localRoot,
    hasMultipleComputers: true,
    hasLocalRoot: true,
    inProject: true,
    projectHeaderShowsComputer: false,
    projectLabel: 'maka',
  });
  assert.deepEqual(localTokens, []);

  const wslTokens = buildSessionSubtitle({
    root: wslRoot,
    hasMultipleComputers: true,
    hasLocalRoot: true,
    inProject: true,
    projectHeaderShowsComputer: false,
    projectLabel: 'maka',
  });
  assert.deepEqual(wslTokens, [
    { kind: 'computer', name: 'Ubuntu', rootKind: 'wsl', offline: false },
  ]);

  const offlineTokens = buildSessionSubtitle({
    root: remoteRoot,
    hasMultipleComputers: true,
    hasLocalRoot: true,
    inProject: false,
    projectHeaderShowsComputer: false,
    projectLabel: 'maka',
    mirrored: true,
  });
  assert.deepEqual(offlineTokens, [
    { kind: 'computer', name: 'Mac Studio', rootKind: 'remote', offline: true },
    { kind: 'text', text: 'maka' },
  ]);
});

test('only an online computer named like its project folds into the title', () => {
  const computer = { rootId: 'studio', name: 'Mac Studio', rootKind: 'remote', offline: false };
  assert.equal(projectComputerPlacement('  macSTUDIO ', computer), 'inline');
  assert.equal(projectComputerPlacement('river-exhibition', computer), 'subtitle');
  assert.equal(projectComputerPlacement('Mac Studio', { ...computer, offline: true }), 'subtitle');
  assert.equal(projectComputerPlacement('Mac Studio', null), 'none');
});

test('single-computer non-local project lifts computer label to header and omits it from child rows', () => {
  const header = projectHeaderComputer(
    [{ rootId: 'root-wsl', path: '/home/dev/linux-app', projectId: null }],
    [localRoot, wslRoot],
    true,
    true,
  );
  assert.deepEqual(header, {
    rootId: 'root-wsl',
    name: 'Ubuntu',
    rootKind: 'wsl',
    offline: false,
  });

  const childTokens = buildSessionSubtitle({
    root: wslRoot,
    hasMultipleComputers: true,
    hasLocalRoot: true,
    inProject: true,
    projectHeaderShowsComputer: true,
    projectLabel: 'linux-app',
  });
  assert.deepEqual(childTokens, []);

  // Local-only project never shows a header tag.
  assert.equal(
    projectHeaderComputer(
      [{ rootId: 'root-local', path: '/Users/dev/maka', projectId: null }],
      [localRoot, wslRoot],
      true,
      true,
    ),
    null,
  );

  // Merged multi-computer repo omits header tag so child rows differentiate computers.
  assert.equal(
    projectHeaderComputer(
      [
        { rootId: 'root-local', path: '/Users/dev/maka', projectId: null },
        { rootId: 'root-wsl', path: '/home/dev/maka', projectId: null },
      ],
      [localRoot, wslRoot],
      true,
      true,
    ),
    null,
  );
});

test('mergeMultiComputerSidebar merges shared repos across local and WSL and honors computerFilter', () => {
  const localSess = makeSession('s-local', {
    updatedAt: 2000,
    workspace: { path: '/Users/dev/maka', projectId: null },
  });
  const wslShared = makeSession('s-wsl-1', {
    updatedAt: 3000,
    workspace: { path: '/home/dev/maka', projectId: null },
  });
  const wslOnly = makeSession('s-wsl-2', {
    updatedAt: 1500,
    workspace: { path: '/home/dev/linux-svc', projectId: null },
  });

  const baseInput = {
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    localGroups: [
      {
        key: 'path:/Users/dev/maka',
        name: 'maka',
        path: '/Users/dev/maka',
        project: null,
        customGroup: null,
        pinned: false,
        nested: new Set(),
        sessions: ['s-local'],
      },
    ],
    localSessionsById: new Map([['s-local', localSess]]),
    localWorkspaceLabel: (ws) => ws.path.split('/').at(-1) ?? ws.path,
    remoteRows: [
      {
        ref: { rootId: 'root-wsl', sessionId: 's-wsl-1', kind: 'agent' },
        session: wslShared,
        mirrored: false,
      },
      {
        ref: { rootId: 'root-wsl', sessionId: 's-wsl-2', kind: 'agent' },
        session: wslOnly,
        mirrored: false,
      },
    ],
    remoteProjectGroups: [
      {
        key: 'repo:github.com/apache/maka',
        name: 'maka',
        checkouts: [{ rootId: 'root-wsl', path: '/home/dev/maka', projectId: null }],
        sessions: [
          {
            ref: { rootId: 'root-wsl', sessionId: 's-wsl-1', kind: 'agent' },
            session: wslShared,
            mirrored: false,
          },
        ],
      },
      {
        key: 'checkout:root-wsl:/home/dev/linux-svc',
        name: 'linux-svc',
        checkouts: [{ rootId: 'root-wsl', path: '/home/dev/linux-svc', projectId: null }],
        sessions: [
          {
            ref: { rootId: 'root-wsl', sessionId: 's-wsl-2', kind: 'agent' },
            session: wslOnly,
            mirrored: false,
          },
        ],
      },
    ],
    repoIdentity: (rootId, path) => (path.endsWith('/maka') ? 'github.com/apache/maka' : null),
    computerFilter: null,
    sortMode: 'project',
    filter: 'all',
  };

  const merged = mergeMultiComputerSidebar(baseInput);
  assert.equal(merged.groups.length, 2);

  // Shared repo merges local + WSL checkouts and sorts sessions newest-first.
  const makaGroup = merged.groups[0];
  assert.equal(makaGroup.name, 'maka');
  assert.equal(makaGroup.checkouts.length, 2);
  assert.equal(makaGroup.headerComputer, null);
  assert.deepEqual(makaGroup.sessions, [
    remoteRowKey({ rootId: 'root-wsl', sessionId: 's-wsl-1' }),
    's-local',
  ]);

  // WSL-only project carries headerComputer = Ubuntu.
  const linuxGroup = merged.groups[1];
  assert.equal(linuxGroup.name, 'linux-svc');
  assert.equal(linuxGroup.remoteOnly, true);
  assert.equal(linuxGroup.headerComputer?.name, 'Ubuntu');

  // Filtering to WSL hides local-only sessions while preserving WSL projects.
  const wslFiltered = mergeMultiComputerSidebar({ ...baseInput, computerFilter: 'root-wsl' });
  assert.equal(wslFiltered.entriesByKey.has('s-local'), false);
  assert.equal(wslFiltered.groups.length, 2);
  assert.equal(wslFiltered.groups[0].headerComputer?.name, 'Ubuntu');
});

test('merging shared repo preserves parent and bubbled child adjacency', () => {
  const parent = makeSession('p1', { updatedAt: 100 });
  const child = makeSession('c1', { updatedAt: 300 });
  const remote = makeSession('r1', {
    updatedAt: 200,
    workspace: { path: '/home/dev/maka', projectId: null },
  });

  const localGroups = [
    {
      key: 'path:/code/maka',
      name: 'maka',
      path: '/code/maka',
      project: null,
      customGroup: null,
      pinned: false,
      nested: new Set(['c1']),
      sessions: ['p1', 'c1'],
    },
  ];

  const remoteRow = {
    ref: { rootId: 'root-wsl', sessionId: 'r1', kind: 'agent' },
    session: remote,
    mirrored: false,
  };

  const merged = mergeMultiComputerSidebar({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    localGroups,
    localSessionsById: new Map([
      ['p1', parent],
      ['c1', child],
    ]),
    localWorkspaceLabel: () => 'maka',
    remoteRows: [remoteRow],
    remoteProjectGroups: [
      {
        key: 'repo:github.com/apache/maka',
        name: 'maka',
        checkouts: [{ rootId: 'root-wsl', path: '/home/dev/maka', projectId: null }],
        sessions: [remoteRow],
      },
    ],
    repoIdentity: () => 'github.com/apache/maka',
    computerFilter: null,
    sortMode: 'project',
    filter: 'all',
  });

  assert.equal(merged.groups.length, 1);
  assert.deepEqual(merged.groups[0].sessions, [remoteRowKey(remoteRow.ref), 'p1', 'c1']);
  assert.ok(merged.groups[0].nested.has('c1'));
});

test('multi-computer Pinned group preserves local pinned parent and nested waiting child across sort modes', () => {
  const pinnedParent = makeSession('p-local', { pinned: true, updatedAt: 100 });
  const waitingChild = makeSession('c-wait', {
    parentSessionId: 'p-local',
    activity: 'waiting',
    updatedAt: 300,
  });
  const remotePinned = makeSession('p-remote', {
    pinned: true,
    updatedAt: 200,
    workspace: { path: '/home/dev/maka', projectId: null },
  });
  const localGroups = [
    {
      key: 'pinned',
      name: 'Pinned',
      path: null,
      project: null,
      customGroup: null,
      pinned: true,
      nested: new Set(['c-wait']),
      sessions: ['p-local', 'c-wait'],
    },
  ];
  const remoteRow = {
    ref: { rootId: 'root-wsl', sessionId: 'p-remote', kind: 'agent' },
    session: remotePinned,
    mirrored: false,
  };

  for (const sortMode of ['time', 'project', 'group']) {
    const merged = mergeMultiComputerSidebar({
      localRootId: 'root-local',
      roots: [localRoot, wslRoot],
      localGroups,
      localSessionsById: new Map([
        ['p-local', pinnedParent],
        ['c-wait', waitingChild],
      ]),
      localWorkspaceLabel: () => 'maka',
      remoteRows: [remoteRow],
      remoteProjectGroups: [],
      repoIdentity: () => null,
      computerFilter: null,
      sortMode,
      filter: 'all',
    });
    const pinnedGroup = merged.groups.find((group) => group.pinned);
    assert.ok(pinnedGroup, `expected pinned group in ${sortMode} mode`);
    assert.deepEqual(
      pinnedGroup.sessions,
      [remoteRowKey(remoteRow.ref), 'p-local', 'c-wait'],
      `expected child glued under pinned parent in ${sortMode} mode`,
    );
    assert.equal(pinnedGroup.nested.has('c-wait'), true);
  }
});

test('Web Groups sort mode preserves active Host custom groups', () => {
  const s1 = makeSession('s1', { updatedAt: 200, groupId: 'g1' });
  const s2 = makeSession('s2', { updatedAt: 100 });
  const r1 = {
    ref: { rootId: 'root-wsl', sessionId: 's1', kind: 'agent' },
    session: s1,
    mirrored: false,
  };
  const r2 = {
    ref: { rootId: 'root-wsl', sessionId: 's2', kind: 'agent' },
    session: s2,
    mirrored: false,
  };

  const merged = mergeMultiComputerSidebar({
    localRootId: null,
    activeRootId: 'root-wsl',
    roots: [wslRoot],
    localGroups: [
      {
        key: 'custom:g1',
        name: 'Infra',
        path: null,
        project: null,
        customGroup: { id: 'g1', name: 'Infra' },
        pinned: false,
        nested: new Set(),
        sessions: ['s1'],
      },
      {
        key: 'ungrouped',
        name: 'Ungrouped',
        path: null,
        project: null,
        customGroup: null,
        pinned: false,
        nested: new Set(),
        sessions: ['s2'],
      },
    ],
    localSessionsById: new Map([
      ['s1', s1],
      ['s2', s2],
    ]),
    localWorkspaceLabel: () => 'maka',
    remoteRows: [r1, r2],
    remoteProjectGroups: [],
    repoIdentity: () => null,
    computerFilter: null,
    sortMode: 'group',
    filter: 'all',
  });

  assert.equal(merged.groups.length, 2);
  assert.equal(merged.groups[0].key, 'custom:g1');
  assert.deepEqual(merged.groups[0].sessions, [remoteRowKey(r1.ref)]);
  assert.equal(merged.groups[1].key, 'ungrouped');
  assert.deepEqual(merged.groups[1].sessions, [remoteRowKey(r2.ref)]);
});

test('isAnyBakaSelected, hasAnyBakaUnread, and resolveMultiComputerTargetRoot cover local and remote Bakas', () => {
  const remoteOnline = { ...remoteRoot, connected: true, mirrored: false, state: 'direct' };
  const bakaStates = new Map([
    ['root-wsl', { sessionId: 'baka-wsl', unread: false, workers: [] }],
    ['root-remote', { sessionId: 'baka-rem', unread: true, workers: [] }],
  ]);

  assert.equal(
    isAnyBakaSelected({
      automationsActive: false,
      localRootId: 'root-local',
      localBakaSessionId: 'baka-local',
      localSelectedId: null,
      selectedRef: { rootId: 'root-remote', sessionId: 'baka-rem', kind: 'agent' },
      bakaStates,
    }),
    true,
  );
  assert.equal(
    isAnyBakaSelected({
      automationsActive: true,
      localRootId: 'root-local',
      localBakaSessionId: 'baka-local',
      localSelectedId: null,
      selectedRef: { rootId: 'root-remote', sessionId: 'baka-rem', kind: 'agent' },
      bakaStates,
    }),
    false,
  );

  assert.equal(
    hasAnyBakaUnread({
      localRootId: 'root-local',
      localBakaUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      bakaStates,
      computerFilter: null,
    }),
    true,
  );
  assert.equal(
    hasAnyBakaUnread({
      localRootId: 'root-local',
      localBakaUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      bakaStates,
      computerFilter: null,
      excludeRootId: 'root-local',
    }),
    true,
  );
  assert.equal(
    hasAnyBakaUnread({
      localRootId: 'root-local',
      localBakaUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      bakaStates,
      computerFilter: null,
      excludeRootId: 'root-remote',
    }),
    false,
  );
  assert.equal(
    hasAnyBakaUnread({
      localRootId: 'root-local',
      localBakaUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      bakaStates,
      computerFilter: 'root-wsl',
    }),
    false,
  );
  // Offline remote root unread does not light up while disconnected.
  assert.equal(
    hasAnyBakaUnread({
      localRootId: 'root-local',
      localBakaUnread: false,
      roots: [localRoot, wslRoot, remoteRoot],
      bakaStates,
      computerFilter: null,
    }),
    false,
  );

  // Target selection: computerFilter -> active connected root -> localRoot -> first connected.
  assert.equal(
    resolveMultiComputerTargetRoot({
      computerFilter: 'root-wsl',
      activeRootId: 'root-local',
      localRootId: 'root-local',
      roots: [localRoot, wslRoot, remoteOnline],
    }),
    'root-wsl',
  );
  assert.equal(
    resolveMultiComputerTargetRoot({
      computerFilter: null,
      activeRootId: 'root-remote',
      localRootId: 'root-local',
      roots: [localRoot, wslRoot, remoteRoot],
    }),
    'root-local',
  );
});

test('mentions keep current sessions first and preserve peer identity across insertion and detach', () => {
  const local = { kind: 'agent', id: 'same', title: 'Build' };
  const rootId = 'a'.repeat(64);
  const peer = { ...local, rootId, rootName: 'Studio' };
  const other = { ...peer, rootId: 'b'.repeat(64), rootName: 'Laptop' };
  const baka = { ...peer, isBaka: true, id: 'baka', title: 'Baka' };
  assert.deepEqual(sessionMentionGroups([baka, local, other, peer]), [
    [local],
    [baka, peer],
    [other],
  ]);
  const remote = sessionInvocation(peer);
  assert.equal(remote, `[@Build (Studio)](maka://root/${rootId}/session/same)`);
  assert.equal(stripSessionReference(`${sessionInvocation(local)} ${remote}`, local.id), remote);
});

test('peer mentions match literal Host title substrings but ignore case for computer names', () => {
  const page = [
    makeSession('upper', { title: 'Twin Ready' }),
    makeSession('lower', { title: 'twin Ready' }),
    makeSession('baka', { title: 'Twin Baka' }),
  ];
  const matches = (query) =>
    peerSessionMentions(page, remoteRoot, query, 'baka').map((session) => session.id);

  assert.deepEqual(matches('Twin'), ['upper']);
  assert.deepEqual(matches('in R'), ['upper', 'lower']);
  assert.deepEqual(matches('TwIn'), []);
  assert.deepEqual(matches(' Twin'), []);
  assert.deepEqual(matches('studio'), ['upper', 'lower']);
  assert.deepEqual(matches(''), ['upper', 'lower']);
});

test('peer mentions search the loaded window before limiting results, keeping fresh titles and scoped IDs', () => {
  const head = Array.from({ length: 32 }, (_, i) => makeSession(String(i)));
  head[1].title = 'Alpha New';
  const older = makeSession('32', { title: 'Alpha Shared' });
  const mounted = new Map([
    ['0', makeSession('0', { title: 'Alpha stale' })],
    ['1', head[1]],
    [older.id, older],
    ['97', makeSession('97', { title: 'Alpha Deep' })],
  ]);
  const matches = peerSessionMentions(head, remoteRoot, 'Alpha', undefined, mounted.values());
  assert.deepEqual(
    matches.map((session) => [session.id, session.rootId, session.title]),
    [
      ['1', remoteRoot.rootId, 'Alpha New'],
      ['32', remoteRoot.rootId, 'Alpha Shared'],
      ['97', remoteRoot.rootId, 'Alpha Deep'],
    ],
  );
});

test('peer mentions include grouped-only sessions once without filling the limit with duplicates', () => {
  const first = makeSession('first');
  const visible = Array.from({ length: 6 }, (_, i) => makeSession('visible-' + i));
  const grouped = makeSession('past-64');
  const matches = peerSessionMentions([first], remoteRoot, 'Session', undefined, [
    ...visible,
    first,
    ...visible,
    grouped,
  ]);
  assert.deepEqual(
    matches.map((s) => s.id),
    [first, ...visible, grouped].map((s) => s.id),
  );
});

test('cross-computer Baka @ mentions qualify computer name, match computer names, and interleave peer conversations', () => {
  assert.equal(
    sessionInvocation({
      id: 'baka-win',
      kind: 'agent',
      title: 'Maka Baka',
      rootId: 'root-win',
      rootName: 'Windows PC',
      isBaka: true,
    }),
    '[@Maka Baka (Windows PC)](maka://root/root-win/session/baka-win)',
  );
  assert.equal(
    sessionInvocation({
      id: 'baka-local',
      kind: 'agent',
      title: 'Maka Baka',
      isBaka: true,
    }),
    '[@Maka Baka](maka://session/baka-local)',
  );

  assert.equal(matchesBakaMentionQuery('', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('baka', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('makabaka', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('windows', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('windowspc', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('baka', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('baka windows', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('maka baka windows', 'Windows PC'), true);
  assert.equal(matchesBakaMentionQuery('ubuntu', 'Windows PC'), false);

  const interleaved = interleavePeerGroups([['l1', 'l2', 'l3', 'l4'], ['w1', 'w2'], ['r1']], 5);
  assert.deepEqual(interleaved, ['l1', 'w1', 'r1', 'l2', 'w2']);
});

test('multi-computer mark-read collects remote sessions, remote Bakas, pinned project rows, and honors computerFilter', () => {
  const remoteOnline = { ...remoteRoot, connected: true, mirrored: false, state: 'direct' };
  const bakaStates = new Map([
    ['root-wsl', { sessionId: 'baka-wsl', unread: false, unreadThrough: null, workers: [] }],
    [
      'root-remote',
      {
        sessionId: 'baka-remote',
        unread: true,
        unreadThrough: 9,
        hasUnreadSessionRow: true,
        workers: [],
      },
    ],
  ]);
  const row = (rootId, id, overrides = {}) => ({
    ref: { rootId, sessionId: id, kind: 'agent' },
    session: makeSession(id, { hasUnread: true, tailMessageId: `m-${id}`, ...overrides }),
  });
  const wslUnread = row('root-wsl', 'wsl-1', {
    workspace: { path: '/home/me/maka', projectId: 'p-wsl' },
  });
  const wslPinned = row('root-wsl', 'wsl-pin', {
    pinned: true,
    workspace: { path: '/home/me/maka', projectId: 'p-wsl' },
  });
  const wslWorker = row('root-wsl', 'wsl-worker', { parentSessionId: 'baka-wsl' });
  const offlineRow = row('root-offline', 'off-1');
  const emptyLocal = { sessions: [], baka: null, count: 0 };

  const all = collectMultiComputerUnreadTargets({
    localRootId: 'root-local',
    localUnread: emptyLocal,
    roots: [localRoot, wslRoot, remoteOnline, { ...remoteRoot, rootId: 'root-offline' }],
    remoteUnreadRows: [wslUnread, wslWorker, offlineRow],
    bakaStates,
    computerFilter: null,
  });
  assert.equal(all.hasAny, true);
  assert.deepEqual(all.remoteTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-1' },
    {
      kind: 'baka',
      rootId: 'root-remote',
      sessionId: 'baka-remote',
      through: 9,
      markSessionRead: true,
    },
  ]);

  const wslOnly = collectMultiComputerUnreadTargets({
    localRootId: 'root-local',
    localUnread: {
      sessions: [makeSession('l-1', { hasUnread: true, tailMessageId: 'm-l' })],
      baka: { sessionId: 'b-l', through: 2 },
      count: 2,
    },
    roots: [localRoot, wslRoot, remoteOnline],
    remoteUnreadRows: [wslUnread],
    bakaStates,
    computerFilter: 'root-wsl',
  });
  assert.equal(wslOnly.includeLocal, false);
  assert.deepEqual(wslOnly.remoteTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-1' },
  ]);

  const projectTargets = collectRemoteProjectUnreadTargets({
    group: {
      sessions: [remoteRowKey(wslUnread.ref)],
      checkouts: [{ rootId: 'root-wsl', path: '/home/me/maka', projectId: 'p-wsl' }],
    },
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    remoteRows: [wslUnread, wslPinned, wslWorker],
    bakaStates,
  });
  assert.deepEqual(projectTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-1' },
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-pin' },
  ]);
});

test('countBakaOpenChoices sums local count with connected remote open choices and waiting workers', () => {
  const roots = [localRoot, wslRoot, remoteRoot];
  const bakaStates = new Map([
    [
      'root-wsl',
      {
        sessionId: 'baka-wsl',
        unread: false,
        openChoiceCount: 2,
        workers: [
          makeSession('w-wait', { activity: 'waiting' }),
          makeSession('w-run', { activity: 'working' }),
          makeSession('w-arch', { activity: 'waiting', archived: true }),
        ],
      },
    ],
    ['root-remote', { sessionId: 'baka-off', unread: false, openChoiceCount: 5, workers: [] }],
  ]);
  assert.equal(
    countBakaOpenChoices({
      localRootId: 'root-local',
      localOpenChoiceCount: 1,
      roots,
      bakaStates,
      computerFilter: null,
    }),
    4,
  );
  assert.equal(
    countBakaOpenChoices({
      localRootId: 'root-local',
      localOpenChoiceCount: 1,
      roots,
      bakaStates,
      computerFilter: 'root-wsl',
    }),
    3,
  );
  assert.equal(
    countBakaOpenChoices({
      localRootId: null,
      localOpenChoiceCount: 2,
      roots,
      bakaStates,
      computerFilter: null,
    }),
    3,
  );
});

test('mergeMultiComputerSidebar preserves literal backslashes on POSIX remote paths and handles Windows remote paths', () => {
  const posixBackslash = makeSession('s-posix-bs', {
    updatedAt: 2000,
    workspace: { path: '/home/alice/reports\\draft', projectId: null },
  });
  const winDrive = makeSession('s-win-drive', {
    updatedAt: 1900,
    workspace: { path: 'C:\\Users\\Alice\\repo\\', projectId: null },
  });
  const winUnc = makeSession('s-win-unc', {
    updatedAt: 1800,
    workspace: { path: '\\\\server\\share\\team-app', projectId: null },
  });

  const merged = mergeMultiComputerSidebar({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot, remoteRoot],
    localGroups: [],
    localSessionsById: new Map(),
    localWorkspaceLabel: (ws) => ws.path,
    remoteRows: [
      {
        ref: { rootId: 'root-wsl', sessionId: 's-posix-bs', kind: 'agent' },
        session: posixBackslash,
        mirrored: false,
      },
      {
        ref: { rootId: 'root-remote', sessionId: 's-win-drive', kind: 'agent' },
        session: winDrive,
        mirrored: true,
      },
      {
        ref: { rootId: 'root-remote', sessionId: 's-win-unc', kind: 'agent' },
        session: winUnc,
        mirrored: true,
      },
    ],
    remoteProjectGroups: [],
    repoIdentity: () => null,
    computerFilter: null,
    sortMode: 'recent',
    filter: 'all',
  });

  assert.equal(
    merged.entriesByKey.get(remoteRowKey({ rootId: 'root-wsl', sessionId: 's-posix-bs' }))
      ?.projectLabel,
    'reports\\draft',
  );
  assert.equal(
    merged.entriesByKey.get(remoteRowKey({ rootId: 'root-remote', sessionId: 's-win-drive' }))
      ?.projectLabel,
    'repo',
  );
  assert.equal(
    merged.entriesByKey.get(remoteRowKey({ rootId: 'root-remote', sessionId: 's-win-unc' }))
      ?.projectLabel,
    'team-app',
  );
});

test('mergeMultiComputerSidebar single-computer remote group view renders remote groups including empty, pinned, and ungrouped', () => {
  const winGroups = [
    { id: 'win-g1', name: 'Ops', createdAt: 100, updatedAt: 100 },
    { id: 'win-g2', name: 'Ops', createdAt: 200, updatedAt: 200 },
    { id: 'win-empty', name: 'Backlog', createdAt: 300, updatedAt: 300 },
  ];
  const sPinned = makeSession('w-pinned', { pinned: true, groupId: 'win-g1', updatedAt: 5000 });
  const sInG1 = makeSession('w-1', { groupId: 'win-g1', updatedAt: 4000 });
  const sInG2 = makeSession('w-2', { groupId: 'win-g2', updatedAt: 3500 });
  const sFree = makeSession('w-free', { groupId: null, updatedAt: 3000 });

  const merged = mergeMultiComputerSidebar({
    localRootId: 'root-local',
    roots: [localRoot, remoteRoot],
    localGroups: [
      {
        key: 'custom:local-g1',
        name: 'LocalOnly',
        path: null,
        project: null,
        customGroup: { id: 'local-g1', name: 'LocalOnly', createdAt: 1, updatedAt: 1 },
        pinned: false,
        nested: new Set(),
        sessions: ['l-1'],
      },
    ],
    localCustomGroups: [{ id: 'local-g1', name: 'LocalOnly', createdAt: 1, updatedAt: 1 }],
    localSessionsById: new Map([['l-1', makeSession('l-1', { groupId: 'local-g1' })]]),
    localWorkspaceLabel: () => 'local',
    remoteRows: [
      { ref: { rootId: 'root-remote', sessionId: 'w-pinned', kind: 'agent' }, session: sPinned },
      { ref: { rootId: 'root-remote', sessionId: 'w-1', kind: 'agent' }, session: sInG1 },
      { ref: { rootId: 'root-remote', sessionId: 'w-2', kind: 'agent' }, session: sInG2 },
      { ref: { rootId: 'root-remote', sessionId: 'w-free', kind: 'agent' }, session: sFree },
    ],
    remoteSessionGroups: new Map([['root-remote', winGroups]]),
    remoteProjectGroups: [],
    repoIdentity: () => null,
    computerFilter: 'root-remote',
    sortMode: 'group',
    filter: 'all',
  });

  assert.deepEqual(
    merged.groups.map((g) => ({ key: g.key, name: g.name, sessions: g.sessions })),
    [
      {
        key: 'pinned',
        name: 'Pinned',
        sessions: [remoteRowKey({ rootId: 'root-remote', sessionId: 'w-pinned' })],
      },
      {
        key: 'custom:root-remote:win-g1',
        name: 'Ops',
        sessions: [remoteRowKey({ rootId: 'root-remote', sessionId: 'w-1' })],
      },
      {
        key: 'custom:root-remote:win-g2',
        name: 'Ops',
        sessions: [remoteRowKey({ rootId: 'root-remote', sessionId: 'w-2' })],
      },
      { key: 'custom:root-remote:win-empty', name: 'Backlog', sessions: [] },
      {
        key: 'ungrouped',
        name: 'Ungrouped',
        sessions: [remoteRowKey({ rootId: 'root-remote', sessionId: 'w-free' })],
      },
    ],
  );
  assert.deepEqual(merged.groups[1].logicalGroup?.backing, [
    { rootId: 'root-remote', groupId: 'win-g1', name: 'Ops' },
  ]);
});

test('mergeMultiComputerSidebar All-computers group mode merges case-insensitive names, preserves bubbles, keeps remote-only empty groups, and routes mirrored rows to ungrouped', () => {
  const localWork = { id: 'g-mac', name: 'Work', createdAt: 10, updatedAt: 10 };
  const winWork = { id: 'g-win', name: '  work ', createdAt: 20, updatedAt: 20 };
  const winOnlyEmpty = { id: 'g-win-empty', name: 'Windows Only', createdAt: 30, updatedAt: 30 };

  const macParent = makeSession('mac-p', { groupId: 'g-mac', updatedAt: 2000 });
  const macChild = makeSession('mac-c', { parentSessionId: 'mac-p', updatedAt: 1000 });
  const winNewer = makeSession('win-1', { groupId: 'g-win', updatedAt: 3000 });
  const mirroredSession = makeSession('off-1', { updatedAt: 2500 });

  const merged = mergeMultiComputerSidebar({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot, remoteRoot],
    localGroups: [
      {
        key: 'custom:g-mac',
        name: 'Work',
        path: null,
        project: null,
        customGroup: localWork,
        pinned: false,
        nested: new Set(['mac-c']),
        sessions: ['mac-p', 'mac-c'],
      },
    ],
    localCustomGroups: [localWork],
    localSessionsById: new Map([
      ['mac-p', macParent],
      ['mac-c', macChild],
    ]),
    localWorkspaceLabel: () => 'maka',
    remoteRows: [
      { ref: { rootId: 'root-wsl', sessionId: 'win-1', kind: 'agent' }, session: winNewer },
      {
        ref: { rootId: 'root-remote', sessionId: 'off-1', kind: 'agent' },
        session: mirroredSession,
        mirrored: true,
      },
    ],
    remoteSessionGroups: new Map([['root-wsl', [winWork, winOnlyEmpty]]]),
    remoteProjectGroups: [],
    repoIdentity: () => null,
    computerFilter: null,
    sortMode: 'group',
    filter: 'all',
  });

  const winKey = remoteRowKey({ rootId: 'root-wsl', sessionId: 'win-1' });
  const offKey = remoteRowKey({ rootId: 'root-remote', sessionId: 'off-1' });

  assert.deepEqual(
    merged.groups.map((g) => ({ key: g.key, name: g.name, sessions: g.sessions })),
    [
      { key: 'custom:g-mac', name: 'Work', sessions: [winKey, 'mac-p', 'mac-c'] },
      { key: 'custom:logical:windows only', name: 'Windows Only', sessions: [] },
      { key: 'ungrouped', name: 'Ungrouped', sessions: [offKey] },
    ],
  );
  assert.equal(merged.groups[0].nested.has('mac-c'), true);
  assert.deepEqual(merged.groups[0].logicalGroup?.backing, [
    { rootId: 'root-local', groupId: 'g-mac', name: 'Work' },
    { rootId: 'root-wsl', groupId: 'g-win', name: '  work ' },
  ]);
  assert.equal(merged.groups[1].remoteOnly, true);
});

test('mergeMultiComputerSidebar keeps remote-only empty custom group when there are zero remote rows and surfaces empty ungrouped drop target when dragging', () => {
  const winEmpty = { id: 'g-win', name: 'Remote Bucket', createdAt: 10, updatedAt: 10 };
  const merged = mergeMultiComputerSidebar({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    localGroups: [],
    localCustomGroups: [],
    localSessionsById: new Map(),
    localWorkspaceLabel: () => 'maka',
    remoteRows: [],
    remoteSessionGroups: new Map([['root-wsl', [winEmpty]]]),
    remoteProjectGroups: [],
    repoIdentity: () => null,
    computerFilter: null,
    sortMode: 'group',
    filter: 'all',
    showEmptyUngrouped: true,
  });

  assert.deepEqual(
    merged.groups.map((g) => g.key),
    ['custom:logical:remote bucket', 'ungrouped'],
  );
});

test('buildLogicalSessionGroups merges across hosts in All mode and isolates host in single-computer mode', () => {
  const local = [{ id: 'lg1', name: 'Work', createdAt: 1, updatedAt: 1 }];
  const remote = new Map([
    [
      'root-wsl',
      [
        { id: 'rg1', name: 'WORK', createdAt: 2, updatedAt: 2 },
        { id: 'rg2', name: 'Linux', createdAt: 3, updatedAt: 3 },
      ],
    ],
  ]);

  const all = buildLogicalSessionGroups({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    localGroups: local,
    remoteSessionGroups: remote,
    computerFilter: null,
  });
  assert.deepEqual(
    all.map((g) => ({ key: g.key, name: g.name, roots: g.backing.map((b) => b.rootId) })),
    [
      { key: 'name:work', name: 'Work', roots: ['root-local', 'root-wsl'] },
      { key: 'name:linux', name: 'Linux', roots: ['root-wsl'] },
    ],
  );

  const singleRemote = buildLogicalSessionGroups({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot],
    localGroups: local,
    remoteSessionGroups: remote,
    computerFilter: 'root-wsl',
  });
  assert.deepEqual(
    singleRemote.map((g) => ({ key: g.key, name: g.name })),
    [
      { key: 'root:root-wsl:rg1', name: 'WORK' },
      { key: 'root:root-wsl:rg2', name: 'Linux' },
    ],
  );
});

test('collectLogicalGroupUnreadTargets collects pinned and unpinned unread sessions across local duplicate backings and connected remote hosts', () => {
  const logicalGroup = {
    key: 'name:work',
    name: 'Work',
    backing: [
      { rootId: 'root-local', groupId: 'mac-g1', name: 'Work' },
      { rootId: 'root-local', groupId: 'mac-g2', name: 'work' },
      { rootId: 'root-wsl', groupId: 'win-g1', name: 'Work' },
      { rootId: 'root-remote', groupId: 'off-g1', name: 'Work' },
    ],
    primary: { rootId: 'root-local', groupId: 'mac-g1', name: 'Work' },
  };
  const localPinned = makeSession('l-pin', {
    pinned: true,
    groupId: 'mac-g1',
    hasUnread: true,
    tailMessageId: 'm1',
  });
  const localDupGroup = makeSession('l-dup', {
    groupId: 'mac-g2',
    hasUnread: true,
    tailMessageId: 'm2',
  });
  const localArchived = makeSession('l-arch', {
    groupId: 'mac-g1',
    archived: true,
    hasUnread: true,
    tailMessageId: 'm3',
  });
  const remotePinned = makeSession('w-pin', {
    pinned: true,
    groupId: 'win-g1',
    hasUnread: true,
    tailMessageId: 'm4',
  });
  const remoteRegular = makeSession('w-reg', {
    groupId: 'win-g1',
    hasUnread: true,
    tailMessageId: 'm5',
  });
  const offlineRemote = makeSession('o-1', {
    groupId: 'off-g1',
    hasUnread: true,
    tailMessageId: 'm6',
  });

  const result = collectLogicalGroupUnreadTargets({
    logicalGroup,
    localRootId: 'root-local',
    localCandidates: [localPinned, localDupGroup, localPinned, localArchived],
    remoteCandidates: [
      { ref: { rootId: 'root-wsl', sessionId: 'w-pin', kind: 'agent' }, session: remotePinned },
      { ref: { rootId: 'root-wsl', sessionId: 'w-reg', kind: 'agent' }, session: remoteRegular },
      { ref: { rootId: 'root-wsl', sessionId: 'w-reg', kind: 'agent' }, session: remoteRegular },
      { ref: { rootId: 'root-remote', sessionId: 'o-1', kind: 'agent' }, session: offlineRemote },
    ],
    isRootConnected: (id) => id === 'root-local' || id === 'root-wsl',
  });

  assert.deepEqual(
    result.localSessions.map((s) => s.id),
    ['l-pin', 'l-dup'],
  );
  assert.deepEqual(result.remoteTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'w-pin' },
    { kind: 'session', rootId: 'root-wsl', sessionId: 'w-reg' },
  ]);
});

test('sidebar search follows the filtered computer without requiring its conversation to mount', () => {
  const remote = { ...remoteRoot, connected: true, state: 'direct' };
  const input = {
    roots: [localRoot, remote, wslRoot],
    activeRootId: localRoot.rootId,
    localRootId: localRoot.rootId,
    computerFilter: null,
  };
  assert.deepEqual(resolveSidebarSearch(input, true), { kind: 'session' });
  for (const { rootId } of [remote, wslRoot]) {
    const shell = { kind: 'shell', rootId };
    assert.deepEqual(resolveSidebarSearch({ ...input, computerFilter: rootId }, true), shell);
    const empty = { ...input, activeRootId: rootId };
    assert.deepEqual(resolveSidebarSearch(empty, false), shell);
    assert.deepEqual(resolveSidebarSearch({ ...empty, computerFilter: localRoot.rootId }, false), {
      kind: 'shell',
      rootId: localRoot.rootId,
    });
  }
});

test('an offline root uses its mirror or a live agent, never a deferred session search', () => {
  const offline = { ...remoteRoot, mirrored: false };
  const input = {
    roots: [localRoot, offline],
    activeRootId: offline.rootId,
    localRootId: localRoot.rootId,
    computerFilter: null,
  };
  assert.deepEqual(resolveSidebarSearch(input, false), { kind: 'shell', rootId: localRoot.rootId });
  assert.deepEqual(resolveSidebarSearch({ ...input, roots: [localRoot, remoteRoot] }, false), {
    kind: 'mirror',
  });
  const web = { ...input, localRootId: null, roots: [offline] };
  assert.deepEqual(resolveSidebarSearch(web, false), { kind: 'unavailable' });
  assert.deepEqual(
    resolveSidebarSearch(
      {
        ...web,
        roots: [
          offline,
          { ...remoteRoot, rootId: 'settings', connected: true, endpoints: ['settings'] },
          wslRoot,
        ],
      },
      false,
    ),
    { kind: 'shell', rootId: wslRoot.rootId },
  );
});

test('recall keeps identical session ids on different computers distinct and opens the exact passage', () => {
  const session = makeSession('shared-id');
  const position = { kind: 'live', sequence: 41, fact: 'user', itemIndex: 2 };
  const hit = {
    kind: 'passage',
    passage: { session, anchorMessageId: 'message', anchorPosition: position, through: 52 },
  };
  for (const { rootId } of [localRoot, remoteRoot]) {
    const ref = { rootId, sessionId: 'shared-id', kind: 'agent' };
    assert.deepEqual(recallDestination(rootId, hit), {
      ref,
      anchor: { messageId: 'message', position, through: 52 },
    });
    assert.deepEqual(recallDestination(rootId, { kind: 'title', session }), { ref });
  }
});

test('resolveNewConversationRoute keeps top button and Cmd+N consistent across single, multi, filtered, and web', () => {
  const connectedRemote = { ...remoteRoot, connected: true };
  // Single connected local root routes directly to the local surface draft.
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: localRoot.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot],
    }),
    { kind: 'surface' },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: localRoot.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'surface' },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: connectedRemote.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'on-root', rootId: connectedRemote.rootId },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: 'root-offline',
      localRootId: localRoot.rootId,
      roots: [localRoot, { rootId: 'root-offline', connected: false, endpoints: ['agent'] }],
    }),
    { kind: 'on-root', rootId: localRoot.rootId },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: connectedRemote.rootId,
      activeRootId: localRoot.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'on-root', rootId: connectedRemote.rootId },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: connectedRemote.rootId,
      activeRootId: connectedRemote.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'on-root', rootId: connectedRemote.rootId },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: localRoot.rootId,
      activeRootId: connectedRemote.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'on-root', rootId: localRoot.rootId },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: localRoot.rootId,
      activeRootId: localRoot.rootId,
      localRootId: localRoot.rootId,
      roots: [localRoot, connectedRemote],
    }),
    { kind: 'surface' },
  );
  assert.deepEqual(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: connectedRemote.rootId,
      localRootId: null,
      roots: [connectedRemote],
      isWeb: true,
    }),
    { kind: 'on-root', rootId: connectedRemote.rootId },
  );
  assert.equal(
    resolveNewConversationRoute({
      computerFilter: null,
      activeRootId: null,
      localRootId: null,
      roots: [],
      isWeb: true,
    }),
    null,
  );
});
