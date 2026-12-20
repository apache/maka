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
  buildSessionSubtitle,
  collectMultiComputerBotWorkers,
  countBotOpenChoices,
  collectMultiComputerUnreadTargets,
  collectRemoteProjectUnreadTargets,
  hasAnyBotUnread,
  isAnyBotSelected,
  mergeMultiComputerSidebar,
  projectHeaderComputer,
  remoteRowKey,
  resolveMultiComputerTargetRoot,
} from '../app/sidebarMultiComputer.ts';
import {
  interleavePeerGroups,
  matchesBotMentionQuery,
  sessionInvocation,
} from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';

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

test('collectMultiComputerBotWorkers aggregates local and remote active workers, prioritizes waiting, and respects computerFilter', () => {
  const remoteOnline = { ...remoteRoot, connected: true, mirrored: false, state: 'direct' };
  const localRunning = makeSession('w-local', { activity: 'working', updatedAt: 200 });
  const localIdle = makeSession('w-local-idle', { activity: 'idle', updatedAt: 500 });
  const wslWaiting = makeSession('w-wsl', { activity: 'waiting', updatedAt: 100 });
  const remoteRunning = makeSession('w-rem', { activity: 'working', updatedAt: 300 });
  const remoteSelectedIdle = makeSession('w-rem-sel', { activity: 'idle', updatedAt: 50 });

  const botStates = new Map([
    ['root-wsl', { sessionId: 'bot-wsl', unread: false, workers: [wslWaiting] }],
    [
      'root-remote',
      { sessionId: 'bot-rem', unread: true, workers: [remoteRunning, remoteSelectedIdle] },
    ],
  ]);

  const all = collectMultiComputerBotWorkers({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot, remoteOnline],
    localWorkers: [localRunning, localIdle],
    botStates,
    selectedRef: { rootId: 'root-remote', sessionId: 'w-rem-sel', kind: 'agent' },
    localSelectedId: null,
    computerFilter: null,
  });

  // Waiting first, then running by updatedAt desc; 4 eligible -> 3 visible + 1 overflow.
  assert.equal(all.overflowCount, 1);
  assert.deepEqual(
    all.visible.map((w) => [w.sessionId, w.computerLabel, w.activity]),
    [
      ['w-wsl', 'Ubuntu', 'waiting'],
      ['w-rem', 'Mac Studio', 'working'],
      ['w-local', null, 'working'],
    ],
  );

  // Filtering to Mac Studio hides local and WSL workers, keeping selected idle worker visible.
  const filtered = collectMultiComputerBotWorkers({
    localRootId: 'root-local',
    roots: [localRoot, wslRoot, remoteOnline],
    localWorkers: [localRunning, localIdle],
    botStates,
    selectedRef: { rootId: 'root-remote', sessionId: 'w-rem-sel', kind: 'agent' },
    localSelectedId: null,
    computerFilter: 'root-remote',
  });
  assert.equal(filtered.overflowCount, 0);
  assert.deepEqual(
    filtered.visible.map((w) => w.sessionId),
    ['w-rem', 'w-rem-sel'],
  );
});

test('isAnyBotSelected, hasAnyBotUnread, and resolveMultiComputerTargetRoot cover local and remote Bots', () => {
  const remoteOnline = { ...remoteRoot, connected: true, mirrored: false, state: 'direct' };
  const botStates = new Map([
    ['root-wsl', { sessionId: 'bot-wsl', unread: false, workers: [] }],
    ['root-remote', { sessionId: 'bot-rem', unread: true, workers: [] }],
  ]);

  assert.equal(
    isAnyBotSelected({
      automationsActive: false,
      localRootId: 'root-local',
      localBotSessionId: 'bot-local',
      localSelectedId: null,
      selectedRef: { rootId: 'root-remote', sessionId: 'bot-rem', kind: 'agent' },
      botStates,
    }),
    true,
  );
  assert.equal(
    isAnyBotSelected({
      automationsActive: true,
      localRootId: 'root-local',
      localBotSessionId: 'bot-local',
      localSelectedId: null,
      selectedRef: { rootId: 'root-remote', sessionId: 'bot-rem', kind: 'agent' },
      botStates,
    }),
    false,
  );

  assert.equal(
    hasAnyBotUnread({
      localRootId: 'root-local',
      localBotUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      botStates,
      computerFilter: null,
    }),
    true,
  );
  assert.equal(
    hasAnyBotUnread({
      localRootId: 'root-local',
      localBotUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      botStates,
      computerFilter: null,
      excludeRootId: 'root-local',
    }),
    true,
  );
  assert.equal(
    hasAnyBotUnread({
      localRootId: 'root-local',
      localBotUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      botStates,
      computerFilter: null,
      excludeRootId: 'root-remote',
    }),
    false,
  );
  assert.equal(
    hasAnyBotUnread({
      localRootId: 'root-local',
      localBotUnread: false,
      roots: [localRoot, wslRoot, remoteOnline],
      botStates,
      computerFilter: 'root-wsl',
    }),
    false,
  );
  // Offline remote root unread does not light up while disconnected.
  assert.equal(
    hasAnyBotUnread({
      localRootId: 'root-local',
      localBotUnread: false,
      roots: [localRoot, wslRoot, remoteRoot],
      botStates,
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

test('cross-computer Bot @ mentions qualify computer name, match computer names, and interleave peer conversations', () => {
  assert.equal(
    sessionInvocation({
      id: 'bot-win',
      kind: 'agent',
      title: 'Maka Bot',
      rootId: 'root-win',
      rootName: 'Windows PC',
      isBot: true,
    }),
    '[@Maka Bot (Windows PC)](maka://root/root-win/session/bot-win)',
  );
  assert.equal(
    sessionInvocation({
      id: 'bot-local',
      kind: 'agent',
      title: 'Maka Bot',
      isBot: true,
    }),
    '[@Maka Bot](maka://session/bot-local)',
  );

  assert.equal(matchesBotMentionQuery('', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('bot', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('makabot', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('windows', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('windowspc', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('baka', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('baka windows', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('maka bot windows', 'Windows PC'), true);
  assert.equal(matchesBotMentionQuery('ubuntu', 'Windows PC'), false);

  const interleaved = interleavePeerGroups([['l1', 'l2', 'l3', 'l4'], ['w1', 'w2'], ['r1']], 5);
  assert.deepEqual(interleaved, ['l1', 'w1', 'r1', 'l2', 'w2']);
});

test('multi-computer mark-read collects remote sessions, remote Bots, pinned project rows, and honors computerFilter', () => {
  const remoteOnline = { ...remoteRoot, connected: true, mirrored: false, state: 'direct' };
  const botStates = new Map([
    ['root-wsl', { sessionId: 'bot-wsl', unread: false, unreadThrough: null, workers: [] }],
    [
      'root-remote',
      {
        sessionId: 'bot-remote',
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
  const wslWorker = row('root-wsl', 'wsl-worker', { parentSessionId: 'bot-wsl' });
  const offlineRow = row('root-offline', 'off-1');
  const emptyLocal = { sessions: [], bot: null, count: 0 };

  const all = collectMultiComputerUnreadTargets({
    localRootId: 'root-local',
    localUnread: emptyLocal,
    roots: [localRoot, wslRoot, remoteOnline, { ...remoteRoot, rootId: 'root-offline' }],
    remoteUnreadRows: [wslUnread, wslWorker, offlineRow],
    botStates,
    computerFilter: null,
  });
  assert.equal(all.hasAny, true);
  assert.deepEqual(all.remoteTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-1' },
    {
      kind: 'bot',
      rootId: 'root-remote',
      sessionId: 'bot-remote',
      through: 9,
      markSessionRead: true,
    },
  ]);

  const wslOnly = collectMultiComputerUnreadTargets({
    localRootId: 'root-local',
    localUnread: {
      sessions: [makeSession('l-1', { hasUnread: true, tailMessageId: 'm-l' })],
      bot: { sessionId: 'b-l', through: 2 },
      count: 2,
    },
    roots: [localRoot, wslRoot, remoteOnline],
    remoteUnreadRows: [wslUnread],
    botStates,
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
    botStates,
  });
  assert.deepEqual(projectTargets, [
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-1' },
    { kind: 'session', rootId: 'root-wsl', sessionId: 'wsl-pin' },
  ]);
});

test('countBotOpenChoices sums local count with connected remote open choices and waiting workers', () => {
  const roots = [localRoot, wslRoot, remoteRoot];
  const botStates = new Map([
    [
      'root-wsl',
      {
        sessionId: 'bot-wsl',
        unread: false,
        openChoiceCount: 2,
        workers: [
          makeSession('w-wait', { activity: 'waiting' }),
          makeSession('w-run', { activity: 'working' }),
          makeSession('w-arch', { activity: 'waiting', archived: true }),
        ],
      },
    ],
    ['root-remote', { sessionId: 'bot-off', unread: false, openChoiceCount: 5, workers: [] }],
  ]);
  assert.equal(
    countBotOpenChoices({
      localRootId: 'root-local',
      localOpenChoiceCount: 1,
      roots,
      botStates,
      computerFilter: null,
    }),
    4,
  );
  assert.equal(
    countBotOpenChoices({
      localRootId: 'root-local',
      localOpenChoiceCount: 1,
      roots,
      botStates,
      computerFilter: 'root-wsl',
    }),
    3,
  );
  assert.equal(
    countBotOpenChoices({
      localRootId: null,
      localOpenChoiceCount: 2,
      roots,
      botStates,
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
