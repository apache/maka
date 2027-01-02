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
  createSessionScrollPositionStore,
  isMissingHistoryAnchorError,
  isTransientHistoryReadError,
  needsPrefixFillForRestore,
  parseSessionReadingPosition,
  resolveConversationRestoreTarget,
} from '../app/sessionScrollPositionCore.ts';

function createMemoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  let writes = 0;
  let removes = 0;
  return {
    data,
    writes: () => writes,
    removes: () => removes,
    async getItem(key) {
      return data.get(key) ?? null;
    },
    async setItem(key, value) {
      writes += 1;
      data.set(key, value);
    },
    async removeItem(key) {
      removes += 1;
      data.delete(key);
    },
  };
}

test('store isolates conversation and room positions, persists trajectory mode, and skips redundant writes', async () => {
  const storage = createMemoryStorage();
  const store = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });

  const convPos = {
    kind: 'conversation',
    reading: 'trajectory',
    anchor: {
      position: { kind: 'live', sequence: 42, fact: 'f-42', itemIndex: 0 },
      field: 'body',
    },
    entryKey: 'trajectory/record/r-42',
    turnKey: 'turn-3',
    offset: 128.334,
    fragmentOffset: 0,
    nearTail: true,
  };
  const roomPos = {
    kind: 'room',
    messageId: 'm_10',
    offset: 54.25,
    nearTail: false,
  };

  assert.equal(store.set('s-conv', convPos), true);
  assert.equal(store.set('s-room', roomPos), true);
  await store.whenIdle();
  const writesAfterInitial = storage.writes();

  assert.deepEqual(await store.loadConversation('s-conv'), { ...convPos, offset: 128.33 });
  assert.equal(await store.loadRoom('s-conv'), null);
  assert.deepEqual(await store.loadRoom('s-room'), roomPos);
  assert.equal(await store.loadConversation('s-room'), null);

  assert.equal(store.set('s-conv', { ...convPos, offset: 128.331 }), false);
  await store.whenIdle();
  assert.equal(storage.writes(), writesAfterInitial);

  assert.equal(store.clear('s-conv'), true);
  assert.equal(store.clear('s-conv'), false);
  await store.whenIdle();
  assert.equal(await store.loadConversation('s-conv'), null);

  const reloaded = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });
  assert.equal(reloaded.isKnown('s-conv'), false);
  assert.equal(await reloaded.loadConversation('s-conv'), null);
  assert.equal(reloaded.isKnown('s-conv'), true);
  assert.deepEqual(await reloaded.loadRoom('s-room'), roomPos);
  assert.equal(reloaded.isKnown('s-room'), true);

  const memoryOnly = createSessionScrollPositionStore(null);
  assert.equal(memoryOnly.isKnown('never-loaded'), true);
});

test('per-session storage keys prevent concurrent tabs from clobbering each other and observe fresh cross-tab updates', async () => {
  const storage = createMemoryStorage();
  const tabA = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });
  const tabB = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });

  assert.equal(await tabA.loadRoom('session-X'), null);

  tabA.set('session-A', { kind: 'room', messageId: 'm-a', offset: 15, nearTail: true });
  tabB.set('session-B', { kind: 'room', messageId: 'm-b', offset: 30, nearTail: false });
  tabB.set('session-X', { kind: 'room', messageId: 'm-x', offset: 88, nearTail: false });
  await Promise.all([tabA.whenIdle(), tabB.whenIdle()]);

  assert.deepEqual(await tabA.loadRoom('session-X'), {
    kind: 'room',
    messageId: 'm-x',
    offset: 88,
    nearTail: false,
  });

  const fresh = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });
  assert.deepEqual(await fresh.loadRoom('session-A'), {
    kind: 'room',
    messageId: 'm-a',
    offset: 15,
    nearTail: true,
  });
  assert.deepEqual(await fresh.loadRoom('session-B'), {
    kind: 'room',
    messageId: 'm-b',
    offset: 30,
    nearTail: false,
  });
});

test('write queue does not drop clear or set issued right as the previous worker drains', async () => {
  const storage = createMemoryStorage();
  const store = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });

  store.set('session-A', { kind: 'room', messageId: 'm-1', offset: 24, nearTail: true });
  await store.loadRoom('session-A');
  store.clear('session-A');
  await store.whenIdle();

  const reloaded = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });
  assert.equal(await reloaded.loadRoom('session-A'), null);
});

test('clear before any read removes persisted entry so it never resurrects after reload', async () => {
  const storage = createMemoryStorage({
    'scroll.session-A': JSON.stringify({
      kind: 'room',
      messageId: 'old',
      offset: 40,
      nearTail: true,
    }),
  });
  const store = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });

  assert.equal(store.clear('session-A'), true);
  await store.whenIdle();
  assert.equal(storage.data.has('scroll.session-A'), false);

  const reloaded = createSessionScrollPositionStore(storage, { keyPrefix: 'scroll.' });
  assert.equal(await reloaded.loadRoom('session-A'), null);
});

test('inflight load does not clobber newer set or clear mutations and rejects malformed payloads', async () => {
  let releaseRead;
  const readGate = new Promise((resolve) => {
    releaseRead = resolve;
  });
  const storage = createMemoryStorage({
    'scroll.s-keep': JSON.stringify({
      kind: 'conversation',
      reading: 'chat',
      anchor: {
        position: {
          kind: 'imported',
          path: ['run-1'],
          snapshot: 'snap-1',
          messageOrdinal: 7,
          partOrdinal: 0,
        },
        field: 'thinking',
      },
      entryKey: 'row:7',
      turnKey: null,
      offset: 40,
      fragmentOffset: 0,
      nearTail: false,
    }),
    'scroll.s-overwritten': JSON.stringify({
      kind: 'room',
      messageId: 'old',
      offset: 12,
      nearTail: true,
    }),
    'scroll.s-cleared': JSON.stringify({
      kind: 'room',
      messageId: 'gone',
      offset: 18,
      nearTail: true,
    }),
    'scroll.s-bad': JSON.stringify({
      kind: 'conversation',
      reading: 'chat',
      anchor: {
        position: { kind: 'live', sequence: -1, fact: 'f-1', itemIndex: 0 },
        field: 'body',
      },
      entryKey: 'x',
      turnKey: null,
      offset: 0,
      fragmentOffset: 0,
      nearTail: true,
    }),
  });
  const gatedStorage = {
    async getItem(key) {
      await readGate;
      return storage.getItem(key);
    },
    setItem: (key, value) => storage.setItem(key, value),
    removeItem: (key) => storage.removeItem(key),
  };

  const store = createSessionScrollPositionStore(gatedStorage, { keyPrefix: 'scroll.' });
  const loads = Promise.all([
    store.loadConversation('s-keep'),
    store.loadRoom('s-overwritten'),
    store.loadRoom('s-cleared'),
    store.loadConversation('s-bad'),
  ]);

  store.set('s-overwritten', { kind: 'room', messageId: 'fresh', offset: 99, nearTail: false });
  store.clear('s-cleared');

  releaseRead();
  const [kept, overwritten, cleared, bad] = await loads;
  await store.whenIdle();

  assert.equal(kept?.entryKey, 'row:7');
  assert.deepEqual(overwritten, { kind: 'room', messageId: 'fresh', offset: 99, nearTail: false });
  assert.equal(cleared, null);
  assert.equal(bad, null);
  assert.equal(parseSessionReadingPosition({ kind: 'unknown' }), null);
});

test('resolveConversationRestoreTarget respects allowTurnFallback and fragmentOffset parity', () => {
  const saved = {
    kind: 'conversation',
    reading: 'chat',
    anchor: {
      position: { kind: 'live', sequence: 15, fact: 'f-15', itemIndex: 0 },
      field: 'body',
    },
    entryKey: 'row:15',
    turnKey: 'turn-2',
    offset: 215.5,
    fragmentOffset: 0,
    nearTail: true,
  };

  assert.deepEqual(
    resolveConversationRestoreTarget(saved, {
      indexOfEntryKey: (key) => (key === 'row:15' ? 4 : -1),
      fragmentOffsetAt: () => 0,
      indexOfAnchor: () => 2,
      indexOfTurnKey: () => 1,
    }),
    { index: 4, offset: 215.5 },
  );

  // Suffix-only fragment must wait for prefix fill before restoring when older pages exist,
  // preserving the exact offset once fragmentOffset reaches 0 instead of degrading to 0 early.
  const partialLookup = {
    indexOfEntryKey: (key) => (key === 'row:15' ? 4 : -1),
    fragmentOffsetAt: () => 32768,
    indexOfAnchor: () => 2,
    indexOfTurnKey: () => 1,
  };
  assert.equal(needsPrefixFillForRestore(saved, partialLookup, true), true);
  assert.equal(needsPrefixFillForRestore(saved, partialLookup, false), false);
  assert.equal(
    needsPrefixFillForRestore(
      saved,
      { indexOfEntryKey: (key) => (key === 'row:15' ? 4 : -1), fragmentOffsetAt: () => 0 },
      true,
    ),
    false,
  );
  assert.deepEqual(resolveConversationRestoreTarget(saved, partialLookup), {
    index: 4,
    offset: 0,
  });

  // Tail fast path disables turn fallback so a growing turn does not skip the exact row fetch.
  assert.equal(
    resolveConversationRestoreTarget(
      saved,
      {
        indexOfEntryKey: () => -1,
        indexOfAnchor: () => -1,
        indexOfTurnKey: (turn) => (turn === 'turn-2' ? 1 : -1),
      },
      { allowTurnFallback: false },
    ),
    null,
  );

  // Exact row page still allows turn fallback as last resort.
  assert.deepEqual(
    resolveConversationRestoreTarget(
      saved,
      {
        indexOfEntryKey: () => -1,
        indexOfAnchor: () => -1,
        indexOfTurnKey: (turn) => (turn === 'turn-2' ? 1 : -1),
      },
      { allowTurnFallback: true },
    ),
    { index: 1, offset: 0 },
  );
});

test('failed storage writes keep in-memory position for the dirty session without blocking other sessions', async () => {
  const m1 = { kind: 'room', messageId: 'm1', offset: 12, nearTail: false };
  const m2 = { kind: 'room', messageId: 'm2', offset: 48, nearTail: false };
  const otherDisk = { kind: 'room', messageId: 'o2', offset: 90, nearTail: false };
  const backing = createMemoryStorage({
    'scroll.room-a': JSON.stringify(m1),
    'scroll.room-b': JSON.stringify(otherDisk),
  });
  let rejectWrites = true;
  const flakyStorage = {
    getItem: (key) => backing.getItem(key),
    setItem: async (key, value) => {
      if (rejectWrites && key === 'scroll.room-a') {
        throw new Error('storage quota exceeded');
      }
      return backing.setItem(key, value);
    },
    removeItem: (key) => backing.removeItem(key),
  };

  const store = createSessionScrollPositionStore(flakyStorage, { keyPrefix: 'scroll.' });
  assert.deepEqual(await store.loadRoom('room-a'), m1);

  store.set('room-a', m2);
  await store.whenIdle();

  // Disk still holds m1, but this window must keep m2 instead of regressing to m1.
  assert.deepEqual(store.peekRoom('room-a'), m2);
  assert.deepEqual(await store.loadRoom('room-a'), m2);
  // Unaffected sessions still read fresh values from storage.
  assert.deepEqual(await store.loadRoom('room-b'), otherDisk);

  // Once persistence succeeds again, normal cross-tab freshness resumes for room-a.
  rejectWrites = false;
  store.clear('room-a');
  await store.whenIdle();
  assert.equal(await store.loadRoom('room-a'), null);
  await backing.setItem('scroll.room-a', JSON.stringify(m1));
  assert.deepEqual(await store.loadRoom('room-a'), m1);
});

for (const operation of ['set', 'clear']) {
  test(`a failed ${operation} can be retried with the same reading position`, async () => {
    const storage = createMemoryStorage();
    const store = createSessionScrollPositionStore(storage);
    const position = { kind: 'room', messageId: 'm1', offset: 12, nearTail: false };
    if (operation === 'clear') {
      store.set('room', position);
      await store.whenIdle();
    }

    const write = () => (operation === 'set' ? store.set('room', position) : store.clear('room'));
    const method = operation === 'set' ? 'setItem' : 'removeItem';
    const original = storage[method];
    storage[method] = async () => {
      throw new Error('temporary storage failure');
    };
    write();
    await store.whenIdle();
    storage[method] = original;
    assert.equal(write(), true);
    assert.equal(write(), false);
    await store.whenIdle();
    assert.equal(write(), false);
    const reopened = createSessionScrollPositionStore(storage);
    assert.deepEqual(await reopened.loadRoom('room'), operation === 'set' ? position : null);
  });
}

test('isMissingHistoryAnchorError and isTransientHistoryReadError separate anchor loss from transport disconnects', () => {
  assert.equal(isMissingHistoryAnchorError(new Error('agent_history_source_missing')), true);
  assert.equal(isMissingHistoryAnchorError(new Error('agent_history_live_source_missing')), true);
  assert.equal(isMissingHistoryAnchorError(new Error('agent_history_field_invalid')), true);
  assert.equal(isMissingHistoryAnchorError(new Error('agent_history_display_field_missing')), true);
  assert.equal(isMissingHistoryAnchorError(new Error('agent_cursor_invalid')), true);
  assert.equal(isMissingHistoryAnchorError(new Error('invalid history read')), true);
  assert.equal(
    isMissingHistoryAnchorError(
      new Error(
        'invalid event transition: history address is outside this actual visible source tree',
      ),
    ),
    true,
  );
  assert.equal(
    isMissingHistoryAnchorError(new Error('Room message is outside the history cut')),
    true,
  );
  assert.equal(isMissingHistoryAnchorError(new Error('client subscription cancelled')), false);
  assert.equal(isMissingHistoryAnchorError(new Error('Live updates ended.')), false);

  const hostOffline = Object.assign(new Error('Connection to computer closed.'), {
    name: 'HostOfflineError',
  });
  assert.equal(isTransientHistoryReadError(hostOffline), true);
  assert.equal(isTransientHistoryReadError(new Error('agent_history_cancelled')), true);
  assert.equal(isTransientHistoryReadError(new Error("Root 'root-1' is disconnected")), true);
  assert.equal(isTransientHistoryReadError(new Error('agent_history_source_missing')), false);
  assert.equal(isTransientHistoryReadError(new Error('invalid history read')), false);
});
