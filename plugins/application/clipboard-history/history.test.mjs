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
  bakaPayloadForEntry,
  clearUnpinned,
  deleteEntry,
  isPinned,
  parsePinnedEntries,
  PDF_FORMAT,
  PINNED_STORAGE_KEY,
  remember,
  serializePinnedEntries,
  TEXT_FORMAT,
  textEntryTitle,
  togglePin,
  trimHistory,
} from './history.ts';
import { createClipboardStore } from './store.ts';

test('text titles collapse whitespace before the 200-unit cutoff', () => {
  for (const text of [
    '',
    '\t\n'.repeat(1_000),
    ' '.repeat(600) + 'a\r\n\tb\u00a0c ',
    'x'.repeat(199) + ' '.repeat(500) + 'end',
    'x'.repeat(199) + '😀',
    'a  b '.repeat(1_000),
  ]) {
    assert.equal(textEntryTitle(text), text.replace(/\s+/g, ' ').trim().slice(0, 200));
  }
});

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

  history = togglePin(history, 'e1', 1000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e1', 'e3', 'e2'],
  );

  history = togglePin(history, 'e2', 2000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e2', 'e1', 'e3'],
  );

  history = togglePin(history, 'e2', 3000, 20);
  assert.deepEqual(
    history.map((e) => e.id),
    ['e1', 'e3', 'e2'],
  );
  assert.equal(isPinned(history[2]), false);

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

  for (let i = 1; i <= 25; i += 1) {
    history = remember(history, textEntry(`u${i}`, `entry-${i}`, 100 + i), 20);
  }
  assert.deepEqual(
    history.filter(isPinned).map((e) => e.id),
    ['p2', 'p1'],
  );
  assert.equal(history.filter((e) => !isPinned(e)).length, 20);
  assert.equal(history[2].id, 'u25');
  assert.equal(history.at(-1).id, 'u6');

  // Byte-cap eviction drops old unpinned entries while keeping pinned entries intact.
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
});

test('re-copying an already-pinned entry preserves pin state and stable id', () => {
  let history = [textEntry('p1', 'reusable snippet', 100, { pinnedAt: 500 })];
  history = remember(history, textEntry('new-copy', 'reusable snippet', 900), 20);
  assert.equal(history.length, 1);
  assert.equal(history[0].id, 'p1');
  assert.equal(history[0].pinnedAt, 500);
  assert.equal(history[0].copiedAt, 900);
});

test('re-copying a pin only refreshes metadata that fits the total UTF-8 budget', () => {
  const pin = textEntry('p1', 'é', 300, { change: 99, pinnedAt: 500 });
  const other = textEntry('p2', 'other', 200, { pinnedAt: 400 });
  const history = [pin, other];
  const bytes = Buffer.byteLength(serializePinnedEntries(history));
  const copy = textEntry('new-copy', pin.data, 600, { change: 100, preview: 'larger' });

  assert.deepEqual(remember(history, copy, 20, undefined, bytes), history);
  assert.deepEqual(remember(history, copy, 20, undefined, bytes + 1), [
    { ...pin, change: 100, copiedAt: 600 },
    other,
  ]);
});

test('total pinned byte budget allows >50 tiny snippets and rolls back Storage.setItem quota failures cleanly', async () => {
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
    maxPinnedBytes: 420,
    now: () => 1000,
  });
  await store.ready();

  // Normal unpinned copies never write to Storage.
  store.rememberEntry(textEntry('small-1', 'alpha', 10));
  store.rememberEntry(textEntry('small-2', 'beta', 20));
  store.rememberEntry(textEntry('huge', 'Z'.repeat(500), 30));
  await store.flush();
  assert.equal(setCalls, 0);

  // Entry exceeding total budget is rejected without mutating state or calling Storage.setItem.
  assert.equal(store.togglePin('huge'), false);
  assert.equal(isPinned(store.entries().find((e) => e.id === 'huge')), false);
  assert.ok(store.failure() instanceof Error);
  assert.equal(setCalls, 0);

  // Runtime Storage.setItem quota failure rolls back the pin and does not poison subsequent pins.
  failNextSet = true;
  assert.equal(store.togglePin('small-1'), true);
  await store.flush();
  assert.equal(isPinned(store.entries().find((e) => e.id === 'small-1')), false);
  assert.match(String(store.failure()), /ERR_NSH_QUOTA_EXCEEDED/);

  assert.equal(store.togglePin('small-2'), true);
  await store.flush();
  assert.equal(isPinned(store.entries().find((e) => e.id === 'small-2')), true);
  assert.deepEqual(
    parsePinnedEntries(saved.get(PINNED_STORAGE_KEY)).map((e) => e.id),
    ['small-2'],
  );

  // Many tiny snippets well under 1 MiB are not blocked by an artificial item-count cap.
  const manySaved = new Map();
  const manyStore = createClipboardStore({
    storage: {
      getItem: async (key) => manySaved.get(key) ?? null,
      setItem: async (key, value) => {
        manySaved.set(key, value);
      },
    },
    now: () => 2000,
  });
  await manyStore.ready();
  for (let i = 1; i <= 60; i += 1) {
    manyStore.rememberEntry(textEntry(`tiny-${i}`, `s${i}`, i));
    assert.equal(manyStore.togglePin(`tiny-${i}`), true);
  }
  await manyStore.flush();
  assert.equal(manyStore.entries().filter(isPinned).length, 60);
  assert.equal(parsePinnedEntries(manySaved.get(PINNED_STORAGE_KEY)).length, 60);
});

test('a rejected pin cannot reappear after clearing history and saving the limit', async () => {
  const previous = textEntry('old', 'existing', 10, { pinnedAt: 20 });
  for (const before of [null, JSON.stringify([previous], null, 2)]) {
    const saved = new Map(before === null ? [] : [[PINNED_STORAGE_KEY, before]]);
    let fail = true;
    const storage = {
      getItem: async (key) => saved.get(key) ?? null,
      async setItem(key, value) {
        // Native storage can expose a value in memory before its flush rejects.
        saved.set(key, value);
        if (fail) {
          fail = false;
          throw new Error('flush failed');
        }
      },
      async removeItem(key) {
        saved.delete(key);
      },
    };
    const store = createClipboardStore({ storage });
    await store.ready();
    store.rememberEntry(textEntry('new', 'example', 30));
    store.togglePin('new');
    await store.flush();
    assert.match(String(store.failure()), /flush failed/);
    store.clear();
    store.setLimit(100);
    await store.flush();

    const reopened = createClipboardStore({ storage });
    await reopened.ready();
    assert.equal(reopened.limit(), 100);
    assert.deepEqual(
      reopened.entries().map((entry) => entry.id),
      before === null ? [] : ['old'],
    );
    assert.equal(await storage.getItem(PINNED_STORAGE_KEY), before);
  }
});

test('pin rollback leaves newer values alone and a failed snapshot read prevents the write', async () => {
  const newer = JSON.stringify([textEntry('other', 'another entry', 20, { pinnedAt: 30 })]);
  for (const readFails of [false, true]) {
    let raw = null;
    let unavailable = false;
    const store = createClipboardStore({
      storage: {
        async getItem() {
          if (unavailable) throw new Error('read failed');
          return raw;
        },
        async setItem() {
          raw = newer;
          throw new Error('flush failed');
        },
        async removeItem() {
          raw = null;
        },
      },
    });
    await store.ready();
    unavailable = readFails;
    store.rememberEntry(textEntry('new', 'example', 10));
    store.togglePin('new');
    await store.flush();
    assert.equal(raw, readFails ? null : newer);
    assert.match(String(store.failure()), readFails ? /read failed/ : /flush failed/);
    assert.equal(isPinned(store.entries()[0]), false);
  }
});

test('a queued pin does not reach storage through an earlier pin write', async () => {
  for (const rejected of ['A', 'B']) {
    let raw = null;
    let writes = 0;
    const store = createClipboardStore({
      storage: {
        getItem: async () => raw,
        async setItem(_, value) {
          raw = value;
          writes++;
          if (writes === (rejected === 'A' ? 1 : 2)) throw new Error('flush failed');
        },
        async removeItem() {
          raw = null;
        },
      },
    });
    await store.ready();
    for (const id of ['A', 'B']) {
      store.rememberEntry(textEntry(id, id, 10));
      store.togglePin(id);
    }
    await store.flush();
    const expected = [rejected === 'A' ? 'B' : 'A'];
    assert.deepEqual(
      store
        .entries()
        .filter(isPinned)
        .map((item) => item.id),
      expected,
    );
    assert.deepEqual(
      JSON.parse(raw).map((item) => item.id),
      expected,
    );
  }
});

test('pre-load delete of a same-content item persists to storage so it never resurrects on restart', async () => {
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

  // Before hydrate resolves, user copies and deletes content matching disk-old-id.
  store.rememberEntry(textEntry('live-new-id', 'secret-token', 500));
  store.remove('live-new-id');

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
  // Persisted storage must also reflect the deletion so a fresh launch does not resurrect it.
  assert.deepEqual(
    parsePinnedEntries(saved.get(PINNED_STORAGE_KEY)).map((e) => e.id),
    ['disk-keep-id'],
  );

  const restarted = createClipboardStore({
    storage: {
      getItem: async (key) => saved.get(key) ?? null,
      setItem: async (key, value) => {
        saved.set(key, value);
      },
    },
  });
  await restarted.ready();
  assert.deepEqual(
    restarted.entries().map((e) => e.id),
    ['disk-keep-id'],
  );
});

test('pre-load pin validates against hydrated budget without silently evicting existing disk pins', async () => {
  const pinnedGate = deferred();
  const saved = new Map();
  const existingDiskPin = textEntry('disk-existing', 'D'.repeat(200), 100, { pinnedAt: 200 });

  const store = createClipboardStore({
    storage: {
      getItem: (key) => (key === PINNED_STORAGE_KEY ? pinnedGate.promise : Promise.resolve(null)),
      setItem: async (key, value) => {
        saved.set(key, value);
      },
    },
    maxPinnedBytes: 420,
    now: () => 500,
  });

  store.rememberEntry(textEntry('live-large', 'L'.repeat(200), 300));
  store.togglePin('live-large');

  pinnedGate.resolve(JSON.stringify([existingDiskPin]));
  await store.flush();

  // Existing disk pin stays pinned; over-budget pre-load pin is rejected with an error instead of evicting it.
  assert.equal(isPinned(store.entries().find((e) => e.id === 'disk-existing')), true);
  assert.equal(isPinned(store.entries().find((e) => e.id === 'live-large')), false);
  assert.ok(store.failure() instanceof Error);
  assert.equal(saved.has(PINNED_STORAGE_KEY), false);
});

test('corrupted or unreadable persisted storage fails honestly without fake-pinning or overwriting disk', async () => {
  for (const rawStored of ['{"corrupt":true}', '[{"broken":123}]']) {
    const writes = [];
    const store = createClipboardStore({
      storage: {
        getItem: async (key) => (key === PINNED_STORAGE_KEY ? rawStored : null),
        setItem: async (key, value) => {
          writes.push({ key, value });
        },
      },
    });
    await store.ready();
    assert.ok(store.failure() instanceof Error);

    const reported = [];
    store.rememberEntry(textEntry('e1', 'hello', 100));
    assert.equal(
      store.togglePin('e1', (reason) => reported.push(reason)),
      false,
    );
    assert.equal(isPinned(store.entries().find((e) => e.id === 'e1')), false);
    // Simulating a Launcher reopen that cleared the launcher's failure banner: re-attempting
    // Pin still reports the same hydrateError reference directly rather than failing silently.
    assert.equal(
      store.togglePin('e1', (reason) => reported.push(reason)),
      false,
    );
    assert.equal(reported.length, 2);
    assert.equal(reported[0], reported[1]);
    store.remove('e1');
    store.clear();
    await store.flush();
    assert.deepEqual(
      writes.filter((w) => w.key === PINNED_STORAGE_KEY),
      [],
    );
  }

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
  rejectedStore.rememberEntry(textEntry('e2', 'world', 300));
  assert.equal(rejectedStore.togglePin('e2'), false);
  assert.equal(isPinned(rejectedStore.entries().find((e) => e.id === 'e2')), false);
  await rejectedStore.flush();
  assert.deepEqual(
    rejectedWrites.filter((w) => w.key === PINNED_STORAGE_KEY),
    [],
  );
});

test('storage errors and clipboard watcher errors stay independent', async () => {
  const saved = new Map();
  const store = createClipboardStore({
    storage: {
      getItem: async (key) => saved.get(key) ?? null,
      setItem: async (key, value) => {
        saved.set(key, value);
      },
    },
    maxPinnedBytes: 260,
    now: () => 1000,
  });
  await store.ready();

  const pollError = new Error('pasteboard unavailable');
  store.setWatcherFailure(pollError);
  assert.equal(store.failure(), pollError);

  store.rememberEntry(textEntry('ok', 'hi', 10));
  store.rememberEntry(textEntry('big', 'X'.repeat(300), 20));

  // Trigger a storage budget failure, then succeed on a smaller pin: watcher error must remain intact.
  assert.equal(store.togglePin('big'), false);
  assert.notEqual(store.failure(), pollError);
  assert.equal(store.togglePin('ok'), true);
  await store.flush();
  assert.equal(store.failure(), pollError);

  store.setWatcherFailure(null);
  assert.equal(store.failure(), null);
});

test('pinned persistence serializes only pinned entries and clearUnpinned preserves pinned items', async () => {
  const history = [
    textEntry('p1', 'keep me', 100, { pinnedAt: 500 }),
    textEntry('u1', 'private transient secret', 200),
  ];

  const serialized = serializePinnedEntries(history);
  assert.ok(serialized.includes('keep me'));
  assert.ok(!serialized.includes('private transient secret'));
  assert.deepEqual(
    clearUnpinned(history).map((e) => e.id),
    ['p1'],
  );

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
  store.clear();
  await store.flush();
  assert.deepEqual(
    store.entries().map((e) => e.id),
    ['p1'],
  );
  assert.equal(pinnedWrites, 0);
});

test('deleteEntry removes single entries cleanly including the final remaining item', () => {
  const initial = [
    textEntry('p1', 'pinned', 100, { pinnedAt: 500 }),
    textEntry('u1', 'recent', 200),
  ];
  assert.equal(deleteEntry(initial, 'missing'), initial);
  assert.deepEqual(
    deleteEntry(initial, 'p1').map((e) => e.id),
    ['u1'],
  );
  assert.deepEqual(deleteEntry(deleteEntry(initial, 'p1'), 'u1'), []);
});

test('bakaPayloadForEntry preserves leading code indentation and decodes binary images/PDFs', () => {
  assert.equal(bakaPayloadForEntry(textEntry('blank', '   \n\t  ', 1)), null);

  const indentedCode = '    def greet():\n        return "hi"';
  assert.deepEqual(bakaPayloadForEntry(textEntry('code', indentedCode, 2)), {
    kind: 'text',
    text: indentedCode,
  });

  const pngPayload = bakaPayloadForEntry({
    id: 'img1',
    change: 3,
    copiedAt: 3,
    format: 'public.png',
    data: 'iVBORw0K',
    paths: [],
  });
  assert.equal(pngPayload?.kind, 'binary');
  assert.equal(pngPayload?.name, 'clipboard-image.png');
  assert.equal(pngPayload?.mime, 'image/png');
  assert.deepEqual(pngPayload?.data, new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]));

  assert.equal(
    bakaPayloadForEntry({
      id: 'pdf-bad',
      change: 4,
      copiedAt: 4,
      format: PDF_FORMAT,
      data: '!!!invalid!!!',
      paths: [],
    }),
    null,
  );
});
