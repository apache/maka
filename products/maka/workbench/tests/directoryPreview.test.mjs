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
import { MakaWebRpcClient } from '../../web-nsh/src/lib/webRpc.ts';
import {
  MAX_DIRECTORY_PREVIEW_DEPTH,
  MAX_WATCH_BACKOFF_MS,
  MAX_WATCH_RECONNECTS,
  STABLE_WATCH_MS,
  buildChildFileTarget,
  buildDirectoryPreviewTree,
  compareDirectoryEntries,
  createDirectoryRecoveryState,
  createPagedDirectoryDriver,
  previewExternalBasename,
  previewPathKey,
  runWatchReconnectLoop,
  sameDirectoryCursor,
  sanitizeDisplayName,
  watchBackoffDelayMs,
} from '../app/directoryPreviewCore.ts';

const LABELS = {
  loading: 'Loading files…',
  empty: 'This directory is empty.',
  omitted: 'Some items in this directory cannot be displayed.',
  link: 'Link',
  unsupported: 'Unsupported',
  appBundle: 'Application',
  cycle: 'Circular folder reference',
  depthLimit: 'Maximum folder depth reached',
};

function collectIds(items, out = []) {
  for (const item of items) {
    out.push(item.id);
    if (item.children) collectIds(item.children, out);
  }
  return out;
}

function createEventQueue() {
  const queued = [];
  const waiters = [];
  let closed = false;
  return {
    push(event) {
      if (waiters.length > 0) {
        waiters.shift()(event);
      } else {
        queued.push(event);
      }
    },
    handle: {
      next() {
        if (queued.length > 0) return Promise.resolve(queued.shift());
        if (closed) return Promise.resolve(null);
        return new Promise((resolve) => waiters.push(resolve));
      },
      async close() {
        closed = true;
        while (waiters.length > 0) waiters.shift()(null);
      },
    },
  };
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

test('buildDirectoryPreviewTree preserves backend order, handles bundles, omitted entries, and stable more IDs', () => {
  const rootPath = { absolute: '/Users/alice/Downloads' };
  const rootKey = previewPathKey(rootPath);
  const docsPath = { absolute: '/Users/alice/Downloads/docs' };
  const docsKey = previewPathKey(docsPath);
  const appPath = { absolute: '/Users/alice/Downloads/Demo.app' };
  const appKey = previewPathKey(appPath);
  const filePath = { absolute: '/Users/alice/Downloads/notes.md' };
  const fileKey = previewPathKey(filePath);
  const linkPath = { absolute: '/Users/alice/Downloads/latest' };
  const linkKey = previewPathKey(linkPath);
  const nextCursor = {
    kind: 'external',
    directoryIdentity: 'id:root',
    after: 'notes.md',
    isDirectory: false,
  };
  const snapshots = new Map([
    [
      rootKey,
      {
        directoryIdentity: 'id:root',
        loading: false,
        error: '',
        next: nextCursor,
        hasOmittedEntries: false,
        // Already in backend order; verify buildDirectoryPreviewTree does not re-sort.
        entries: [
          { name: 'Demo.app', path: appPath, kind: 'directory' },
          { name: 'docs', path: docsPath, kind: 'directory' },
          { name: 'latest', path: linkPath, kind: 'symlink' },
          { name: 'notes.md', path: filePath, kind: 'file' },
        ],
      },
    ],
    [
      docsKey,
      {
        directoryIdentity: 'id:docs',
        loading: false,
        error: '',
        next: null,
        hasOmittedEntries: true,
        entries: [],
      },
    ],
  ]);
  const result = buildDirectoryPreviewTree({
    rootKey,
    snapshots,
    expanded: new Set([docsKey, appKey]),
    labels: LABELS,
    isAppBundle: (entry) => entry.kind === 'directory' && entry.name.endsWith('.app'),
  });

  assert.deepEqual(
    result.items.map((item) => item.label),
    ['Demo.app', 'docs', 'latest', 'notes.md', 'Loading files…'],
  );
  const appItem = result.items.find((item) => item.id === appKey);
  assert.equal(appItem?.expandable, undefined);
  assert.equal(result.notes.get(appKey), 'Application');
  assert.equal(result.files.has(appKey), true);

  const docsItem = result.items.find((item) => item.id === docsKey);
  assert.equal(docsItem?.expandable, true);
  assert.equal(docsItem?.children?.[0]?.label, 'Some items in this directory cannot be displayed.');

  assert.equal(result.notes.get(linkKey), 'Link');
  assert.equal(result.files.has(fileKey), true);
  const moreItem = result.items[result.items.length - 1];
  assert.equal(moreItem.id, 'more:' + rootKey + '::ext:id:root:f:notes.md');
  assert.equal(result.moreTargets.get(moreItem.id), rootKey);
});

test('buildDirectoryPreviewTree terminates cleanly with unique IDs on path cycles, identity cycles, and depth cap', () => {
  const aPath = { absolute: '/tmp/a' };
  const bPath = { absolute: '/tmp/a/b' };
  const cPath = { absolute: '/tmp/a/b/c' };
  const aKey = previewPathKey(aPath);
  const bKey = previewPathKey(bPath);
  const cKey = previewPathKey(cPath);
  const snapshots = new Map([
    [
      aKey,
      {
        directoryIdentity: 'id:same',
        loading: false,
        error: '',
        next: null,
        hasOmittedEntries: false,
        entries: [{ name: 'b', path: bPath, kind: 'directory' }],
      },
    ],
    [
      bKey,
      {
        directoryIdentity: 'id:same',
        loading: false,
        error: '',
        next: null,
        hasOmittedEntries: false,
        entries: [
          { name: 'a', path: aPath, kind: 'directory' },
          { name: 'c', path: cPath, kind: 'directory' },
        ],
      },
    ],
  ]);
  const cyclic = buildDirectoryPreviewTree({
    rootKey: aKey,
    snapshots,
    expanded: new Set([aKey, bKey, cKey]),
    labels: LABELS,
  });
  const cyclicIds = collectIds(cyclic.items);
  assert.equal(new Set(cyclicIds).size, cyclicIds.length, 'tree IDs must be unique');
  assert.equal(cyclic.items[0]?.children?.[0]?.label, 'Circular folder reference');

  const deepSnaps = new Map();
  const deepExpanded = new Set();
  for (let i = 0; i <= 4; i += 1) {
    const cur = { absolute: '/d/' + i };
    const next = { absolute: '/d/' + (i + 1) };
    const curKey = previewPathKey(cur);
    deepExpanded.add(curKey);
    deepSnaps.set(curKey, {
      directoryIdentity: 'id:' + i,
      loading: false,
      error: '',
      next: null,
      hasOmittedEntries: false,
      entries: [{ name: 'n' + (i + 1), path: next, kind: 'directory' }],
    });
  }
  const capped = buildDirectoryPreviewTree({
    rootKey: previewPathKey({ absolute: '/d/0' }),
    snapshots: deepSnaps,
    expanded: deepExpanded,
    labels: LABELS,
    maxDepth: 2,
  });
  const cappedIds = collectIds(capped.items);
  assert.equal(new Set(cappedIds).size, cappedIds.length);
  assert.equal(MAX_DIRECTORY_PREVIEW_DEPTH, 32);
  assert.equal(
    capped.items[0]?.children?.[0]?.children?.[0]?.label,
    'Maximum folder depth reached',
  );
});

test('createDirectoryRecoveryState recovers in-place replacement without locking empty and prevents retry loops', () => {
  const recovery = createDirectoryRecoveryState();
  let readerEpoch = 0;
  let modelRefreshes = 0;
  let createdReaders = 0;
  let activeRoot = { id: ++createdReaders, closed: false };

  function handleRootState(code, loading) {
    if (recovery.onRootState(code, loading) === 'recover') {
      activeRoot.closed = true;
      readerEpoch += 1;
      modelRefreshes += 1;
      // Reactive readerEpoch bump immediately creates a replacement root reader.
      activeRoot = { id: ++createdReaders, closed: false };
    }
  }

  // First in-place replacement triggers exactly one recovery & recreates root reader.
  handleRootState('agent_files_changed', false);
  assert.equal(readerEpoch, 1);
  assert.equal(modelRefreshes, 1);
  assert.equal(activeRoot.id, 2);
  assert.equal(activeRoot.closed, false);

  // Repeated identical error before a clean load does NOT infinite-loop.
  handleRootState('agent_files_changed', false);
  assert.equal(readerEpoch, 1);
  assert.equal(modelRefreshes, 1);

  // Clean load resets recovery state so a future in-place replacement also recovers.
  handleRootState(null, false);
  handleRootState('agent_files_changed', false);
  assert.equal(readerEpoch, 2);
  assert.equal(modelRefreshes, 2);
  assert.equal(activeRoot.id, 3);

  // Explicit Refresh resets recovery state even if the previous error did not clear yet.
  recovery.reset();
  handleRootState('agent_files_changed', false);
  assert.equal(readerEpoch, 3);
  assert.equal(activeRoot.id, 4);
});

test('createPagedDirectoryDriver refreshes baseline on every watch ready (initial-mount race & reconnect) even when identity is unchanged', async () => {
  // 1. Initial-mount race: workspace-root upgraded from lazy listPage to watchFiles.
  const q1 = createEventQueue();
  let diskFiles = ['a.txt'];
  let listCalls = 0;
  let latest = [];
  const lazyDriver = createPagedDirectoryDriver({
    watchMode: 'lazy',
    invalidationMode: 'reset-first-page',
    listPage: async () => {
      listCalls += 1;
      return {
        directoryIdentity: 'id:ws-root',
        entries: diskFiles.map((name) => ({ name })),
        next: null,
        workspaceRoot: true,
      };
    },
    openWatch: async () => q1.handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    shouldUpgradeWatch: (p) => p.workspaceRoot,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: () => {},
    onLoaded: (snap) => {
      latest = snap.entries.map((e) => e.name);
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  await flushMicrotasks();
  assert.deepEqual(latest, ['a.txt']);
  assert.equal(listCalls, 1);

  // Edit happens before watch ready arrives; directory identity stays unchanged.
  diskFiles = ['a.txt', 'b.txt'];
  q1.push({ kind: 'ready', directoryIdentity: 'id:ws-root' });
  await flushMicrotasks();
  assert.equal(listCalls, 2);
  assert.deepEqual(latest, ['a.txt', 'b.txt']);
  lazyDriver.close();

  // 2. Disconnect / reconnect: file edited while stream was down, identity unchanged.
  const streams = [createEventQueue(), createEventQueue()];
  let openIdx = 0;
  let diskFiles2 = ['one.txt'];
  let latest2 = [];
  let listCalls2 = 0;
  const reqDriver = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'reset-first-page',
    listPage: async () => {
      listCalls2 += 1;
      return {
        directoryIdentity: 'id:same',
        entries: diskFiles2.map((name) => ({ name })),
        next: null,
      };
    },
    openWatch: async () => streams[openIdx++].handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: () => {},
    onLoaded: (snap) => {
      latest2 = snap.entries.map((e) => e.name);
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  streams[0].push({ kind: 'ready', directoryIdentity: 'id:same' });
  await flushMicrotasks();
  assert.deepEqual(latest2, ['one.txt']);
  assert.equal(listCalls2, 1);

  // Drop first stream, edit files on disk, reconnect with same identity.
  diskFiles2 = ['one.txt', 'two.txt'];
  streams[0].push(null);
  await flushMicrotasks();
  streams[1].push({ kind: 'ready', directoryIdentity: 'id:same' });
  await flushMicrotasks();
  assert.equal(listCalls2, 2);
  assert.deepEqual(latest2, ['one.txt', 'two.txt']);
  reqDriver.close();
});

test('createPagedDirectoryDriver invalidation resets to a single baseline page instead of re-fetching all loaded pages', async () => {
  const q = createEventQueue();
  const cursorsRequested = [];
  let loadedNames = [];
  let loadedNext = null;
  const pages = new Map([
    [
      null,
      {
        directoryIdentity: 'id:big',
        entries: [{ name: 'p1_a' }, { name: 'p1_b' }],
        next: { directoryIdentity: 'id:big', after: 'p1_b' },
      },
    ],
    [
      'p1_b',
      {
        directoryIdentity: 'id:big',
        entries: [{ name: 'p2_a' }, { name: 'p2_b' }],
        next: { directoryIdentity: 'id:big', after: 'p2_b' },
      },
    ],
    [
      'p2_b',
      {
        directoryIdentity: 'id:big',
        entries: [{ name: 'p3_a' }],
        next: null,
      },
    ],
  ]);

  const driver = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'reset-first-page',
    listPage: async (after) => {
      const key = after?.after ?? null;
      cursorsRequested.push(key);
      return pages.get(key);
    },
    openWatch: async () => q.handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: () => {},
    onLoaded: (snap) => {
      loadedNames = snap.entries.map((e) => e.name);
      loadedNext = snap.next;
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  q.push({ kind: 'ready', directoryIdentity: 'id:big' });
  await flushMicrotasks();
  driver.more();
  await flushMicrotasks();
  driver.more();
  await flushMicrotasks();
  assert.deepEqual(loadedNames, ['p1_a', 'p1_b', 'p2_a', 'p2_b', 'p3_a']);
  assert.deepEqual(cursorsRequested, [null, 'p1_b', 'p2_b']);

  // Single changed event must trigger ONLY ONE baseline query (after: null), not 3.
  cursorsRequested.length = 0;
  q.push({ kind: 'changed' });
  await flushMicrotasks();
  assert.deepEqual(cursorsRequested, [null]);
  assert.deepEqual(loadedNames, ['p1_a', 'p1_b']);
  assert.deepEqual(loadedNext, { directoryIdentity: 'id:big', after: 'p1_b' });
  driver.close();
});

test('runWatchReconnectLoop stops after MAX_WATCH_RECONNECTS on Ready -> EOF flapping and resets only after stable window', async () => {
  let nowMs = 0;
  const sleeps = [];
  let opens = 0;
  await assert.rejects(
    () =>
      runWatchReconnectLoop({
        isActive: () => true,
        now: () => nowMs,
        sleep: async (ms) => {
          sleeps.push(ms);
          nowMs += ms;
        },
        onStream: () => {},
        onEvent: () => {},
        isRetryableError: () => true,
        createEndedError: () => new Error('watch_ended'),
        createUnavailableError: () => new Error('watch_unavailable'),
        open: async () => {
          opens += 1;
          let step = 0;
          return {
            async next() {
              step += 1;
              if (step === 1) {
                nowMs += 50;
                return { kind: 'ready', directoryIdentity: 'id:1' };
              }
              return null;
            },
            async close() {},
          };
        },
      }),
    /watch_ended/,
  );
  assert.equal(opens, MAX_WATCH_RECONNECTS + 1);
  assert.deepEqual(sleeps, [250, 500, 1000, 2000]);
  assert.equal(watchBackoffDelayMs(10), MAX_WATCH_BACKOFF_MS);

  let now2 = 0;
  let opens2 = 0;
  let active2 = true;
  await runWatchReconnectLoop({
    isActive: () => active2,
    now: () => now2,
    sleep: async (ms) => {
      now2 += ms;
    },
    onStream: () => {},
    onEvent: () => {},
    isRetryableError: () => true,
    createEndedError: () => new Error('watch_ended'),
    createUnavailableError: () => new Error('watch_unavailable'),
    open: async () => {
      opens2 += 1;
      if (opens2 > MAX_WATCH_RECONNECTS + 1) {
        active2 = false;
        return {
          async next() {
            return null;
          },
          async close() {},
        };
      }
      let step = 0;
      return {
        async next() {
          step += 1;
          if (step === 1) return { kind: 'ready', directoryIdentity: 'id:1' };
          if (opens2 === 3) now2 += STABLE_WATCH_MS + 1;
          return null;
        },
        async close() {},
      };
    },
  });
  assert.equal(opens2, MAX_WATCH_RECONNECTS + 2);
});

test('POSIX backslash filenames, display name sanitization, cursor comparison, and child target builders', () => {
  assert.equal(previewExternalBasename('/tmp/dir/report\\draft.txt'), 'report\\draft.txt');
  assert.equal(previewExternalBasename('C:\\Users\\alice\\notes.md'), 'notes.md');
  assert.equal(sanitizeDisplayName('a\u0007b\u202Ec.txt'), 'a b c.txt');
  assert.equal(
    sameDirectoryCursor(
      { kind: 'external', directoryIdentity: 'id:1', after: 'a', isDirectory: true },
      { kind: 'external', directoryIdentity: 'id:1', after: 'a', isDirectory: false },
    ),
    false,
  );
  assert.ok(
    compareDirectoryEntries(
      { name: 'z-dir', path: { absolute: '/z-dir' }, kind: 'directory' },
      { name: 'a-file.txt', path: { absolute: '/a-file.txt' }, kind: 'file' },
    ) < 0,
  );
  const extTarget = buildChildFileTarget({
    sessionId: 's1',
    entry: {
      name: 'report\\draft.txt',
      path: { absolute: '/tmp/dir/report\\draft.txt' },
      kind: 'file',
    },
    parentPathOf: () => '',
    pathLabel: (p) => String(p),
  });
  assert.equal(extTarget.title, 'report\\draft.txt');
});

test('MakaWebRpcClient.hasMethod probes advertised service methods without matching prototype keys', () => {
  const makeClient = (catalogue, connectedEndpoints = ['agent']) => ({
    hasEndpoint: (endpoint) => connectedEndpoints.includes(endpoint),
    connected: { catalogue: { endpoints: catalogue } },
  });
  const modern = makeClient({
    agent: {
      contract: {
        interface: { kind: 'service', methods: { listDirectory: {}, listFiles: {} } },
      },
    },
  });
  assert.equal(MakaWebRpcClient.prototype.hasMethod.call(modern, 'agent', 'listDirectory'), true);
  assert.equal(MakaWebRpcClient.prototype.hasMethod.call(modern, 'agent', 'unknownMethod'), false);
  assert.equal(MakaWebRpcClient.prototype.hasMethod.call(modern, 'agent', 'toString'), false);
  const legacy = makeClient({
    agent: {
      contract: {
        interface: { kind: 'service', methods: { listFiles: {} } },
      },
    },
  });
  assert.equal(MakaWebRpcClient.prototype.hasMethod.call(legacy, 'agent', 'listDirectory'), false);
  assert.equal(
    MakaWebRpcClient.prototype.hasMethod.call(makeClient({}, []), 'agent', 'listDirectory'),
    false,
  );
});

test('real unavailable(directory_changed) and identity mismatch emit structured agent_files_changed and trigger auto-recovery', async () => {
  const recovery = createDirectoryRecoveryState();
  const q = createEventQueue();
  let receivedCode = null;
  let receivedMessage = '';
  const driver = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'reset-first-page',
    listPage: async () => ({
      directoryIdentity: 'id:old',
      entries: [{ name: 'a.txt' }],
      next: null,
    }),
    openWatch: async () => q.handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => false,
    createChangedError: () => new Error('The directory changed. Refresh to reopen it.'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () =>
      new Error('The directory changed or is unavailable. Refresh to reopen it.'),
    onStart: () => {},
    onLoaded: () => {},
    onLoadingDone: () => {},
    onError: (reason, structuredCode) => {
      receivedCode = structuredCode;
      receivedMessage = reason instanceof Error ? reason.message : String(reason);
    },
    sleep: async () => {},
  });

  q.push({ kind: 'ready', directoryIdentity: 'id:old' });
  await flushMicrotasks();
  q.push({ kind: 'unavailable', reason: 'directory_changed' });
  await flushMicrotasks();
  assert.equal(receivedCode, 'agent_files_changed');
  assert.equal(receivedMessage, 'The directory changed or is unavailable. Refresh to reopen it.');
  assert.equal(recovery.onRootState(receivedCode, false), 'recover');
  driver.close();

  const q2 = createEventQueue();
  let mismatchCode = null;
  const driver2 = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'reset-first-page',
    listPage: async () => ({
      directoryIdentity: 'id:replaced',
      entries: [],
      next: null,
    }),
    openWatch: async () => q2.handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => false,
    createChangedError: () => new Error('The directory changed. Refresh to reopen it.'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: () => {},
    onLoaded: () => {},
    onLoadingDone: () => {},
    onError: (_reason, structuredCode) => {
      mismatchCode = structuredCode;
    },
    sleep: async () => {},
  });
  q2.push({ kind: 'ready', directoryIdentity: 'id:original' });
  await flushMicrotasks();
  assert.equal(mismatchCode, 'agent_files_changed');
  recovery.reset();
  assert.equal(recovery.onRootState(mismatchCode, false), 'recover');
  driver2.close();
});

test('sidebar preserve-extent mode keeps 200 loaded entries across changed events and preserves mid-flight more() requests', async () => {
  const page1Entries = Array.from({ length: 128 }, (_, i) => ({
    name: 'f_' + String(i).padStart(3, '0'),
  }));
  const page2Entries = Array.from({ length: 72 }, (_, i) => ({
    name: 'f_' + String(i + 128).padStart(3, '0'),
  }));
  const q = createEventQueue();
  let latestCount = 0;
  let holdNextPage2 = null;
  const driver = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'preserve-extent',
    listPage: async (after) => {
      if (after === null) {
        return {
          directoryIdentity: 'id:sidebar',
          entries: page1Entries,
          next: { directoryIdentity: 'id:sidebar', after: 'f_127' },
        };
      }
      if (holdNextPage2) {
        const wait = holdNextPage2;
        holdNextPage2 = null;
        await wait;
      }
      return {
        directoryIdentity: 'id:sidebar',
        entries: page2Entries,
        next: null,
      };
    },
    openWatch: async () => q.handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: () => {},
    onLoaded: (snap) => {
      latestCount = snap.entries.length;
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  q.push({ kind: 'ready', directoryIdentity: 'id:sidebar' });
  await flushMicrotasks();
  assert.equal(latestCount, 128);
  let releasePage2;
  holdNextPage2 = new Promise((resolve) => {
    releasePage2 = resolve;
  });
  driver.more();
  await flushMicrotasks();
  q.push({ kind: 'changed' });
  await flushMicrotasks();
  releasePage2();
  await flushMicrotasks(16);
  assert.equal(latestCount, 200, 'mid-flight changed must not drop pending more() pagination');

  q.push({ kind: 'changed' });
  await flushMicrotasks(16);
  assert.equal(latestCount, 200, 'changed after 2 pages loaded must preserve 200-entry extent');
  driver.close();
});

test('manual refresh() preserves loaded 200-entry extent and visible entries on preserve-extent sidebar directories', async () => {
  const page1Entries = Array.from({ length: 128 }, (_, i) => ({
    name: 'f_' + String(i).padStart(3, '0'),
  }));
  const page2Entries = Array.from({ length: 72 }, (_, i) => ({
    name: 'f_' + String(i + 128).padStart(3, '0'),
  }));
  const streams = [createEventQueue(), createEventQueue()];
  let streamIdx = 0;
  let visibleEntries = [];
  const startFlags = [];
  const requestedAfterRefresh = [];
  let refreshing = false;
  const driver = createPagedDirectoryDriver({
    watchMode: 'required',
    invalidationMode: 'preserve-extent',
    listPage: async (after) => {
      if (refreshing) requestedAfterRefresh.push(after?.after ?? null);
      if (after === null) {
        return {
          directoryIdentity: 'id:sidebar',
          entries: page1Entries,
          next: { directoryIdentity: 'id:sidebar', after: 'f_127' },
        };
      }
      return {
        directoryIdentity: 'id:sidebar',
        entries: page2Entries,
        next: null,
      };
    },
    openWatch: async () => streams[streamIdx++].handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: (preserveVisible) => {
      startFlags.push(preserveVisible);
      if (!preserveVisible) visibleEntries = [];
    },
    onLoaded: (snap) => {
      visibleEntries = snap.entries;
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  streams[0].push({ kind: 'ready', directoryIdentity: 'id:sidebar' });
  await flushMicrotasks();
  driver.more();
  await flushMicrotasks();
  assert.equal(visibleEntries.length, 200);
  assert.deepEqual(startFlags, [false]);

  // Manual refresh must keep visible entries while reloading and restore full 200-entry depth.
  refreshing = true;
  driver.refresh();
  assert.deepEqual(startFlags, [false, true]);
  assert.equal(visibleEntries.length, 200, 'visible entries must not clear during manual refresh');
  streams[1].push({ kind: 'ready', directoryIdentity: 'id:sidebar' });
  await flushMicrotasks(16);
  assert.deepEqual(requestedAfterRefresh, [null, 'f_127']);
  assert.equal(visibleEntries.length, 200, 'manual refresh must preserve 2-page 200-entry extent');
  driver.close();
});

test('manual refresh() on reset-first-page preview keeps parent entries visible until reload so expanded child readers are not torn down', async () => {
  let visibleEntries = [];
  const startFlags = [];
  const cursors = [];
  const driver = createPagedDirectoryDriver({
    watchMode: 'lazy',
    invalidationMode: 'reset-first-page',
    listPage: async (after) => {
      cursors.push(after?.after ?? null);
      if (after === null) {
        return {
          directoryIdentity: 'id:ext',
          entries: [{ name: 'docs' }, { name: 'README.md' }],
          next: { directoryIdentity: 'id:ext', after: 'README.md' },
        };
      }
      return {
        directoryIdentity: 'id:ext',
        entries: [{ name: 'z.txt' }],
        next: null,
      };
    },
    openWatch: async () => createEventQueue().handle,
    entryKey: (e) => e.name,
    pageIdentity: (p) => p.directoryIdentity,
    pageEntries: (p) => p.entries,
    pageNext: (p) => p.next,
    cursorIdentity: (c) => c.directoryIdentity,
    sameCursor: (l, r) => l?.after === r?.after,
    isRetryableError: () => true,
    createChangedError: () => new Error('changed'),
    createCursorMismatchError: () => new Error('mismatch'),
    createNoAdvanceError: () => new Error('no_advance'),
    createEndedError: () => new Error('ended'),
    createUnavailableError: () => new Error('unavailable'),
    onStart: (preserveVisible) => {
      startFlags.push(preserveVisible);
      if (!preserveVisible) visibleEntries = [];
    },
    onLoaded: (snap) => {
      visibleEntries = snap.entries;
    },
    onLoadingDone: () => {},
    onError: (e) => {
      throw e;
    },
    sleep: async () => {},
  });

  await flushMicrotasks();
  driver.more();
  await flushMicrotasks();
  assert.equal(visibleEntries.length, 3);
  cursors.length = 0;
  driver.refresh();
  assert.deepEqual(startFlags, [false, true]);
  assert.equal(visibleEntries.length, 3, 'parent entries stay visible while refreshing');
  await flushMicrotasks();
  assert.deepEqual(cursors, [null]);
  assert.deepEqual(
    visibleEntries.map((e) => e.name),
    ['docs', 'README.md'],
  );
  driver.close();
});
