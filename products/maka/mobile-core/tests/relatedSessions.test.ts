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
import type { AgentSession } from '../app/bridge';
import { relatedSessionsModel } from '../app/state/relatedSessions.ts';

const children = { kind: 'children', sessionId: 'parent' } as const;
const sides = { kind: 'side_questions', sessionId: 'parent' } as const;
const session = (id: string, extra: object = {}) => ({ id, ...extra }) as AgentSession;
const ids = (sessions: AgentSession[] | undefined) => sessions?.map(({ id }) => id);

test('parent snapshot survives pause and resume until an empty catalog arrives', () => {
  const model = relatedSessionsModel(children);
  let displayed: AgentSession[] | null = null;
  const publish = (next: AgentSession[] | null | undefined) => {
    if (next !== undefined) displayed = next;
  };
  publish(model.connect(1));
  const first = model.start();
  const page = model.receive(first, '1', 1);
  assert.ok(page);
  publish(model.complete(first, page, 1, [session('child')]));
  assert.deepEqual(ids(displayed ?? undefined), ['child']);
  model.stop(first);
  publish(model.connect(1));
  const resumed = model.start();
  assert.deepEqual(ids(displayed ?? undefined), ['child'], 'no empty frame on back navigation');
  const replay = model.receive(resumed, '1', 1);
  assert.ok(replay, 'resuming permits the same revision');
  const next = model.receive(resumed, '2', 1);
  assert.ok(next);
  assert.equal(model.complete(resumed, replay, 1, [session('late')]), undefined);
  publish(model.complete(resumed, next, 1, []));
  assert.deepEqual(displayed, [], 'an empty reply is authoritative');
  publish(model.connect(2));
  assert.equal(displayed, null, 'do not reuse a previous connection');
});

test('offline and reconnect clear the snapshot even if the generation later repeats', () => {
  const model = relatedSessionsModel(children);
  assert.equal(model.connect(7), null);
  const watch = model.start();
  const page = model.receive(watch, '1', 7);
  assert.ok(page);
  assert.deepEqual(ids(model.complete(watch, page, 7, [session('old')])), ['old']);
  assert.equal(model.connect(undefined), null);
  assert.equal(model.connect(7), null);
  assert.equal(model.fail(watch, undefined, 7), false);
  assert.equal(model.receive(watch, '2', 7), undefined);
  assert.equal(model.complete(watch, page, 7, [session('stale')]), undefined);
});

test('late pages, page failures and old watch errors cannot overwrite the resumed snapshot', () => {
  const model = relatedSessionsModel(children);
  model.connect(1);
  const oldWatch = model.start();
  const oldPage = model.receive(oldWatch, 'old', 1);
  assert.ok(oldPage);
  model.stop(oldWatch);
  const newWatch = model.start();
  const newPage = model.receive(newWatch, 'new', 1);
  assert.ok(newPage);
  assert.equal(model.complete(oldWatch, oldPage, 1, [session('late')]), undefined);
  assert.equal(model.fail(oldWatch, oldPage, 1), false);
  assert.equal(model.fail(oldWatch, undefined, 1), false);
  model.stop(oldWatch);
  assert.equal(model.current(newWatch, newPage, 1), true);
  assert.deepEqual(ids(model.complete(newWatch, newPage, 1, [session('new')])), ['new']);
  assert.equal(model.connect(2), null);
  assert.equal(model.fail(newWatch, newPage, 1), false);
  assert.equal(model.fail(newWatch, undefined, 1), false);
  assert.equal(model.complete(newWatch, newPage, 1, [session('stale')]), undefined);
});

test('new revisions and watch errors fence earlier requests and permit retry', () => {
  const model = relatedSessionsModel(children);
  model.connect(3);
  const watch = model.start();
  const old = model.receive(watch, '1', 3);
  assert.ok(old);
  assert.equal(model.receive(watch, '1', 3), undefined, 'duplicate revision is ignored');
  const current = model.receive(watch, '2', 3);
  assert.ok(current);
  assert.equal(model.current(watch, old, 3), false);
  assert.equal(model.fail(watch, old, 3), false);
  assert.equal(model.complete(watch, old, 3, [session('old')]), undefined);
  assert.equal(model.current(watch, current, 4), false);
  assert.equal(model.fail(watch, undefined, 4), false);
  assert.equal(model.current(watch, current, 3), true);
  assert.equal(model.fail(watch, undefined, 3), true);
  assert.equal(model.current(watch, current, 3), false);
  const retried = model.receive(watch, '2', 3);
  assert.ok(retried);
  assert.equal(model.fail(watch, retried, 3), true);
  const retryAgain = model.receive(watch, '2', 3);
  assert.ok(retryAgain);
  assert.deepEqual(ids(model.complete(watch, retryAgain, 3, [session('new')])), ['new']);
});

test('children and side-question snapshots preserve their original scope and ordering', () => {
  const rows = [
    session('z', { createdAt: 10 }),
    session('side-b', { branch: { side: true, sessionId: 'parent' } }),
    session('other', { branch: { side: true, sessionId: 'other' } }),
    session('b', { createdAt: 5 }),
    session('a', { createdAt: 5 }),
    session('no-time'),
    session('side-a', { branch: { side: true, sessionId: 'parent' } }),
    session('normal-branch', { createdAt: 11, branch: { side: false, sessionId: 'other' } }),
  ];
  const model = relatedSessionsModel(children);
  model.connect(1);
  const watch = model.start();
  const page = model.receive(watch, '1', 1);
  assert.ok(page);
  assert.deepEqual(ids(model.complete(watch, page, 1, rows)), [
    'no-time',
    'a',
    'b',
    'z',
    'normal-branch',
  ]);
  const sideModel = relatedSessionsModel(sides);
  sideModel.connect(1);
  const sideWatch = sideModel.start();
  const sidePage = sideModel.receive(sideWatch, '1', 1);
  assert.ok(sidePage);
  assert.deepEqual(ids(sideModel.complete(sideWatch, sidePage, 1, rows)), ['side-b', 'side-a']);
});
