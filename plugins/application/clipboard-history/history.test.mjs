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
  botPayloadForEntry,
  canSendEntryToBot,
  checkPinnedBudget,
  clearUnpinned,
  decodeBase64,
  deleteEntry,
  isPinned,
  mergePinnedEntries,
  parsePinnedEntries,
  PDF_FORMAT,
  PINNED_STORAGE_KEY,
  remember,
  serializePinnedEntries,
  TEXT_FORMAT,
  togglePin,
  touchesPinnedEntry,
  trimHistory,
  utf8ByteLength,
} from './history.ts';
import { createClipboardStore } from './store.ts';
import { sendClipboardEntryToBot } from './bot.ts';

function textEntry(id, text, copiedAt, extra = {}) {
  return {
    id,
    change: copiedAt,
    copiedAt,
    format: TEXT_FORMAT,
    data: text,
    paths: [],
    ...extra,
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('togglePin places pinned entries ahead of normal history and unpinning restores chronological order', () => {
  let history = [
    textEntry('e3', 'third', 300),
    textEntry('e2', 'second', 200),
    textEntry('e1', 'first', 100),
  ];

  // Pin oldest entry: moves to top ahead of newer entries.
  history = togglePin(history, 'e1', 1000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e1', 'e3', 'e2'],
  );
  assert.equal(isPinned(history[0]), true);

  // Pin second entry later: newer pinnedAt sorts first inside pinned group.
  history = togglePin(history, 'e2', 2000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e2', 'e1', 'e3'],
  );

  // Unpinning e2 returns it to its chronological slot (after e3=300, before any older items).
  history = togglePin(history, 'e2', 3000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e1', 'e3', 'e2'],
  );
  assert.equal(isPinned(history[2]), false);

  // Unpinning e1 restores strict chronological order by copiedAt descending.
  history = togglePin(history, 'e1', 4000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e3', 'e2', 'e1'],
  );
});

test('automatic eviction by count, byte budget, and limit reduction never deletes pinned entries while enforcing pinned upper bounds', () => {
  let history = [
    textEntry('p1', 'pinned-alpha', 10, { pinnedAt: 500 }),
    textEntry('p2', 'pinned-beta', 20, { pinnedAt: 600 }),
  ];

  // Add 25 unpinned entries with limit = 20: all 2 pinned survive alongside newest 20 unpinned.
  for (let i = 1; i <= 25; i += 1) {
    history = remember(history, textEntry(`u${i}`, `entry-${i}`, 100 + i), 20);
  }
  assert.equal(history.filter(isPinned).length, 2);
  assert.deepEqual(
    history.filter(isPinned).map((e) => e.id),
    ['p2', 'p1'],
  );
  assert.equal(history.filter((e) => !isPinned(e)).length, 20);
  assert.equal(history[2].id, 'u25');
  assert.equal(history.at(-1).id, 'u6');

  // Byte-cap eviction drops old unpinned entries but preserves pinned entries within pinned budget.
  const largePinned = textEntry('p-big', 'X'.repeat(500), 1, { pinnedAt: 900 });
  const byteTrimmed = trimHistory(
    [largePinned, textEntry('u-new', 'A'.repeat(20), 200), textEntry('u-old', 'B'.repeat(20), 100)],
    20,
    50,
  );
  assert.deepEqual(
    byteTrimmed.map((e) => e.id),
    ['p-big', 'u-new'],
  );

  // Explicit pinned budget bounds pinned entries by count, entry size, and total UTF-8 size.
  const tightBudget = { maxEntries: 2, maxEntryBytes: 220, maxTotalBytes: 380 };
  assert.equal(
    checkPinnedBudget(
      [
        textEntry('a', '1', 1, { pinnedAt: 1 }),
        textEntry('b', '2', 2, { pinnedAt: 2 }),
        textEntry('c', '3', 3, { pinnedAt: 3 }),
      ],
      'c',
      tightBudget,
    ).reason,
    'count',
  );
  assert.equal(
    checkPinnedBudget([textEntry('big', '中'.repeat(100), 1, { pinnedAt: 1 })], 'big', tightBudget)
      .reason,
    'entry_too_large',
  );
  assert.equal(utf8ByteLength('中'), 3);
  assert.equal(utf8ByteLength('😀'), 4);

  const boundedPinned = trimHistory(
    [
      textEntry('p-newest', 'ok-1', 1, { pinnedAt: 300 }),
      textEntry('p-mid', 'ok-2', 2, { pinnedAt: 200 }),
      textEntry('p-oldest', 'ok-3', 3, { pinnedAt: 100 }),
    ],
    20,
    undefined,
    tightBudget,
  );
  assert.deepEqual(
    boundedPinned.map((e) => e.id),
    ['p-newest', 'p-mid'],
  );
});

test('re-copying an already-pinned entry preserves pin state, stable id, and skips serialization on unpinned copies', () => {
  let history = [textEntry('p1', 'reusable snippet', 100, { pinnedAt: 500 })];
  assert.equal(touchesPinnedEntry(history, textEntry('x', 'reusable snippet', 900)), true);
  assert.equal(touchesPinnedEntry(history, textEntry('y', 'other unpinned', 901)), false);

  history = remember(history, textEntry('new-copy', 'reusable snippet', 900), 20);
  assert.equal(history.length, 1);
  assert.equal(history[0].id, 'p1');
  assert.equal(history[0].pinnedAt, 500);
  assert.equal(history[0].copiedAt, 900);
});

test('pinned storage budget enforcement and Storage.setItem quota rollback keep subsequent saves healthy', async () => {
  const saved = new Map();
  let failNextSet = false;
  let setCalls = 0;

  const store = createClipboardStore({
    storage: {
      getItem: async (key) => saved.get(key) ?? null,
      setItem: async (key, value) => {
        setCalls += 1;
        if (failNextSet) {
          failNextSet = false;
          throw new Error('ERR_NSH_QUOTA_EXCEEDED');
        }
        saved.set(key, value);
      },
    },
    budget: { maxEntries: 2, maxEntryBytes: 240, maxTotalBytes: 420 },
    now: () => 1000,
  });
  await store.ready();

  // Normal unpinned copies never touch Storage.setItem.
  store.rememberEntry(textEntry('small-1', 'alpha', 10));
  store.rememberEntry(textEntry('small-2', 'beta', 20));
  store.rememberEntry(textEntry('huge', 'Z'.repeat(300), 30));
  await store.flush();
  assert.equal(setCalls, 0);

  // Oversized entry is rejected before mutating state or calling Storage.setItem.
  assert.equal(store.togglePin('huge'), false);
  assert.equal(isPinned(store.entries().find((e) => e.id === 'huge')), false);
  assert.ok(store.failure() instanceof Error);
  assert.equal(setCalls, 0);

  // Runtime Storage.setItem quota failure rolls back the failed pin and does not poison later pins.
  failNextSet = true;
  assert.equal(store.togglePin('small-1'), true);
  await store.flush();
  assert.equal(isPinned(store.entries().find((e) => e.id === 'small-1')), false);
  assert.match(String(store.failure()), /ERR_NSH_QUOTA_EXCEEDED/);

  // Subsequent small pin succeeds cleanly after rollback.
  assert.equal(store.togglePin('small-2'), true);
  await store.flush();
  assert.equal(isPinned(store.entries().find((e) => e.id === 'small-2')), true);
  assert.equal(parsePinnedEntries(saved.get(PINNED_STORAGE_KEY)).map((e) => e.id)[0], 'small-2');
});

test('corrupted or unreadable persisted pinned storage enters failed state and is never silently overwritten', async () => {
  const writes = [];
  const corruptStore = createClipboardStore({
    storage: {
      getItem: async (key) => (key === PINNED_STORAGE_KEY ? '{"corrupt":true}' : null),
      setItem: async (key, value) => {
        writes.push({ key, value });
      },
    },
  });
  await corruptStore.ready();
  assert.equal(corruptStore.pinnedState(), 'failed');
  assert.ok(corruptStore.failure() instanceof Error);

  // Later pin/unpin/remove/clear operations must NOT overwrite damaged storage on disk.
  corruptStore.rememberEntry(textEntry('e1', 'hello', 100));
  corruptStore.togglePin('e1');
  corruptStore.rememberEntry(textEntry('e1-dup', 'hello', 200));
  corruptStore.remove('e1');
  corruptStore.clear();
  await corruptStore.flush();
  assert.deepEqual(
    writes.filter((w) => w.key === PINNED_STORAGE_KEY),
    [],
  );

  // Same protection when Storage.getItem rejects outright.
  const rejectedWrites = [];
  const rejectedStore = createClipboardStore({
    storage: {
      getItem: async () => {
        throw new Error('disk io error');
      },
      setItem: async (key, value) => {
        rejectedWrites.push({ key, value });
      },
    },
  });
  await rejectedStore.ready();
  assert.equal(rejectedStore.pinnedState(), 'failed');
  rejectedStore.rememberEntry(textEntry('e2', 'world', 300));
  rejectedStore.togglePin('e2');
  await rejectedStore.flush();
  assert.deepEqual(
    rejectedWrites.filter((w) => w.key === PINNED_STORAGE_KEY),
    [],
  );
});

test('pre-load copy and delete tombstones match by content so persisted pinned items cannot resurrect', async () => {
  const pinnedGate = deferred();
  const saved = new Map();

  const store = createClipboardStore({
    storage: {
      getItem: (key) => (key === PINNED_STORAGE_KEY ? pinnedGate.promise : Promise.resolve(null)),
      setItem: async (key, value) => {
        saved.set(key, value);
      },
    },
  });

  // Before hydrate completes, user copies and deletes an item with the same content as disk p-old.
  store.rememberEntry(textEntry('live-new-id', 'secret-token', 500));
  store.remove('live-new-id');

  // Disk hydrate resolves with old id 'disk-old-id' and the same content, plus another pinned item.
  pinnedGate.resolve(
    JSON.stringify([
      textEntry('disk-old-id', 'secret-token', 100, { pinnedAt: 200 }),
      textEntry('disk-keep-id', 'keep-me', 110, { pinnedAt: 250 }),
    ]),
  );
  await store.flush();

  assert.deepEqual(
    store.entries().map((e) => e.id),
    ['disk-keep-id'],
  );
});

test('pinned persistence serializes only pinned entries and clearUnpinned preserves pinned items', async () => {
  const history = [
    textEntry('p1', 'keep me', 100, { pinnedAt: 500 }),
    textEntry('u1', 'private transient secret', 200),
  ];

  const serialized = serializePinnedEntries(history);
  assert.ok(serialized.includes('keep me'));
  assert.ok(!serialized.includes('private transient secret'));

  const parsed = parsePinnedEntries(serialized);
  assert.deepEqual(
    parsed.map((e) => e.id),
    ['p1'],
  );

  assert.deepEqual(
    clearUnpinned(history).map((e) => e.id),
    ['p1'],
  );

  // Store clear() clears only unpinned items and leaves persisted pinned storage untouched.
  const saved = new Map([[PINNED_STORAGE_KEY, serialized]]);
  let pinnedWrites = 0;
  const store = createClipboardStore({
    storage: {
      getItem: async (key) => saved.get(key) ?? null,
      setItem: async (key, value) => {
        if (key === PINNED_STORAGE_KEY) pinnedWrites += 1;
        saved.set(key, value);
      },
    },
  });
  await store.ready();
  store.rememberEntry(textEntry('u2', 'transient', 300));
  assert.equal(store.entries().length, 2);

  store.clear();
  await store.flush();
  assert.deepEqual(
    store.entries().map((e) => e.id),
    ['p1'],
  );
  assert.equal(pinnedWrites, 0);
});

test('mergePinnedEntries honors both id and content tombstones and promotes matching live copies', () => {
  const loaded = [
    textEntry('p1', 'keep me', 100, { pinnedAt: 500 }),
    textEntry('p2', 'deleted by id', 110, { pinnedAt: 600 }),
    textEntry('p3', 'deleted by content', 115, { pinnedAt: 650 }),
    textEntry('p4', 'copied again before load', 120, { pinnedAt: 700 }),
  ];
  const live = [textEntry('live-4', 'copied again before load', 900)];
  const merged = mergePinnedEntries(live, loaded, 20, {
    ids: new Set(['p2']),
    entries: [textEntry('other-id', 'deleted by content', 800)],
  });
  assert.deepEqual(
    merged.map((e) => ({ data: e.data, pinned: isPinned(e) })),
    [
      { data: 'copied again before load', pinned: true },
      { data: 'keep me', pinned: true },
    ],
  );
});

test('deleteEntry removes single entries cleanly including the final remaining item', () => {
  const initial = [
    textEntry('p1', 'pinned', 100, { pinnedAt: 500 }),
    textEntry('u1', 'recent', 200),
  ];
  assert.equal(deleteEntry(initial, 'missing'), initial);

  const afterFirst = deleteEntry(initial, 'p1');
  assert.deepEqual(
    afterFirst.map((e) => e.id),
    ['u1'],
  );

  const afterLast = deleteEntry(afterFirst, 'u1');
  assert.deepEqual(afterLast, []);
});

test('canSendEntryToBot avoids base64 decoding on hot path while sendClipboardEntryToBot always stages drafts without auto-sending', async () => {
  // Lightweight predicate matches eligible formats without decoding binary payloads.
  assert.equal(canSendEntryToBot(textEntry('blank', '   \n\t  ', 1)), false);
  assert.equal(canSendEntryToBot(textEntry('ok', 'hello', 2)), true);
  assert.equal(
    canSendEntryToBot({
      id: 'bad-b64',
      change: 3,
      copiedAt: 3,
      format: 'public.png',
      data: 'not-base64',
      paths: [],
    }),
    true,
  );
  assert.equal(
    canSendEntryToBot({
      id: 'unsupported',
      change: 4,
      copiedAt: 4,
      format: 'public.rtf',
      data: 'abc',
      paths: [],
    }),
    false,
  );
  assert.equal(botPayloadForEntry(textEntry('blank', '   \n\t  ', 1)), null);

  // Text entry opens Maka Bot with draftMessage (never initialMessage -> never auto-sends to LLM).
  const opened = [];
  const textOk = await sendClipboardEntryToBot(textEntry('t1', '  explain this error  ', 10), {
    isActive: () => true,
    openBotSession: async () => 'bot-session-1',
    openSession: async (sessionId, options) => {
      opened.push({ sessionId, options });
      return true;
    },
    beginIntake: () => {
      throw new Error('text entries must not invoke attachment intake');
    },
  });
  assert.equal(textOk, true);
  assert.deepEqual(opened, [
    {
      sessionId: 'bot-session-1',
      options: {
        target: 'launcher',
        draftMessage: 'explain this error',
      },
    },
  ]);

  // Binary image entry decodes base64 and stages via ScopedHost beginIntake before opening Maka Bot.
  const pngBytes = decodeBase64('iVBORw0K');
  assert.deepEqual(pngBytes, new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]));

  const intakes = [];
  let intakeClosed = false;
  opened.length = 0;
  const imgEntry = {
    id: 'img1',
    change: 2,
    copiedAt: 20,
    format: 'public.png',
    data: 'iVBORw0K',
    paths: [],
  };
  const imgOk = await sendClipboardEntryToBot(imgEntry, {
    isActive: () => true,
    openBotSession: async () => 'bot-session-1',
    openSession: async (sessionId, options) => {
      opened.push({ sessionId, options });
      return true;
    },
    beginIntake: (sessionId, input) => {
      intakes.push({ sessionId, input });
      const updates = [
        { operationId: 'op-1', kind: 'uploading', name: 'clipboard-image.png' },
        { operationId: 'op-1', kind: 'complete', name: 'clipboard-image.png' },
        null,
      ];
      return {
        next: async () => updates.shift() ?? null,
        close: () => {
          intakeClosed = true;
        },
      };
    },
  });
  assert.equal(imgOk, true);
  assert.equal(intakeClosed, true);
  assert.equal(intakes.length, 1);
  assert.equal(intakes[0].sessionId, 'bot-session-1');
  assert.equal(intakes[0].input.kind, 'paste');
  assert.equal(intakes[0].input.files[0].name, 'clipboard-image.png');
  assert.equal(intakes[0].input.files[0].mime, 'image/png');
  assert.deepEqual(intakes[0].input.files[0].data, pngBytes);
  assert.deepEqual(opened, [{ sessionId: 'bot-session-1', options: { target: 'launcher' } }]);

  // Directory file paste that yields text fallback also stages into draftMessage (never auto-sends).
  opened.length = 0;
  const dirEntry = {
    id: 'dir1',
    change: 3,
    copiedAt: 30,
    format: 'public.file-url',
    data: '',
    paths: ['/tmp/my-folder'],
  };
  await sendClipboardEntryToBot(dirEntry, {
    isActive: () => true,
    openBotSession: async () => 'bot-session-1',
    openSession: async (sessionId, options) => {
      opened.push({ sessionId, options });
      return true;
    },
    beginIntake: () => {
      const updates = [{ kind: 'text', text: '/tmp/my-folder' }, null];
      return {
        next: async () => updates.shift() ?? null,
        close: () => {},
      };
    },
  });
  assert.deepEqual(opened, [
    {
      sessionId: 'bot-session-1',
      options: {
        target: 'launcher',
        draftMessage: '/tmp/my-folder',
      },
    },
  ]);

  // Intake failure surfaces error, closes stream, and never opens session.
  opened.length = 0;
  let failedClosed = false;
  const pdfEntry = {
    id: 'pdf1',
    change: 4,
    copiedAt: 40,
    format: PDF_FORMAT,
    data: 'JVBERi0x',
    paths: [],
  };
  await assert.rejects(
    () =>
      sendClipboardEntryToBot(pdfEntry, {
        isActive: () => true,
        openBotSession: async () => 'bot-session-1',
        openSession: async (sessionId, options) => {
          opened.push({ sessionId, options });
          return true;
        },
        beginIntake: () => ({
          next: async () => ({ kind: 'failed', error: 'Attachment exceeds limit' }),
          close: () => {
            failedClosed = true;
          },
        }),
      }),
    /Attachment exceeds limit/,
  );
  assert.equal(failedClosed, true);
  assert.deepEqual(opened, []);

  // Dismissal while awaiting openBotSession aborts cleanly without opening a session.
  let visible = true;
  const aborted = await sendClipboardEntryToBot(textEntry('t2', 'hello', 50), {
    isActive: () => visible,
    openBotSession: async () => {
      visible = false;
      return 'bot-session-1';
    },
    openSession: async () => {
      throw new Error('must not open session after launcher closed');
    },
    beginIntake: () => {
      throw new Error('unused');
    },
  });
  assert.equal(aborted, false);
});
