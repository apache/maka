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
  createPendingDraftStash,
  hasPendingDraftEdits,
  resolveNewConversationStart,
  resolvePendingWorkspaceTransition,
  sameDraftWorkspace,
} from '../../../../plugins/agent/conversations/ui/draftPermissions.ts';
import { routeRootCreation, tryRouteRootCreation } from '../app/desktopMenuCore.ts';

const projA = { kind: 'project', projectId: 'p_a', path: '/work/proj-a' };
const projB = { kind: 'project', projectId: 'p_b', path: '/work/proj-b' };
const dirA = { kind: 'directory', path: '/work/proj-a' };

test('explicit project selection from an open session updates workspace and clears project-scoped role', () => {
  assert.deepEqual(
    resolvePendingWorkspaceTransition({
      currentWorkspace: projA,
      nextWorkspace: projB,
      fromDraftScreen: false,
      hasEdits: true,
      currentRoleScope: 'project',
    }),
    { kind: 'update-workspace', clearRole: true },
  );
});

test('explicit workspace switch preserves user-scoped global role across projects', () => {
  assert.deepEqual(
    resolvePendingWorkspaceTransition({
      currentWorkspace: projA,
      nextWorkspace: projB,
      fromDraftScreen: true,
      hasEdits: true,
      currentRoleScope: 'user',
    }),
    { kind: 'update-workspace', clearRole: false },
  );
});

test('implicit session-based new conversation keeps an existing dirty draft untouched', () => {
  assert.deepEqual(
    resolvePendingWorkspaceTransition({
      currentWorkspace: projA,
      nextWorkspace: { kind: 'session', sessionId: 's_other' },
      fromDraftScreen: false,
      hasEdits: true,
      currentRoleScope: 'project',
    }),
    { kind: 'keep' },
  );
  assert.deepEqual(
    resolvePendingWorkspaceTransition({
      currentWorkspace: projA,
      nextWorkspace: { kind: 'session', sessionId: 's_other' },
      fromDraftScreen: false,
      hasEdits: false,
      currentRoleScope: null,
    }),
    { kind: 'replace' },
  );
});

test('sameDraftWorkspace distinguishes project vs directory and matching project ids', () => {
  assert.equal(sameDraftWorkspace(projA, { ...projA }), true);
  assert.equal(sameDraftWorkspace(projA, projB), false);
  assert.equal(sameDraftWorkspace(projA, dirA), false);
  assert.equal(sameDraftWorkspace(null, dirA), false);
});

test('in-surface new conversation never inherits Baka home workspace', () => {
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_regular',
      bakaSessionId: 's_baka',
      hasPendingWorkspace: false,
      recentWorkspacePath: '/work/proj-a',
    }),
    { kind: 'inherit-session', sessionId: 's_regular' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_baka',
      bakaSessionId: 's_baka',
      hasPendingWorkspace: false,
      recentWorkspacePath: '/work/proj-a',
    }),
    { kind: 'directory', path: '/work/proj-a' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_baka',
      bakaSessionId: 's_baka',
      hasPendingWorkspace: true,
      recentWorkspacePath: '/work/proj-a',
    }),
    { kind: 'resume-pending' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_baka',
      bakaSessionId: 's_baka',
      hasPendingWorkspace: false,
      recentWorkspacePath: null,
    }),
    { kind: 'pick-workspace' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: null,
      bakaSessionId: 's_baka',
      hasPendingWorkspace: true,
      recentWorkspacePath: null,
    }),
    { kind: 'focus-pending' },
  );
});

test('tryRouteRootCreation routes desktop Cmd+N and commandNew to fleetNew before local fallback', () => {
  assert.equal(tryRouteRootCreation(), false);
  let fleetCalls = 0;
  let localCalls = 0;
  let routeHandled = true;
  const unregister = routeRootCreation(() => {
    fleetCalls += 1;
    return routeHandled;
  });
  try {
    const commandNew = () => {
      if (!tryRouteRootCreation()) localCalls += 1;
    };
    commandNew();
    assert.equal(fleetCalls, 1);
    assert.equal(localCalls, 0);

    routeHandled = false;
    commandNew();
    assert.equal(fleetCalls, 2);
    assert.equal(localCalls, 1);
  } finally {
    unregister();
  }
  assert.equal(tryRouteRootCreation(), false);
});

test('pending draft stash preserves unsent text and staged attachments across root switches and disposes on cleanup', () => {
  const stash = createPendingDraftStash();
  const makeDraft = (overrides = {}) => ({
    text: '',
    files: [],
    target: null,
    role: null,
    access: null,
    requests: null,
    hostCapabilities: {},
    modelChosen: false,
    ...overrides,
  });

  let disposedA = 0;
  let disposedB = 0;
  const closeScope = stash.openScope();

  // Empty draft is not stashed.
  const empty = makeDraft();
  assert.equal(hasPendingDraftEdits(empty), false);
  assert.equal(stash.stash('remote-a', empty), false);
  assert.equal(stash.has('remote-a'), false);

  // Dirty draft with text and attachment survives switching away from remote-a and back.
  const dirtyA = makeDraft({
    text: 'unsent remote message',
    files: [{ file: { dispose: () => (disposedA += 1) } }],
  });
  assert.equal(hasPendingDraftEdits(dirtyA), true);
  assert.equal(stash.stash('remote-a', dirtyA), true);
  assert.equal(stash.has('remote-a'), true);
  assert.equal(disposedA, 0);

  const restoredA = stash.take('remote-a');
  assert.equal(restoredA, dirtyA);
  assert.equal(stash.has('remote-a'), false);
  assert.equal(disposedA, 0);

  // Re-stash remote-a and stash remote-b; pruning removed remote-b disposes only remote-b's files.
  assert.equal(stash.stash('remote-a', dirtyA), true);
  const dirtyB = makeDraft({
    text: 'draft on b',
    files: [{ file: { dispose: () => (disposedB += 1) } }],
  });
  assert.equal(stash.stash('remote-b', dirtyB), true);
  stash.prune(new Set(['local', 'remote-a']));
  assert.equal(stash.has('remote-b'), false);
  assert.equal(disposedB, 1);
  assert.equal(stash.has('remote-a'), true);
  assert.equal(disposedA, 0);

  // Closing the app scope disposes all remaining stashed files and refuses subsequent stashes.
  closeScope();
  assert.equal(stash.has('remote-a'), false);
  assert.equal(disposedA, 1);

  let disposedAfterClose = 0;
  const late = makeDraft({
    text: 'late unmount',
    files: [{ file: { dispose: () => (disposedAfterClose += 1) } }],
  });
  assert.equal(stash.stash('remote-a', late), false);
  assert.equal(disposedAfterClose, 1);
});

test('shared pending draft stash bridges separately bundled workbench and conversations modules', async () => {
  const baseUrl = new URL(
    '../../../../plugins/agent/conversations/ui/draftPermissions.ts',
    import.meta.url,
  ).href;
  const workbenchCopy = await import(`${baseUrl}?bundle=workbench`);
  const conversationsCopy = await import(`${baseUrl}?bundle=conversations`);
  assert.notEqual(workbenchCopy, conversationsCopy);

  let disposed = 0;
  const closeScope = workbenchCopy.openPendingDraftStashScope();
  try {
    const draft = {
      text: 'cross-bundle unsent draft',
      files: [{ file: { dispose: () => (disposed += 1) } }],
      target: null,
      role: null,
      access: null,
      requests: null,
      hostCapabilities: {},
      modelChosen: false,
    };

    assert.equal(conversationsCopy.stashPendingDraft('remote-cross', draft), true);
    assert.equal(workbenchCopy.hasStashedPendingDraft('remote-cross'), true);
    assert.equal(disposed, 0);

    const restored = conversationsCopy.takePendingDraft('remote-cross');
    assert.equal(restored, draft);
    assert.equal(workbenchCopy.hasStashedPendingDraft('remote-cross'), false);
    assert.equal(disposed, 0);

    // Re-stash so closing workbench scope disposes files held across the boundary.
    assert.equal(conversationsCopy.stashPendingDraft('remote-cross', draft), true);
  } finally {
    closeScope();
  }
  assert.equal(workbenchCopy.hasStashedPendingDraft('remote-cross'), false);
  assert.equal(disposed, 1);
});
