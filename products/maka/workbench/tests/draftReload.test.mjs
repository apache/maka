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
  decideDraftReload,
  flushQueuedDraft,
  forwardQuoteToUnmountedSession,
  handoffFrozenSendToComposer,
  needsConversationLeaveFlush,
  resolveMountedDraftLoad,
} from '../../../../plugins/agent/conversations/ui/draftReload.ts';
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

function makeForwardQuote(id, text) {
  return {
    id,
    text,
    role: 'assistant',
    transcript: {
      source: { sessionId: 'src-session', sessionName: 'Source chat' },
      items: [
        {
          role: 'assistant',
          text,
          sourceMessageId: id,
          position: { kind: 'live', sequence: 1, fact: id, itemIndex: 0 },
        },
      ],
    },
  };
}

test('a delayed reload never rewinds a revision saved locally while it was in flight', () => {
  assert.equal(decideDraftReload(5, 3, false), 'ignore');
  assert.equal(decideDraftReload(5, 5, false), 'ignore');
});

test('typing during a reload keeps the local edit and advances the revision base', () => {
  assert.equal(decideDraftReload(3, 4, true), 'advance');
});

test('a reload without concurrent typing applies the newer stored draft', () => {
  assert.equal(decideDraftReload(3, 4, false), 'apply');
});

test('leave waits only when heldDraft, direct saveTask, or reload-buffered pendingDraft needs handoff', () => {
  assert.equal(
    needsConversationLeaveFlush({
      hasHeldDraft: false,
      hasDirectSaveTask: false,
      hasPendingDraft: true,
      draftReloading: false,
    }),
    false,
  );
  assert.equal(
    needsConversationLeaveFlush({
      hasHeldDraft: false,
      hasDirectSaveTask: false,
      hasPendingDraft: true,
      draftReloading: true,
    }),
    true,
  );
  assert.equal(
    needsConversationLeaveFlush({
      hasHeldDraft: true,
      hasDirectSaveTask: false,
      hasPendingDraft: false,
      draftReloading: false,
    }),
    true,
  );
  assert.equal(
    needsConversationLeaveFlush({
      hasHeldDraft: false,
      hasDirectSaveTask: true,
      hasPendingDraft: false,
      draftReloading: false,
    }),
    true,
  );
});

test('double-write failure (B -> BC) retains BC as single source of truth across unmount and reopen without stale B overwrite', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const gate = deferred();
  const boom = new Error('disk full');
  const errorSteps = [];

  void queue.enqueue(host, 's1', {
    baseRevision: 1,
    baseText: 'A',
    edit: { text: 'B', quotes: [], attachments: [], settledUploads: [] },
    save: async () => gate.promise,
    savedRevision: (saved) => saved.revision,
    savedText: (saved) => saved.text,
    onError: (reason, edit) => errorSteps.push({ text: edit.text, reason }),
  });
  void queue.enqueue(host, 's1', {
    baseRevision: 1,
    baseText: 'A',
    edit: {
      text: 'BC',
      quotes: [makeForwardQuote('q1', 'quote 1')],
      attachments: [{ id: 'a1' }],
      settledUploads: [],
    },
    save: async () => gate.promise,
    savedRevision: (saved) => saved.revision,
    savedText: (saved) => saved.text,
    onError: (reason, edit) => errorSteps.push({ text: edit.text, reason }),
  });

  gate.reject(boom);
  await assert.rejects(() => queue.drain(host, 's1'), boom);

  assert.deepEqual(
    errorSteps.map((step) => step.text),
    ['B', 'BC'],
  );
  assert.deepEqual(queue.peekFailedEdit(host, 's1'), {
    text: 'BC',
    quotes: [makeForwardQuote('q1', 'quote 1')],
    attachments: [{ id: 'a1' }],
    settledUploads: [],
  });

  const loaded = await queue.load(host, 's1', async () => ({
    revision: 1,
    text: 'A',
    quotes: [],
    attachments: [],
  }));
  const mounted = resolveMountedDraftLoad(loaded);
  assert.equal(mounted.recoveredFailedEdit, true);
  assert.equal(mounted.text, 'BC');
  assert.deepEqual(mounted.quotes, [makeForwardQuote('q1', 'quote 1')]);
  assert.deepEqual(mounted.attachments, [{ id: 'a1' }]);
  assert.equal(mounted.pendingDraft, null);
  assert.equal(mounted.failedError, boom);
});

test('edit-in-composer handoff revokes old failed send card A before flush so a subsequent edit B can never be sent via old card A retry', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  let disk = { revision: 1, text: 'A', quotes: [], attachments: [] };
  let failSaves = true;
  let draftRevision = 1;
  let freezeState = { kind: 'failed', frozen: { id: 'send-A', text: 'A' } };
  let holding = true;
  let composerText = '';
  let pendingDraft = null;
  const reservedDrafts = [];
  let flushFailedReported = 0;

  const startLocalSave = () => {
    if (!pendingDraft) return;
    const edit = pendingDraft;
    pendingDraft = null;
    void queue.enqueue(host, 's1', {
      baseRevision: draftRevision,
      baseText: disk.text,
      edit,
      save: async (rev, nextEdit) => {
        if (failSaves) throw new Error('disk still offline');
        disk = {
          revision: rev + 1,
          text: nextEdit.text,
          quotes: [...nextEdit.quotes],
          attachments: [...nextEdit.attachments],
        };
        return { ...disk };
      },
      savedRevision: (saved) => saved.revision,
      savedText: (saved) => saved.text,
      onSaved: (saved) => {
        draftRevision = saved.revision;
      },
    });
  };

  const runFlush = () =>
    flushQueuedDraft({
      queue,
      scope: host,
      sessionId: 's1',
      awaitReload: async () => {},
      hasPendingLocal: () => pendingDraft !== null,
      hasDirectSave: () => false,
      startLocalSave,
      awaitDirectSave: async () => {},
      restorePendingFromFailed: (retained) => {
        pendingDraft = retained;
      },
      isAlive: () => true,
      isLocked: () => false,
    });

  // Step 1: User clicks Edit in composer on failed card A while disk is still failing.
  const ok = await handoffFrozenSendToComposer({
    releaseToComposer: () => {
      holding = false;
      freezeState = { kind: 'idle' };
      composerText = 'A';
      pendingDraft = { text: 'A', quotes: [], attachments: [], settledUploads: [] };
      startLocalSave();
    },
    flush: runFlush,
    isAlive: () => true,
    onFlushFailed: () => {
      flushFailedReported += 1;
    },
    onComplete: () => {},
  });

  assert.equal(ok, false);
  assert.equal(flushFailedReported, 1);
  assert.equal(holding, false);
  assert.equal(freezeState.kind, 'idle');
  assert.equal(composerText, 'A');

  // Step 2: Disk recovers and user edits composer to private draft B.
  failSaves = false;
  composerText = 'B';
  pendingDraft = { text: 'B', quotes: [], attachments: [], settledUploads: [] };
  assert.equal(await runFlush(), true);
  assert.equal(disk.text, 'B');

  // Step 3: Attempting to retry old failed card A does nothing because card A was revoked at handoff.
  const retryOldCard = (id) => {
    if (freezeState.kind !== 'idle' && freezeState.frozen.id === id) {
      reservedDrafts.push(disk.text);
    }
  };
  retryOldCard('send-A');
  assert.deepEqual(reservedDrafts, []);
});

test('failed unmounted forward F does not pollute failedEdit with ghost F (both with and without prior failedEdit BC)', async () => {
  const quoteF = makeForwardQuote('q-F', 'Cancelled forward F');
  const quoteG = makeForwardQuote('q-G', 'Accepted forward G');

  // Case A: No prior failedEdit -> forward F fails -> forward G succeeds -> disk has ONLY G.
  {
    const queue = createDraftWriteQueue();
    const host = {};
    let disk = { revision: 1, text: 'hello', quotes: [], attachments: [] };
    let failSaves = true;

    const loadFromHost = async () => ({
      revision: disk.revision,
      text: disk.text,
      quotes: [...disk.quotes],
      attachments: [...disk.attachments],
    });
    const saveToHost = async (rev, edit) => {
      if (failSaves) throw new Error('forward write failed');
      assert.equal(rev, disk.revision);
      disk = {
        revision: rev + 1,
        text: edit.text,
        quotes: [...edit.quotes],
        attachments: [...edit.attachments],
      };
      return loadFromHost();
    };

    await assert.rejects(
      () =>
        forwardQuoteToUnmountedSession({
          queue,
          scope: host,
          sessionId: 'no-prior-fail',
          quote: quoteF,
          loadFromHost,
          saveToHost,
          stillUnmounted: () => true,
        }),
      /forward write failed/,
    );
    assert.equal(queue.hasFailed(host, 'no-prior-fail'), false);
    assert.equal(queue.peekFailedEdit(host, 'no-prior-fail'), undefined);

    failSaves = false;
    assert.equal(
      await forwardQuoteToUnmountedSession({
        queue,
        scope: host,
        sessionId: 'no-prior-fail',
        quote: quoteG,
        loadFromHost,
        saveToHost,
        stillUnmounted: () => true,
      }),
      'saved',
    );
    assert.equal(disk.text, 'hello');
    assert.deepEqual(disk.quotes, [quoteG]);

    const reopened = resolveMountedDraftLoad(await queue.load(host, 'no-prior-fail', loadFromHost));
    assert.deepEqual(reopened.quotes, [quoteG]);
  }

  // Case B: Prior failedEdit BC -> forward F fails -> forward G succeeds -> disk has BC + G, NO F.
  {
    const queue = createDraftWriteQueue();
    const host = {};
    let disk = { revision: 1, text: 'A', quotes: [], attachments: [] };
    let failSaves = true;

    const loadFromHost = async () => ({
      revision: disk.revision,
      text: disk.text,
      quotes: [...disk.quotes],
      attachments: [...disk.attachments],
    });
    const saveToHost = async (rev, edit) => {
      if (failSaves) throw new Error('disk offline');
      assert.equal(rev, disk.revision);
      disk = {
        revision: rev + 1,
        text: edit.text,
        quotes: [...edit.quotes],
        attachments: [...edit.attachments],
      };
      return loadFromHost();
    };

    void queue.enqueue(host, 'with-bc', {
      baseRevision: 1,
      baseText: 'A',
      edit: { text: 'BC', quotes: [], attachments: [], settledUploads: [] },
      save: saveToHost,
      savedRevision: (saved) => saved.revision,
      savedText: (saved) => saved.text,
    });
    await assert.rejects(() => queue.drain(host, 'with-bc'), /disk offline/);

    // Forwarding F fails: BC must remain untouched and F must NOT leak into failedEdit.
    await assert.rejects(
      () =>
        forwardQuoteToUnmountedSession({
          queue,
          scope: host,
          sessionId: 'with-bc',
          quote: quoteF,
          loadFromHost,
          saveToHost,
          stillUnmounted: () => true,
        }),
      /disk offline/,
    );
    assert.deepEqual(queue.peekFailedEdit(host, 'with-bc'), {
      text: 'BC',
      quotes: [],
      attachments: [],
      settledUploads: [],
    });

    // Disk recovers and user forwards G -> disk persists BC + G with NO ghost F.
    failSaves = false;
    assert.equal(
      await forwardQuoteToUnmountedSession({
        queue,
        scope: host,
        sessionId: 'with-bc',
        quote: quoteG,
        loadFromHost,
        saveToHost,
        stillUnmounted: () => true,
      }),
      'saved',
    );
    assert.equal(disk.revision, 2);
    assert.equal(disk.text, 'BC');
    assert.deepEqual(disk.quotes, [quoteG]);
    assert.equal(queue.hasFailed(host, 'with-bc'), false);

    const reopened = resolveMountedDraftLoad(await queue.load(host, 'with-bc', loadFromHost));
    assert.equal(reopened.text, 'BC');
    assert.deepEqual(reopened.quotes, [quoteG]);
  }
});

test('cold-mount recovery keeps text strictly BC (not BC\n\nA) when external rev 2 only added quote F on unchanged base text A', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  const quoteF = makeForwardQuote('q-ext', 'External forwarded quote F');
  let disk = { revision: 1, text: 'A', quotes: [], attachments: [] };

  // Local edit replaces A with BC and fails at base revision 1 / baseText 'A'.
  void queue.enqueue(host, 's1', {
    baseRevision: 1,
    baseText: 'A',
    edit: { text: 'BC', quotes: [], attachments: [{ id: 'a1' }], settledUploads: [] },
    save: async () => {
      throw new Error('disk full');
    },
    savedRevision: (saved) => saved.revision,
    savedText: (saved) => saved.text,
  });
  await assert.rejects(() => queue.drain(host, 's1'), /disk full/);

  // External writer only appends quote F, leaving text as unchanged 'A' at revision 2.
  disk = { revision: 2, text: 'A', quotes: [quoteF], attachments: [] };

  const loaded = await queue.load(host, 's1', async () => ({ ...disk }));
  assert.equal(loaded.kind, 'loaded');
  assert.equal(loaded.failedBaseRevision, 1);
  assert.equal(loaded.failedBaseText, 'A');

  const mounted = resolveMountedDraftLoad(loaded);
  assert.equal(mounted.recoveredFailedEdit, true);
  assert.equal(mounted.text, 'BC');
  assert.deepEqual(mounted.quotes, [quoteF]);
  assert.deepEqual(mounted.attachments, [{ id: 'a1' }]);
  assert.ok(mounted.pendingDraft);

  // Subsequent flush writes rev 3 preserving strictly 'BC' + quote F.
  let pendingDraft = mounted.pendingDraft;
  let draftRevision = loaded.saved.revision;
  const flushed = await flushQueuedDraft({
    queue,
    scope: host,
    sessionId: 's1',
    awaitReload: async () => {},
    hasPendingLocal: () => pendingDraft !== null,
    hasDirectSave: () => false,
    startLocalSave: () => {
      if (!pendingDraft) return;
      const edit = pendingDraft;
      pendingDraft = null;
      void queue.enqueue(host, 's1', {
        baseRevision: draftRevision,
        baseText: disk.text,
        edit,
        save: async (rev, nextEdit) => {
          assert.equal(rev, 2);
          disk = {
            revision: rev + 1,
            text: nextEdit.text,
            quotes: [...nextEdit.quotes],
            attachments: [...nextEdit.attachments],
          };
          return { ...disk };
        },
        savedRevision: (saved) => saved.revision,
        savedText: (saved) => saved.text,
        onSaved: (saved) => {
          draftRevision = saved.revision;
        },
      });
    },
    awaitDirectSave: async () => {},
    restorePendingFromFailed: (retained) => {
      pendingDraft = retained;
    },
    isAlive: () => true,
    isLocked: () => false,
  });

  assert.equal(flushed, true);
  assert.equal(disk.revision, 3);
  assert.equal(disk.text, 'BC');
  assert.deepEqual(disk.quotes, [quoteF]);
  assert.deepEqual(disk.attachments, [{ id: 'a1' }]);
  assert.equal(queue.hasFailed(host, 's1'), false);

  // If external writer genuinely modified text ('A' -> 'D'), both texts are preserved.
  const bothEdited = resolveMountedDraftLoad({
    kind: 'loaded',
    saved: { revision: 4, text: 'D', quotes: [quoteF], attachments: [] },
    failedEdit: { text: 'BC', quotes: [], attachments: [], settledUploads: [] },
    failedBaseRevision: 3,
    failedBaseText: 'A',
    failedError: new Error('offline'),
  });
  assert.equal(bothEdited.text, 'BC\n\nD');
  assert.deepEqual(bothEdited.quotes, [quoteF]);
});

test('non-send flush failure returns false without blocking subsequent edits after disk recovery and hot-pool switch back', async () => {
  const queue = createDraftWriteQueue();
  const host = {};
  let disk = { revision: 2, text: 'old', quotes: [], attachments: [] };
  let failSaves = true;
  let draftRevision = 2;
  let pendingDraft = { text: 'unsaved draft', quotes: [], attachments: [], settledUploads: [] };

  const startLocalSave = () => {
    if (pendingDraft === null) return;
    const edit = pendingDraft;
    pendingDraft = null;
    void queue.enqueue(host, 's1', {
      baseRevision: draftRevision,
      baseText: disk.text,
      edit,
      save: async (rev, nextEdit) => {
        if (failSaves) throw new Error('disk temporarily unavailable');
        disk = {
          revision: rev + 1,
          text: nextEdit.text,
          quotes: [...nextEdit.quotes],
          attachments: [...nextEdit.attachments],
        };
        return { ...disk };
      },
      savedRevision: (saved) => saved.revision,
      savedText: (saved) => saved.text,
      onSaved: (saved) => {
        draftRevision = saved.revision;
      },
    });
  };

  const runNonSendFlush = () =>
    flushQueuedDraft({
      queue,
      scope: host,
      sessionId: 's1',
      awaitReload: async () => {},
      hasPendingLocal: () => pendingDraft !== null,
      hasDirectSave: () => false,
      startLocalSave,
      awaitDirectSave: async () => {},
      restorePendingFromFailed: (retained) => {
        pendingDraft = retained;
      },
      isAlive: () => true,
      isLocked: () => false,
    });

  // Non-send flush fails cleanly and leaves failedEdit retained in queue.
  assert.equal(await runNonSendFlush(), false);
  assert.equal(queue.hasFailed(host, 's1'), true);
  assert.equal(disk.revision, 2);

  // Hot-pool switch back preserves unsaved text on same revision.
  assert.equal(
    decideDraftReload(draftRevision, disk.revision, queue.hasFailed(host, 's1')),
    'ignore',
  );

  // Disk recovers: subsequent edit and flush persist cleanly and clear queue failure.
  failSaves = false;
  pendingDraft = { text: 'unsaved draft edited', quotes: [], attachments: [], settledUploads: [] };
  assert.equal(await runNonSendFlush(), true);
  assert.equal(draftRevision, 3);
  assert.equal(disk.text, 'unsaved draft edited');
  assert.equal(queue.hasFailed(host, 's1'), false);
});
