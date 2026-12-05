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
import { registerHooks } from 'node:module';
import test from 'node:test';
import {
  familySummary,
  siblingTarget,
  sortFamilySessions,
  workspaceDifferenceLabel,
} from '../app/sessionFamilyState.ts';

const appRoot = new URL('../app/', import.meta.url);
const stubs = {
  nsh: 'export const signal = v => { const r = () => v; r.set = n => { v = n; }; return r; }; export const cleanup = () => {};',
  locale: 'export const tr = key => key;',
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    const key =
      context.parentURL?.startsWith(appRoot.href) && specifier === './locale'
        ? 'locale'
        : specifier;
    if (key in stubs)
      return {
        url: `data:text/javascript,${encodeURIComponent(stubs[key])}`,
        shortCircuit: true,
      };
    if (
      context.parentURL?.startsWith(appRoot.href) &&
      specifier.startsWith('.') &&
      !/\.\w+$/.test(specifier)
    )
      return next(`${specifier}.ts`, context);
    return next(specifier, context);
  },
});
const { createPaneSessionCoordinator } = await import(new URL('sessionLifecycle.ts', appRoot));
hooks.deregister();

test('sortFamilySessions prioritizes waiting, then working, then idle with stable working order', () => {
  // Deliberately oppose createdAt vs updatedAt in every tier so wrong sort keys fail.
  const members = [
    { id: 'idle-old', createdAt: 200, updatedAt: 150, activity: 'idle' },
    { id: 'idle-recent', createdAt: 50, updatedAt: 800, activity: 'idle' },
    { id: 'work-old', createdAt: 120, updatedAt: 950, activity: 'working' },
    { id: 'work-new', createdAt: 300, updatedAt: 320, activity: 'working' },
    { id: 'wait-old', createdAt: 250, updatedAt: 400, activity: 'waiting' },
    { id: 'wait-new', createdAt: 100, updatedAt: 600, activity: 'waiting' },
  ];
  assert.deepEqual(
    sortFamilySessions(members).map((m) => m.id),
    ['wait-new', 'wait-old', 'work-new', 'work-old', 'idle-recent', 'idle-old'],
  );

  // Streaming updates on a running subagent must not shuffle the working tier.
  const duringStream = members.map((m) => (m.id === 'work-old' ? { ...m, updatedAt: 5000 } : m));
  assert.deepEqual(
    sortFamilySessions(duringStream).map((m) => m.id),
    ['wait-new', 'wait-old', 'work-new', 'work-old', 'idle-recent', 'idle-old'],
  );

  // Once a working subagent finishes, it lands at the top of idle right below active work.
  const afterFinish = members.map((m) =>
    m.id === 'work-old' ? { ...m, activity: 'idle', updatedAt: 1200 } : m,
  );
  assert.deepEqual(
    sortFamilySessions(afterFinish).map((m) => m.id),
    ['wait-new', 'wait-old', 'work-new', 'work-old', 'idle-recent', 'idle-old'],
  );
});

test('sortFamilySessions falls back to updatedAt when createdAt is missing and breaks ties by id', () => {
  const members = [
    { id: 'b', updatedAt: 500, activity: 'idle' },
    { id: 'a', updatedAt: 500, activity: 'idle' },
    { id: 'w-b', updatedAt: 300, activity: 'working' },
    { id: 'w-a', updatedAt: 300, activity: 'working' },
    { id: 'w-z', updatedAt: 400, activity: 'working' },
  ];
  assert.deepEqual(
    sortFamilySessions(members).map((m) => m.id),
    ['w-z', 'w-a', 'w-b', 'a', 'b'],
  );
});

test('siblingTarget steps cleanly across status-prioritized order and clamps at boundaries', () => {
  const siblings = [
    { id: 's-idle-old', createdAt: 10, updatedAt: 10, activity: 'idle' },
    { id: 's-idle-new', createdAt: 20, updatedAt: 90, activity: 'idle' },
    { id: 's-work', createdAt: 30, updatedAt: 40, activity: 'working' },
    { id: 's-wait', createdAt: 5, updatedAt: 50, activity: 'waiting' },
  ];
  // Expected order: s-wait -> s-work -> s-idle-new -> s-idle-old
  assert.equal(siblingTarget(siblings, 's-wait', -1), null);
  assert.equal(siblingTarget(siblings, 's-wait', 1)?.id, 's-work');
  assert.equal(siblingTarget(siblings, 's-work', -1)?.id, 's-wait');
  assert.equal(siblingTarget(siblings, 's-work', 1)?.id, 's-idle-new');
  assert.equal(siblingTarget(siblings, 's-idle-new', 1)?.id, 's-idle-old');
  assert.equal(siblingTarget(siblings, 's-idle-old', 1), null);
});

test('familySummary counts total, waiting, and working children', () => {
  assert.deepEqual(
    familySummary([
      { activity: 'working' },
      { activity: 'waiting' },
      { activity: 'working' },
      { activity: 'idle' },
    ]),
    { total: 4, waiting: 1, working: 2 },
  );
});

test('workspaceDifferenceLabel only names workspaces that differ from the parent', () => {
  assert.equal(workspaceDifferenceLabel('/repo/maka', '/repo/maka'), '');
  assert.equal(
    workspaceDifferenceLabel('/repo/maka/.worktrees/feat-sidebar', '/repo/maka'),
    'wt/feat-sidebar',
  );
  assert.equal(workspaceDifferenceLabel('/Users/me/notes', '/repo/maka'), 'notes');
  assert.equal(workspaceDifferenceLabel('', '/repo/maka'), '');
});

test('createPaneSessionCoordinator routes draft flush, deletion close, and metadata refresh to the target pane', async () => {
  let mainId = 's-parent';
  let sideId = 's-child-a';
  let sideFlushOk = false;
  const events = [];

  const coordinator = createPaneSessionCoordinator(() => [
    {
      sessionId: () => mainId,
      handle: () => ({
        async flushDraft() {
          events.push('flush:main');
          return true;
        },
        async refreshSession(id) {
          events.push(`refresh:main:${id}`);
        },
      }),
      async close(expected) {
        events.push(`close:main:${expected}`);
        if (mainId !== expected) return true;
        mainId = null;
        return true;
      },
    },
    ...(sideId
      ? [
          {
            sessionId: () => sideId,
            handle: () => ({
              async flushDraft() {
                events.push(`flush:side:${sideId}`);
                return sideFlushOk;
              },
              async refreshSession(id) {
                events.push(`refresh:side:${id}`);
              },
            }),
            async close(expected) {
              events.push(`close:side:${expected}`);
              if (sideId !== expected) return true;
              sideId = null;
              return true;
            },
          },
        ]
      : []),
  ]);

  // Deleting side pane session A from main pane P blocks when A's draft cannot flush.
  assert.equal(await coordinator.flushSessionDraft('s-child-a'), false);
  assert.deepEqual(events, ['flush:side:s-child-a']);
  assert.equal(mainId, 's-parent');
  assert.equal(sideId, 's-child-a');

  // Archiving or renaming A from P refreshes A's pane without touching P.
  await coordinator.sessionChanged('s-child-a');
  assert.deepEqual(events.slice(1), ['refresh:side:s-child-a']);

  // Once A's draft flushes and Host deletes A, only A's pane closes; main pane P stays open.
  sideFlushOk = true;
  assert.equal(await coordinator.flushSessionDraft('s-child-a'), true);
  assert.equal(await coordinator.sessionRemoved('s-child-a'), true);
  assert.equal(mainId, 's-parent');
  assert.equal(sideId, null);
  assert.deepEqual(events.slice(2), ['flush:side:s-child-a', 'close:side:s-child-a']);

  // If the pane navigates from A to B while an async close is awaiting flush/leave,
  // passing expectedSessionId to close() keeps B open instead of clearing it.
  let releaseFlush;
  const asyncEvents = [];
  let asyncMain = 's-child-a';
  const asyncCoordinator = createPaneSessionCoordinator(() => [
    {
      sessionId: () => asyncMain,
      handle: () => null,
      async close(expected) {
        await new Promise((resolve) => {
          releaseFlush = resolve;
        });
        asyncEvents.push(`commit:${asyncMain}:expected=${expected}`);
        if (asyncMain !== expected) return true;
        asyncMain = null;
        return true;
      },
    },
  ]);
  const removing = asyncCoordinator.sessionRemoved('s-child-a');
  await Promise.resolve();
  asyncMain = 's-child-b';
  releaseFlush();
  assert.equal(await removing, true);
  assert.equal(asyncMain, 's-child-b');
  assert.deepEqual(asyncEvents, ['commit:s-child-b:expected=s-child-a']);
});
