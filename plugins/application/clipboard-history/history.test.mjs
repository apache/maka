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
  decodeBase64,
  deleteEntry,
  isPinned,
  mergePinnedEntries,
  parsePinnedEntries,
  PDF_FORMAT,
  remember,
  serializePinnedEntries,
  TEXT_FORMAT,
  togglePin,
  trimHistory,
} from './history.ts';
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

test('automatic eviction by count, byte budget, and limit reduction never deletes pinned entries', () => {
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

  // Byte-cap eviction drops old unpinned entries but preserves large pinned entries.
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

  // Lowering configured limit from 50 to 20 keeps pinned items intact.
  const lowered = trimHistory(history, 20);
  assert.deepEqual(
    lowered.filter(isPinned).map((e) => e.id),
    ['p2', 'p1'],
  );
});

test('re-copying an already-pinned entry preserves pin state and stable id', () => {
  let history = [textEntry('p1', 'reusable snippet', 100, { pinnedAt: 500 })];
  history = remember(history, textEntry('new-copy', 'reusable snippet', 900), 20);
  assert.equal(history.length, 1);
  assert.equal(history[0].id, 'p1');
  assert.equal(history[0].pinnedAt, 500);
  assert.equal(history[0].copiedAt, 900);
});

test('pinned persistence serializes only pinned entries, rejects damaged JSON, and honors pre-load tombstones', () => {
  const history = [
    textEntry('p1', 'keep me', 100, { pinnedAt: 500 }),
    textEntry('u1', 'private transient secret', 200),
  ];

  const serialized = serializePinnedEntries(history);
  assert.ok(serialized.includes('keep me'));
  assert.ok(!serialized.includes('private transient secret'));

  const parsed = parsePinnedEntries(serialized);
  assert.equal(parsed.length, 1);
  assert.equal(parsed[0].id, 'p1');
  assert.equal(parsed[0].pinnedAt, 500);

  assert.throws(() => parsePinnedEntries('{"not":"an-array"}'));
  assert.throws(() => parsePinnedEntries('not valid json'));

  // Merging respects pre-load delete/unpin tombstones and promotes matching live copies.
  const loaded = [
    textEntry('p1', 'keep me', 100, { pinnedAt: 500 }),
    textEntry('p2', 'deleted before load', 110, { pinnedAt: 600 }),
    textEntry('p3', 'copied again before load', 120, { pinnedAt: 700 }),
  ];
  const live = [textEntry('live-3', 'copied again before load', 900)];
  const merged = mergePinnedEntries(live, loaded, 20, new Set(['p2']));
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

test('botPayloadForEntry and sendClipboardEntryToBot reuse standard openBot + launcher session and intake bridges', async () => {
  // Whitespace-only text is not eligible to send.
  assert.equal(botPayloadForEntry(textEntry('blank', '   \n\t  ', 1)), null);

  // Text entry opens Maka Bot in launcher with preserveDraft: true (matching quick-chat bot alias).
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
        initialMessage: 'explain this error',
        preserveDraft: true,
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

  // Directory file paste that yields text fallback forwards it via initialMessage + preserveDraft.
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
        initialMessage: '/tmp/my-folder',
        preserveDraft: true,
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
