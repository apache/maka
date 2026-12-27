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
import { createNavigationGuard, stageBakaDraft } from '../app/quick-baka-draft.ts';

function makeHarness(initialDraft = { revision: 1, text: '', attachments: [], quotes: [] }) {
  const savedDrafts = [];
  const openedSessions = [];
  const partialFailures = [];
  const intakes = [];
  let active = true;
  let vacateResult = true;
  let nextStreamFactory = () => {
    throw new Error('unexpected beginIntake call');
  };

  return {
    savedDrafts,
    openedSessions,
    partialFailures,
    intakes,
    setActive(value) {
      active = value;
    },
    setVacateResult(value) {
      vacateResult = value;
    },
    setIntake(factory) {
      nextStreamFactory = factory;
    },
    deps: {
      isActive: () => active,
      openBakaSession: async () => 'baka-session-1',
      vacate: async () => vacateResult,
      loadDraft: async () => initialDraft,
      saveDraft: async (sessionId, revision, edit) => {
        savedDrafts.push({ sessionId, revision, edit });
      },
      beginIntake: (sessionId, input) => {
        intakes.push({ sessionId, input });
        return nextStreamFactory(sessionId, input);
      },
      open: (sessionId) => {
        openedSessions.push(sessionId);
        return true;
      },
      onPartialFailure: (failed) => {
        partialFailures.push(failed);
      },
    },
  };
}

test('stageBakaDraft stages indented text into composer draft without auto-sending and preserves existing draft', async () => {
  const indented = '    const x = 1;\n    return x;';

  // Empty draft: writes exact indented text and opens Maka Baka without auto-sending.
  const empty = makeHarness({ revision: 3, text: '', attachments: [], quotes: [] });
  assert.equal(await stageBakaDraft({ kind: 'text', text: indented }, empty.deps), true);
  assert.deepEqual(empty.savedDrafts, [
    {
      sessionId: 'baka-session-1',
      revision: 3,
      edit: { text: indented, attachments: [], quotes: [] },
    },
  ]);
  assert.deepEqual(empty.openedSessions, ['baka-session-1']);

  // Existing draft: appends with a blank line while preserving existing attachments and quotes.
  const existingAttachment = {
    id: 'att-1',
    name: 'notes.txt',
    mimeType: 'text/plain',
    bytes: 12,
  };
  const withDraft = makeHarness({
    revision: 7,
    text: 'Please review:',
    attachments: [existingAttachment],
    quotes: [],
  });
  assert.equal(await stageBakaDraft({ kind: 'text', text: indented }, withDraft.deps), true);
  assert.equal(withDraft.savedDrafts[0].edit.text, `Please review:\n\n${indented}`);
  assert.deepEqual(withDraft.savedDrafts[0].edit.attachments, [existingAttachment]);
  assert.deepEqual(withDraft.openedSessions, ['baka-session-1']);

  // Whitespace-only text does nothing.
  const blank = makeHarness();
  assert.equal(await stageBakaDraft({ kind: 'text', text: '   \n\t  ' }, blank.deps), false);
  assert.deepEqual(blank.openedSessions, []);
});

test('stageBakaDraft drains multi-file intake completely on partial failure, opens Maka Baka, and reports failed files', async () => {
  const harness = makeHarness();
  let drainedAll = false;
  let closed = false;
  harness.setIntake(() => {
    const events = [
      { operationId: 'op-1', kind: 'uploading', name: 'bad.bin' },
      { operationId: 'op-1', kind: 'failed', name: 'bad.bin', error: 'File too large' },
      { operationId: 'op-2', kind: 'uploading', name: 'good.png' },
      { operationId: 'op-2', kind: 'complete', name: 'good.png' },
      null,
    ];
    return {
      next: async () => {
        const next = events.shift() ?? null;
        if (next === null) drainedAll = true;
        return next;
      },
      close: () => {
        closed = true;
      },
    };
  });

  const opened = await stageBakaDraft(
    { kind: 'files', paths: ['/tmp/bad.bin', '/tmp/good.png'] },
    harness.deps,
  );
  assert.equal(opened, true);
  assert.equal(drainedAll, true);
  assert.equal(closed, true);
  assert.deepEqual(harness.openedSessions, ['baka-session-1']);
  assert.deepEqual(harness.partialFailures, [[{ name: 'bad.bin', error: 'File too large' }]]);
});

test('stageBakaDraft aborts without opening Maka Baka when every file in intake fails', async () => {
  const harness = makeHarness();
  let closed = false;
  harness.setIntake(() => {
    const events = [
      { operationId: 'op-1', kind: 'failed', name: 'a.pdf', error: 'Permission denied' },
      { operationId: 'op-2', kind: 'failed', name: 'b.pdf', error: 'Not found' },
      null,
    ];
    return {
      next: async () => events.shift() ?? null,
      close: () => {
        closed = true;
      },
    };
  });

  await assert.rejects(
    () => stageBakaDraft({ kind: 'files', paths: ['/tmp/a.pdf', '/tmp/b.pdf'] }, harness.deps),
    /a.pdf: Permission denied; b.pdf: Not found/,
  );
  assert.equal(closed, true);
  assert.deepEqual(harness.openedSessions, []);
  assert.deepEqual(harness.partialFailures, []);
});

test('stageBakaDraft stages directory text fallback into draft and respects vacate/dismissal guards', async () => {
  const dirHarness = makeHarness({ revision: 2, text: '', attachments: [], quotes: [] });
  dirHarness.setIntake(() => {
    const events = [{ kind: 'text', text: '/tmp/project-dir' }, null];
    return {
      next: async () => events.shift() ?? null,
      close: () => {},
    };
  });
  assert.equal(
    await stageBakaDraft({ kind: 'files', paths: ['/tmp/project-dir'] }, dirHarness.deps),
    true,
  );
  assert.equal(dirHarness.savedDrafts[0].edit.text, '/tmp/project-dir');
  assert.deepEqual(dirHarness.openedSessions, ['baka-session-1']);

  // Refused vacate aborts before touching draft or intake.
  const refused = makeHarness();
  refused.setVacateResult(false);
  assert.equal(await stageBakaDraft({ kind: 'text', text: 'hello' }, refused.deps), false);
  assert.deepEqual(refused.savedDrafts, []);
  assert.deepEqual(refused.openedSessions, []);

  // Launcher closed while opening Baka aborts cleanly.
  const dismissed = makeHarness();
  dismissed.deps.openBakaSession = async () => {
    dismissed.setActive(false);
    return 'baka-session-1';
  };
  assert.equal(await stageBakaDraft({ kind: 'text', text: 'hello' }, dismissed.deps), false);
  assert.deepEqual(dismissed.savedDrafts, []);
  assert.deepEqual(dismissed.openedSessions, []);
});

test('closing and reopening Launcher during an in-flight upload never blocks new tools or hijacks the new window', async () => {
  const navigation = createNavigationGuard();
  let launcherOpen = true;
  const openedSessions = [];
  const partialFailures = [];

  let releaseOldUpload;
  const oldUploadGate = new Promise((resolve) => {
    releaseOldUpload = resolve;
  });

  const runStage = async (draft, beginIntake) => {
    const lease = navigation.acquire();
    if (!lease) return false;
    try {
      return await stageBakaDraft(draft, {
        isActive: () => lease.isCurrent() && launcherOpen,
        openBakaSession: async () => 'baka-session-1',
        vacate: async () => true,
        loadDraft: async () => ({ revision: 1, text: '', attachments: [], quotes: [] }),
        saveDraft: async () => {},
        beginIntake,
        open: (sessionId) => {
          openedSessions.push(sessionId);
          return true;
        },
        onPartialFailure: (failed) => partialFailures.push(failed),
      });
    } finally {
      lease.release();
    }
  };

  // Cycle 1: start slow multi-file upload.
  navigation.bump();
  const staleTask = runStage({ kind: 'files', paths: ['/tmp/slow.png'] }, () => {
    let step = 0;
    return {
      next: async () => {
        if (step === 0) {
          step = 1;
          await oldUploadGate;
          return { operationId: 'op-old', kind: 'complete', name: 'slow.png' };
        }
        return null;
      },
      close: () => {},
    };
  });

  // Concurrent call in the SAME open cycle is blocked by the generation guard.
  assert.equal(
    await runStage({ kind: 'text', text: 'duplicate-click' }, () => {
      throw new Error('unused');
    }),
    false,
  );

  // User dismisses QuickLauncher and reopens it (advancing generation twice).
  launcherOpen = false;
  navigation.bump();
  launcherOpen = true;
  navigation.bump();

  // New cycle must NOT be blocked by the still-in-flight stale upload from cycle 1.
  const newLease = navigation.acquire();
  assert.notEqual(newLease, null);
  assert.equal(newLease.isCurrent(), true);

  // Now the stale upload finishes while the new Launcher window is open and holding newLease.
  releaseOldUpload();
  assert.equal(await staleTask, false);
  // Stale task must NOT hijack the new window or emit partial-failure noise or clear newLease.
  assert.deepEqual(openedSessions, []);
  assert.deepEqual(partialFailures, []);
  assert.equal(navigation.acquire(), null);

  newLease.release();
  assert.equal(
    await runStage({ kind: 'text', text: 'fresh-session-draft' }, () => {
      throw new Error('unused');
    }),
    true,
  );
  assert.deepEqual(openedSessions, ['baka-session-1']);
});
