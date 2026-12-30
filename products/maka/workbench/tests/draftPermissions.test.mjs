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
  changePendingWorkspace,
  createNewConversationGate,
  createPendingDraftStash,
  draftCreation,
  pickHomeDirectoryPath,
  prepareDraftSession,
  trackDraftCreation,
  recordDraftReceipt,
  hasPendingDraftEdits,
  resolveHostHomeDirectory,
  resolveNewConversationStart,
  resolvePendingWorkspaceTransition,
  sameDraftWorkspace,
} from '../../../../plugins/agent/conversations/ui/draftPermissions.ts';
import { routeRootCreation, tryRouteRootCreation } from '../app/desktopMenuCore.ts';

const projA = { kind: 'project', projectId: 'p_a', path: '/work/proj-a' };
const projB = { kind: 'project', projectId: 'p_b', path: '/work/proj-b' };
const dirA = { kind: 'directory', path: '/work/proj-a' };

test('only a submitted task draft asks for direct ownership at creation', () => {
  const create = (direct) => draftCreation('New conversation', dirA, null, null, {}, direct);
  const normal = create();
  assert.equal(Object.hasOwn(normal, 'bakaWorkMode'), false);
  assert.deepEqual(create(true), { ...normal, bakaWorkMode: 'direct' });
});

test('an ordinary chat never adopts and a same-computer task is created atomically', async () => {
  const create = async (direct) => {
    const input = draftCreation('Task', dirA, null, null, {}, direct);
    return input.bakaWorkMode ?? 'chat';
  };
  const work = {
    managerRootId: () => 'machine:1',
    bindDirect: () => assert.fail('unexpected adoption'),
  };
  assert.equal(await prepareDraftSession('machine:1', null, null, create), 'chat');
  assert.equal(await prepareDraftSession('machine:1', null, work, create), 'direct');
});

test('a remote task cannot start until its manager accepts the exact created session', async () => {
  const receipt = Promise.withResolvers();
  const pending = Promise.withResolvers();
  const work = {
    managerRootId: () => 'office',
    bindDirect(manager, ref) {
      pending.resolve({ manager, ref });
      return receipt.promise;
    },
  };
  const sent = [];
  const submission = prepareDraftSession('lab:a', null, work, async (direct) => {
    assert.equal(draftCreation('Task', dirA, null, null, {}, direct).bakaWorkMode, undefined);
    return 'same:id';
  }).then((id) => sent.push(id));
  assert.deepEqual(await pending.promise, {
    manager: 'office',
    ref: { rootId: 'lab:a', sessionId: 'same:id', kind: 'agent' },
  });
  assert.deepEqual(sent, []);
  receipt.resolve();
  await submission;
  assert.deepEqual(sent, ['same:id']);
});

test('a rejected remote adoption keeps the unsent session for the next submission', async () => {
  const draft = slot('first turn');
  const calls = [];
  const work = {
    managerRootId: () => 'desk',
    async bindDirect(manager, ref) {
      calls.push([manager, ref.rootId, ref.sessionId]);
      if (calls.length === 1) throw new Error('offline');
    },
  };
  const submit = () =>
    prepareDraftSession('lab', draft().target?.sessionId ?? null, work, async () => {
      assert.equal(draft().target, null);
      const value = { kind: 'created', session: { id: 'preserved' } };
      recordDraftReceipt(draft, {
        receipt: {
          kind: 'recorded',
          outcome: {
            kind: 'returned',
            result: { kind: 'success', value },
          },
        },
      });
      return value.session.id;
    });
  await assert.rejects(submit(), /offline/);
  assert.equal(draft().text, 'first turn');
  assert.equal(await submit(), 'preserved');
  assert.deepEqual(calls, [
    ['desk', 'lab', 'preserved'],
    ['desk', 'lab', 'preserved'],
  ]);
});

function slot(text, files = []) {
  let current = { text, files, target: null, revision: 0 };
  return Object.assign(() => current, {
    set: (next) => {
      current = next;
    },
  });
}

const failedCreation = {
  receipt: {
    kind: 'recorded',
    outcome: {
      kind: 'returned',
      result: { kind: 'failure', diagnostic: 'baka_session_unavailable' },
    },
    cleanup: { kind: 'confirmed' },
  },
};

test('a failed create unlocks the draft and returns the original error', async () => {
  const files = [{ id: 'attachment-A' }];
  const draft = slot('task draft', files);
  const event = await trackDraftCreation(draft, {
    operationId: 'op-A',
    next: async () => ({ kind: 'finished', reply: failedCreation }),
  });
  assert.equal(event.reply, failedCreation);
  assert.equal(draft().target, null);
  assert.equal(draft().text, 'task draft');
  assert.equal(draft().files, files);
});

test('recovering a failed create unlocks the original draft with its attachments intact', async () => {
  const files = [{ id: 'attachment-B' }];
  const draft = slot('unsent draft', files);
  await trackDraftCreation(draft, { operationId: 'op-B', next: async () => null });
  assert.deepEqual(draft().target, { kind: 'creating', operationId: 'op-B' });
  recordDraftReceipt(draft, failedCreation);
  assert.equal(draft().target, null);
  assert.equal(draft().text, 'unsent draft');
  assert.equal(draft().files, files);
});

test('a late direct creation receipt stays with the submitted task after returning to Chats', async () => {
  const chat = slot('ordinary draft');
  const task = slot('task draft');
  const originalChat = chat();
  let active = task;
  const delayed = Promise.withResolvers();
  const creating = trackDraftCreation(active, {
    operationId: 'create-task',
    next: () => delayed.promise,
  });
  active = chat;
  const reply = {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: { kind: 'success', value: { kind: 'created', session: { id: 'direct-A' } } },
      },
    },
  };
  delayed.resolve({ kind: 'finished', reply });
  await creating;
  assert.equal(active(), originalChat);
  assert.equal(task().text, 'task draft');
  assert.deepEqual(task().target, { kind: 'session', sessionId: 'direct-A' });

  const retry = slot('second task');
  await trackDraftCreation(retry, { operationId: 'create-second', next: async () => null });
  assert.equal(retry().target.operationId, 'create-second');
  recordDraftReceipt(retry, { receipt: { kind: 'recorded', outcome: { kind: 'not_executed' } } });
  assert.equal(retry().target, null);
  assert.equal(active(), originalChat);
});

test('recovering an unresolved creation keeps the original task manager with its session', async () => {
  const draft = slot('waiting');
  await trackDraftCreation(draft, { operationId: 'create', next: async () => null }, 'desk');
  assert.equal(draft().target.managerRootId, 'desk');
  recordDraftReceipt(draft, {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: {
          kind: 'success',
          value: { kind: 'created', session: { id: 'remote' } },
        },
      },
    },
  });
  assert.deepEqual(draft().target, {
    kind: 'session',
    sessionId: 'remote',
    managerRootId: 'desk',
  });
});

test('choosing a recent folder edits only the active draft even when both session ids are null', async () => {
  const files = [{ file: { dispose: () => assert.fail('attachment disposed') } }];
  const task = slot('task text', files);
  task.set({
    ...task(),
    workspace: projA,
    role: { scope: 'project' },
    access: 'read_only',
    requests: false,
    hostCapabilities: { desktop: false },
  });
  const chat = slot('chat text');
  const role = { scope: 'user' };
  chat.set({ ...chat(), workspace: dirA, role });
  const originalChat = chat();
  let active = task;
  const choose = (sessionId, path) =>
    changePendingWorkspace({
      intent: 'current',
      sessionId,
      workspace: { kind: 'directory', path },
      workspaceLabel: path,
      openSession: async (id) => {
        assert.equal(id, null);
        active = chat;
        return true;
      },
      currentSlot: () => active,
    });

  await choose(null, '/work/task');
  assert.equal(active, task);
  assert.equal(chat(), originalChat);
  assert.equal(task().text, 'task text');
  assert.equal(task().files, files);
  assert.equal(task().role, null);
  assert.equal(task().access, 'read_only');
  assert.equal(task().requests, false);
  assert.deepEqual(task().hostCapabilities, { desktop: false });
  assert.equal(task().workspaceLabel, '/work/task');
  const { workspace } = active();
  const created = draftCreation('Task', workspace, null, null, {}, active === task);
  assert.equal(created.bakaWorkMode, 'direct');
  assert.deepEqual(created.workspace, { kind: 'directory', path: '/work/task' });

  const savedTask = task();
  active = chat;
  await choose(null, '/work/chat');
  assert.equal(chat().text, 'chat text');
  assert.equal(chat().role, role);
  assert.deepEqual(chat().workspace, { kind: 'directory', path: '/work/chat' });
  active = task;
  await choose('existing', '/work/next');
  assert.equal(active, chat);
  assert.equal(chat().workspace.path, '/work/next');
  assert.equal(task(), savedTask);
});

test('creating a chat in a sidebar project leaves the Direct draft intact', async () => {
  const task = slot('unsent task');
  task.set({ ...task(), workspace: projA });
  const original = task();
  const chat = slot('unsent chat');
  chat.set({ ...chat(), workspace: dirA });
  let active = task;
  await changePendingWorkspace({
    intent: 'new-chat',
    sessionId: null,
    workspace: projB,
    workspaceLabel: projB.path,
    openSession: async (id) => {
      assert.equal(id, null);
      active = chat;
      return true;
    },
    currentSlot: () => active,
  });
  assert.equal(active, chat);
  assert.equal(task(), original);
  assert.equal(chat().text, 'unsent chat');
  assert.deepEqual(chat().workspace, projB);
  assert.equal(
    draftCreation('Chat', chat().workspace, null, null, {}, active === task).bakaWorkMode,
    undefined,
  );
});

test('a folder choice cannot follow the user to another draft while checking a created task', async () => {
  const task = slot('task text');
  task.set({ ...task(), workspace: projA, target: { kind: 'session', sessionId: 'task' } });
  const chat = slot('chat text');
  chat.set({ ...chat(), workspace: dirA });
  const originalChat = chat();
  let active = task;
  const check = Promise.withResolvers();
  const changing = changePendingWorkspace({
    intent: 'current',
    sessionId: null,
    workspace: projB,
    workspaceLabel: projB.path,
    currentSlot: () => active,
    readPendingSession: () => check.promise,
  });
  active = chat;
  task.set({ ...task(), target: null });
  check.resolve(null);
  assert.equal(await changing, null);
  assert.equal(chat(), originalChat);
  assert.equal(task().workspace, projA);
});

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

test('pickHomeDirectoryPath and resolveHostHomeDirectory resolve real host home paths across OSes without falling back to / or drive roots', async () => {
  assert.equal(
    pickHomeDirectoryPath([
      { name: '/', path: '/' },
      { name: '~', path: '/home/ubuntu' },
    ]),
    '/home/ubuntu',
  );
  assert.equal(
    pickHomeDirectoryPath([
      { name: '~', path: 'C:\\Users\\alice' },
      { name: 'C:\\', path: 'C:\\' },
    ]),
    'C:\\Users\\alice',
  );
  assert.equal(pickHomeDirectoryPath([{ name: '/', path: '/' }]), null);
  assert.equal(pickHomeDirectoryPath([{ name: 'C:\\', path: 'C:\\' }]), null);
  assert.equal(pickHomeDirectoryPath([]), null);

  const queries = [];
  const home = await resolveHostHomeDirectory(async (endpoint, method, input) => {
    queries.push({ endpoint, method, input });
    return {
      kind: 'roots',
      roots: [
        { name: '~', path: '/Users/m4n5ter' },
        { name: '/', path: '/' },
      ],
    };
  });
  assert.equal(home, '/Users/m4n5ter');
  assert.deepEqual(queries, [
    { endpoint: 'agent', method: 'directories', input: { kind: 'roots' } },
  ]);

  const wrongPage = await resolveHostHomeDirectory(async () => ({
    kind: 'children',
    directory: { name: '/', path: '/' },
    children: [],
    after: null,
  }));
  assert.equal(wrongPage, null);
});

test('generic new conversation defaults to target host home directory and preserves active or dirty drafts', () => {
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_regular',
      hasPendingWorkspace: false,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'directory', path: '/Users/m4n5ter' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_regular',
      hasPendingWorkspace: true,
      hasPendingEdits: false,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'directory', path: '/Users/m4n5ter' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_regular',
      hasPendingWorkspace: true,
      hasPendingEdits: true,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'resume-pending' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: null,
      hasPendingWorkspace: true,
      hasPendingEdits: false,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'focus-pending' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: null,
      fromDraft: false,
      hasPendingWorkspace: true,
      hasPendingEdits: true,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'resume-pending' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: null,
      fromDraft: false,
      hasPendingWorkspace: true,
      hasPendingEdits: false,
      homeWorkspacePath: '/Users/m4n5ter',
    }),
    { kind: 'directory', path: '/Users/m4n5ter' },
  );
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: 's_regular',
      hasPendingWorkspace: false,
      homeWorkspacePath: null,
    }),
    { kind: 'pick-workspace' },
  );
});

test('createNewConversationGate ignores stale slow home resolution after navigation, explicit project pick, or manual switch and reads latest draft state', async () => {
  const deferred = () => {
    let resolve;
    const promise = new Promise((r) => {
      resolve = r;
    });
    return { promise, resolve };
  };

  let alive = true;
  let currentSession = 's_1';
  let draft = null;
  let pendingHome = deferred();
  const applied = [];

  let visible = true;
  const gate = createNewConversationGate({
    isActive: () => alive && visible,
    selected: () => currentSession,
    currentDraft: () => draft,
    resolvedHome: () => ({ resolved: false, path: null }),
    ensureHome: () => pendingHome.promise,
    apply: (action, sessionId) => {
      applied.push({ action, sessionId });
    },
  });

  const p1 = gate.start('s_1');
  currentSession = 's_2';
  pendingHome.resolve('/home/remote');
  await p1;
  assert.deepEqual(applied, []);

  pendingHome = deferred();
  currentSession = 's_2';
  const p2 = gate.start('s_2');
  gate.cancel();
  pendingHome.resolve('/home/remote');
  await p2;
  assert.deepEqual(applied, []);

  pendingHome = deferred();
  currentSession = 's_2';
  const pSettings = gate.start('s_2');
  visible = false;
  gate.cancel();
  pendingHome.resolve('/home/remote');
  await pSettings;
  assert.deepEqual(applied, []);

  pendingHome = deferred();
  visible = true;
  const pSettingsReopen = gate.start('s_2');
  visible = false;
  gate.cancel();
  visible = true;
  pendingHome.resolve('/home/remote');
  await pSettingsReopen;
  assert.deepEqual(applied, []);

  pendingHome = deferred();
  currentSession = 's_2';
  draft = null;
  const p3 = gate.start('s_2');
  draft = {
    workspace: projA,
    workspaceLabel: projA.path,
    text: 'unsent message',
    files: [],
    target: null,
    role: { slug: 'project-reviewer', scope: 'project' },
    access: null,
    requests: null,
    modelChosen: false,
  };
  pendingHome.resolve('/home/remote');
  await p3;
  assert.deepEqual(applied, [{ action: { kind: 'resume-pending' }, sessionId: 's_2' }]);
  assert.deepEqual(draft.workspace, projA);
  assert.deepEqual(draft.role, { slug: 'project-reviewer', scope: 'project' });

  pendingHome = deferred();
  applied.length = 0;
  draft = {
    workspace: projA,
    workspaceLabel: projA.path,
    text: 'unsent across host',
    files: [],
    target: null,
    role: { slug: 'project-reviewer', scope: 'project' },
    access: null,
    requests: null,
    modelChosen: false,
  };
  currentSession = null;
  await gate.start(null, { fromDraft: false });
  assert.deepEqual(applied, [{ action: { kind: 'resume-pending' }, sessionId: null }]);
  assert.deepEqual(draft.workspace, projA);
  assert.deepEqual(draft.role, { slug: 'project-reviewer', scope: 'project' });

  alive = false;
});

test('remote B new chat keeps surface mounted across openSession(null) and pendingDraft handoff for cold start, open session, and Direct exit', async () => {
  const deferred = () => {
    let resolve;
    const promise = new Promise((r) => {
      resolve = r;
    });
    return { promise, resolve };
  };
  const makeSignal = (initial) => {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    return read;
  };
  const createRemoteHostHarness = (initial) => {
    let selected = initial.selected;
    let directDraft = initial.directDraft;
    let pendingDraft = initial.pendingDraft;
    const chatSlot = makeSignal(initial.chatDraft ?? null);
    const taskSlot = makeSignal(initial.taskDraft ?? null);
    let openingDraft = 0;
    let pickerOpen = false;
    let mounted = true;
    let unmountCount = 0;
    let openSessionCalls = 0;
    let focusCalls = 0;
    let homeState = initial.homeState;
    const homeQuery = deferred();

    const activeSlot = () => (directDraft ? taskSlot : chatSlot);
    const draftOpen = () => activeSlot()() !== null || openingDraft > 0 || pickerOpen;
    const showEmptyRoot = () =>
      selected === null && !directDraft && pendingDraft === null && !draftOpen();
    const checkMount = () => {
      if (showEmptyRoot()) {
        mounted = false;
        unmountCount += 1;
      }
    };
    const openSession = async (id) => {
      assert.equal(id, null);
      openSessionCalls += 1;
      await Promise.resolve();
      directDraft = false;
      pendingDraft = null;
      selected = null;
      checkMount();
      return mounted;
    };
    const createDraft = async (workspace, expectedSessionId, label, intent = 'current') => {
      if (!mounted || selected !== expectedSessionId) return;
      openingDraft += 1;
      try {
        const change = await changePendingWorkspace({
          intent,
          sessionId: expectedSessionId,
          workspace,
          workspaceLabel: label,
          openSession,
          currentSlot: () => (mounted && selected === null ? activeSlot() : null),
          readPendingSession: async () => {},
        });
        if (!mounted || !change) return;
        if (change.kind === 'replace') {
          change.slot.set({
            workspace,
            workspaceLabel: label,
            text: '',
            files: [],
            target: null,
            role: null,
            access: null,
            requests: null,
            modelChosen: false,
            revision: 0,
          });
        }
        focusCalls += 1;
      } finally {
        openingDraft = Math.max(0, openingDraft - 1);
        checkMount();
      }
    };
    const gate = createNewConversationGate({
      isActive: () => mounted,
      selected: () => selected,
      currentDraft: () => chatSlot(),
      resolvedHome: () => homeState,
      ensureHome: async () => {
        const resolved = await homeQuery.promise;
        homeState = { resolved: true, path: resolved };
        return resolved;
      },
      async apply(action, sessionId) {
        switch (action.kind) {
          case 'resume-pending':
            if (selected === null) {
              focusCalls += 1;
              return;
            }
            if (await openSession(null)) focusCalls += 1;
            return;
          case 'focus-pending':
            focusCalls += 1;
            return;
          case 'directory':
            await createDraft(
              { kind: 'directory', path: action.path },
              sessionId,
              action.path,
              'current',
            );
            return;
          case 'pick-workspace':
            pickerOpen = true;
            return;
        }
      },
    });
    const newConversation = async (sessionId, options) => {
      if (!mounted || selected !== sessionId) return;
      openingDraft += 1;
      try {
        if (sessionId === null && directDraft) {
          if (!(await openSession(null))) return;
          if (!mounted || selected !== null || directDraft) return;
          await gate.start(null, { fromDraft: false });
          return;
        }
        await gate.start(sessionId, options);
      } finally {
        openingDraft = Math.max(0, openingDraft - 1);
        checkMount();
      }
    };
    return {
      homeQuery,
      newConversation,
      clearPendingDraft: () => {
        pendingDraft = null;
        checkMount();
      },
      state: () => ({
        selected,
        directDraft,
        pendingDraft,
        chatDraft: chatSlot(),
        taskDraft: taskSlot(),
        openingDraft,
        pickerOpen,
        mounted,
        unmountCount,
        openSessionCalls,
        focusCalls,
        showEmptyRoot: showEmptyRoot(),
      }),
    };
  };

  // 1. Cold-start remote B cross-host new chat (home resolved)
  const coldHome = createRemoteHostHarness({
    selected: null,
    directDraft: false,
    pendingDraft: { kind: 'default', rootId: 'root-b' },
    homeState: { resolved: false, path: null },
  });
  const coldHomeRun = coldHome
    .newConversation(null, { fromDraft: false })
    .finally(coldHome.clearPendingDraft);
  await Promise.resolve();
  assert.equal(coldHome.state().mounted, true);
  assert.notEqual(coldHome.state().pendingDraft, null);
  coldHome.homeQuery.resolve('/home/remote-b');
  await coldHomeRun;
  assert.equal(coldHome.state().unmountCount, 0);
  assert.equal(coldHome.state().openSessionCalls, 0);
  assert.equal(coldHome.state().pendingDraft, null);
  assert.equal(coldHome.state().openingDraft, 0);
  assert.equal(coldHome.state().showEmptyRoot, false);
  assert.deepEqual(coldHome.state().chatDraft?.workspace, {
    kind: 'directory',
    path: '/home/remote-b',
  });

  // 2. Cold-start remote B cross-host new chat (no home -> picker fallback)
  const coldPicker = createRemoteHostHarness({
    selected: null,
    directDraft: false,
    pendingDraft: { kind: 'default', rootId: 'root-b' },
    homeState: { resolved: false, path: null },
  });
  const coldPickerRun = coldPicker
    .newConversation(null, { fromDraft: false })
    .finally(coldPicker.clearPendingDraft);
  coldPicker.homeQuery.resolve(null);
  await coldPickerRun;
  assert.equal(coldPicker.state().unmountCount, 0);
  assert.equal(coldPicker.state().pendingDraft, null);
  assert.equal(coldPicker.state().pickerOpen, true);
  assert.equal(coldPicker.state().showEmptyRoot, false);

  // 3. Warm remote B starting a new chat from an existing regular session
  const warmFromSession = createRemoteHostHarness({
    selected: 's_remote_1',
    directDraft: false,
    pendingDraft: null,
    homeState: { resolved: true, path: '/home/remote-b' },
  });
  await warmFromSession.newConversation('s_remote_1');
  assert.equal(warmFromSession.state().unmountCount, 0);
  assert.equal(warmFromSession.state().openSessionCalls, 1);
  assert.equal(warmFromSession.state().selected, null);
  assert.equal(warmFromSession.state().openingDraft, 0);
  assert.equal(warmFromSession.state().showEmptyRoot, false);
  assert.deepEqual(warmFromSession.state().chatDraft?.workspace, {
    kind: 'directory',
    path: '/home/remote-b',
  });

  // 4. Remote B exiting Direct task draft to create a fresh regular home draft
  const directToFresh = createRemoteHostHarness({
    selected: null,
    directDraft: true,
    pendingDraft: null,
    taskDraft: {
      workspace: { kind: 'directory', path: '/home/remote-b' },
      workspaceLabel: '/home/remote-b',
      text: 'direct task draft',
      files: [],
      target: null,
      role: null,
      access: null,
      requests: null,
      modelChosen: false,
      revision: 0,
    },
    homeState: { resolved: true, path: '/home/remote-b' },
  });
  await directToFresh.newConversation(null);
  assert.equal(directToFresh.state().unmountCount, 0);
  assert.equal(directToFresh.state().openSessionCalls, 1);
  assert.equal(directToFresh.state().directDraft, false);
  assert.equal(directToFresh.state().openingDraft, 0);
  assert.equal(directToFresh.state().showEmptyRoot, false);
  assert.deepEqual(directToFresh.state().chatDraft?.workspace, {
    kind: 'directory',
    path: '/home/remote-b',
  });
  assert.equal(directToFresh.state().taskDraft?.text, 'direct task draft');

  // 5. Remote B exiting Direct task draft preserves an existing dirty regular draft
  const dirtyRegular = {
    workspace: projA,
    workspaceLabel: projA.path,
    text: 'regular dirty draft',
    files: [],
    target: null,
    role: { slug: 'project-reviewer', scope: 'project' },
    access: null,
    requests: null,
    modelChosen: false,
    revision: 0,
  };
  const directToDirty = createRemoteHostHarness({
    selected: null,
    directDraft: true,
    pendingDraft: null,
    chatDraft: dirtyRegular,
    homeState: { resolved: true, path: '/home/remote-b' },
  });
  await directToDirty.newConversation(null);
  assert.equal(directToDirty.state().unmountCount, 0);
  assert.equal(directToDirty.state().openSessionCalls, 1);
  assert.equal(directToDirty.state().directDraft, false);
  assert.equal(directToDirty.state().showEmptyRoot, false);
  assert.deepEqual(directToDirty.state().chatDraft?.workspace, projA);
  assert.deepEqual(directToDirty.state().chatDraft?.role, {
    slug: 'project-reviewer',
    scope: 'project',
  });
});

test('local sidebar project "+" still calls openSession(null) to switch back to local when browsing remote B', async () => {
  let activeRoot = 'root-remote-b';
  let openSessionCalls = 0;
  const localChat = slot('');
  localChat.set(null);

  const change = await changePendingWorkspace({
    intent: 'new-chat',
    sessionId: null,
    workspace: projA,
    workspaceLabel: projA.path,
    openSession: async (id) => {
      assert.equal(id, null);
      openSessionCalls += 1;
      activeRoot = 'root-local-a';
      return true;
    },
    currentSlot: () => (activeRoot === 'root-local-a' ? localChat : null),
    readPendingSession: async () => {},
  });

  assert.equal(openSessionCalls, 1);
  assert.equal(activeRoot, 'root-local-a');
  assert.equal(change?.kind, 'replace');
});

test('a fresh chat slot defaults to home directory after leaving a Direct draft', () => {
  assert.deepEqual(
    resolveNewConversationStart({
      sessionId: null,
      hasPendingWorkspace: false,
      homeWorkspacePath: '/home/dev',
    }),
    { kind: 'directory', path: '/home/dev' },
  );
});

test('manual workspace switch and explicit project creation override the default home directory draft', async () => {
  const homeWorkspace = { kind: 'directory', path: '/Users/m4n5ter' };
  const makeSignal = (initial) => {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    return read;
  };
  const slot = makeSignal({
    workspace: homeWorkspace,
    workspaceLabel: '/Users/m4n5ter',
    text: 'draft note',
    files: [],
    target: null,
    role: null,
    access: null,
    requests: null,
    modelChosen: false,
    revision: 0,
  });

  const manualSwitch = await changePendingWorkspace({
    intent: 'current',
    sessionId: null,
    workspace: dirA,
    workspaceLabel: '/work/proj-a',
    openSession: async () => true,
    currentSlot: () => slot,
    readPendingSession: async () => {},
  });
  assert.equal(manualSwitch?.kind, 'update-workspace');
  assert.deepEqual(slot().workspace, dirA);
  assert.equal(slot().workspaceLabel, '/work/proj-a');
  assert.equal(slot().text, 'draft note');

  const projectCreate = await changePendingWorkspace({
    intent: 'new-chat',
    sessionId: 's_other',
    workspace: projB,
    workspaceLabel: '/work/proj-b',
    openSession: async () => true,
    currentSlot: () => slot,
    readPendingSession: async () => {},
  });
  assert.equal(projectCreate?.kind, 'update-workspace');
  assert.deepEqual(slot().workspace, projB);
  assert.equal(slot().workspaceLabel, '/work/proj-b');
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

    const task = { ...draft, text: 'unfinished task', files: [] };
    assert.equal(conversationsCopy.stashPendingDraft('remote-cross', task, 'task'), true);
    assert.equal(workbenchCopy.takePendingDraft('remote-cross', 'task'), task);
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
