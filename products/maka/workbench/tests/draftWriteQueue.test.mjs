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
import { createDraftWriteQueue } from '../app/draftWriteQueue.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('slow background draft write does not block leaving or opening another session, and re-opening waits only for its own session', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const slowA = deferred();
  const writes = [];

  // Session A starts a slow save and then unmounts immediately.
  const saveTask = queue.enqueue(host, 'session-a', {
    baseRevision: 1,
    edit: { text: 'draft A v1' },
    save: async (revision, edit) => {
      writes.push({ session: 'session-a', revision, text: edit.text });
      return slowA.promise;
    },
    savedRevision: (saved) => saved.revision,
  });

  // Switching to session B must resolve immediately without waiting for session A.
  const loadedB = await queue.load(host, 'session-b', async () => ({
    revision: 0,
    text: 'draft B',
  }));
  assert.deepEqual(loadedB, {
    kind: 'loaded',
    saved: { revision: 0, text: 'draft B' },
  });
  assert.equal(queue.hasPending(host, 'session-a'), true);

  // Switching back to session A waits for session A's in-flight write and gets the saved revision.
  let hostLoadCalled = false;
  let resolvedA = null;
  const loadAPromise = queue
    .load(host, 'session-a', async () => {
      hostLoadCalled = true;
      return { revision: 1, text: 'stale' };
    })
    .then((result) => {
      resolvedA = result;
      return result;
    });

  await Promise.resolve();
  assert.equal(resolvedA, null);

  slowA.resolve({ revision: 2, text: 'draft A v1' });
  const loadedA = await loadAPromise;
  await saveTask;

  assert.equal(hostLoadCalled, false);
  assert.deepEqual(loadedA, {
    kind: 'saved',
    saved: { revision: 2, text: 'draft A v1' },
  });
  assert.deepEqual(writes, [{ session: 'session-a', revision: 1, text: 'draft A v1' }]);
  assert.equal(queue.hasPending(host, 'session-a'), false);
});

test('queued edits after unmount serialize with updated revisions and coalesce intermediate writes', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const gate1 = deferred();
  const gate2 = deferred();
  const writes = [];
  let mounted = true;
  const savedRevisionsSeenWhileMounted = [];

  const save = async (revision, edit) => {
    writes.push({ revision, text: edit.text });
    if (writes.length === 1) return gate1.promise;
    return gate2.promise;
  };

  void queue.enqueue(host, 's1', {
    baseRevision: 3,
    edit: { text: 'v1' },
    save,
    savedRevision: (saved) => saved.revision,
    onSaved: (saved) => {
      if (mounted) savedRevisionsSeenWhileMounted.push(saved.revision);
    },
  });

  // Two rapid edits arrive while v1 is in flight; only the latest ('v3') should run next.
  void queue.enqueue(host, 's1', {
    baseRevision: 3,
    edit: { text: 'v2' },
    save,
    savedRevision: (saved) => saved.revision,
  });
  void queue.enqueue(host, 's1', {
    baseRevision: 3,
    edit: { text: 'v3' },
    save,
    savedRevision: (saved) => saved.revision,
  });

  // Originating component unmounts before v1 completes.
  mounted = false;

  gate1.resolve({ revision: 4, text: 'v1' });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(writes, [
    { revision: 3, text: 'v1' },
    { revision: 4, text: 'v3' },
  ]);

  gate2.resolve({ revision: 5, text: 'v3' });
  await queue.drain(host, 's1');

  assert.deepEqual(savedRevisionsSeenWhileMounted, []);
  assert.equal(queue.hasPending(host, 's1'), false);
});

test('failed write rejects drain/drainAll, notifies queued write #2, and preserves failedEdit non-destructively until saved or cleared', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const gate = deferred();
  const boom = new Error('disk full');
  const errors = [];

  void queue.enqueue(host, 's1', {
    baseRevision: 2,
    edit: { text: 'unsaved v1', attachments: [{ id: 'a1' }] },
    save: async () => gate.promise,
    savedRevision: (saved) => saved.revision,
    onError: (reason, edit) => errors.push({ which: 1, reason, text: edit.text }),
  });

  void queue.enqueue(host, 's1', {
    baseRevision: 2,
    edit: { text: 'unsaved v2', attachments: [{ id: 'a2' }] },
    save: async () => gate.promise,
    savedRevision: (saved) => saved.revision,
    onError: (reason, edit) => errors.push({ which: 2, reason, text: edit.text }),
  });

  gate.reject(boom);

  // Both drain and drainAll must reject so flush/send never treat a failed save as success.
  await assert.rejects(() => queue.drain(host, 's1'), boom);
  await assert.rejects(() => queue.drainAll(host), boom);
  assert.equal(queue.hasFailed(host, 's1'), true);
  assert.deepEqual(errors, [
    { which: 1, reason: boom, text: 'unsaved v1' },
    { which: 2, reason: boom, text: 'unsaved v2' },
  ]);

  // A failed host load during re-open must not consume failedEdit.
  await assert.rejects(
    () =>
      queue.load(host, 's1', async () => {
        throw new Error('temporary read failure');
      }),
    /temporary read failure/,
  );

  // First and second re-open both surface failedEdit (including attachments) non-destructively.
  for (let attempt = 0; attempt < 2; attempt++) {
    const recovered = await queue.load(host, 's1', async () => ({
      revision: 2,
      text: 'older persisted draft',
      attachments: [],
    }));
    assert.equal(recovered.kind, 'loaded');
    assert.deepEqual(recovered.saved, {
      revision: 2,
      text: 'older persisted draft',
      attachments: [],
    });
    assert.deepEqual(recovered.failedEdit, { text: 'unsaved v2', attachments: [{ id: 'a2' }] });
    assert.equal(recovered.failedError, boom);
  }

  // Hot-pool recovery or explicit clear removes stale failedEdit so later re-open never resurrects it.
  queue.clear(host, 's1');
  assert.equal(queue.hasFailed(host, 's1'), false);
  await queue.drain(host, 's1');
  const clean = await queue.load(host, 's1', async () => ({
    revision: 3,
    text: 'fresh host draft',
    attachments: [],
  }));
  assert.deepEqual(clean, {
    kind: 'loaded',
    saved: { revision: 3, text: 'fresh host draft', attachments: [] },
  });
});

test('a subsequent successful write clears prior failedEdit and resolves drain cleanly', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const failErr = new Error('conflict');

  void queue.enqueue(host, 's1', {
    baseRevision: 1,
    edit: { text: 'failed draft' },
    save: async () => {
      throw failErr;
    },
    savedRevision: (saved) => saved.revision,
  });
  await assert.rejects(() => queue.drain(host, 's1'), failErr);
  assert.equal(queue.hasFailed(host, 's1'), true);

  await queue.enqueue(host, 's1', {
    baseRevision: 1,
    edit: { text: 'recovered draft' },
    save: async (rev, edit) => ({ revision: rev + 1, text: edit.text }),
    savedRevision: (saved) => saved.revision,
  });
  await queue.drain(host, 's1');
  assert.equal(queue.hasFailed(host, 's1'), false);

  const loaded = await queue.load(host, 's1', async () => ({
    revision: 2,
    text: 'recovered draft',
  }));
  assert.equal(loaded.failedEdit, undefined);
});

test('drainAll waits for all sessions in the same host scope without cross-host interference', async () => {
  const queue = createDraftWriteQueue();
  const hostA = {};
  const hostB = {};
  const gateA = deferred();
  const gateB = deferred();
  let drainedA = false;

  void queue.enqueue(hostA, 's1', {
    baseRevision: 0,
    edit: { text: 'a' },
    save: () => gateA.promise,
    savedRevision: (saved) => saved.revision,
  });
  void queue.enqueue(hostB, 's1', {
    baseRevision: 0,
    edit: { text: 'b' },
    save: () => gateB.promise,
    savedRevision: (saved) => saved.revision,
  });

  const drainPromise = queue.drainAll(hostA).then(() => {
    drainedA = true;
  });
  await Promise.resolve();
  assert.equal(drainedA, false);

  gateA.resolve({ revision: 1, text: 'a' });
  await drainPromise;
  assert.equal(drainedA, true);
  assert.equal(queue.hasPending(hostB, 's1'), true);

  gateB.resolve({ revision: 1, text: 'b' });
  await queue.drainAll(hostB);
});
