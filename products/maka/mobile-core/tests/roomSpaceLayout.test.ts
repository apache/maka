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
  defaultChatLayout,
  mountSpaceInLayout,
  type InstalledRoomSpaceOption,
  type RoomLayout,
} from '../../workbench/app/roomSpacesCore.ts';
import {
  createRoomSpaceLayoutController,
  roomSpaceBottomPadding,
  type RoomLayoutUpdateOutcome,
} from '../app/screens/chats/roomSpaceLayout.ts';

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function layoutWith(primary: string, extraIds: string[] = []): RoomLayout {
  const base = defaultChatLayout();
  return {
    primary,
    spaces: [
      ...base.spaces,
      ...extraIds.map((id) => ({
        id,
        package: 'pkg.room.demo',
        entry: 'main',
        config: {},
        authority: 'home' as const,
      })),
    ],
    bindings: [],
  };
}

function option(spaceId: string): InstalledRoomSpaceOption {
  return {
    packageId: 'pkg.room.demo',
    packageRevision: 'rev-1',
    version: '1.0.0',
    spaceId,
    displayName: spaceId,
    description: '',
    defaultCompanionSpaces: [],
    capabilities: [],
  };
}

function harness(
  opts: {
    guest?: boolean;
    generation?: number | undefined;
    readState?: () => { layout?: RoomLayout | null } | null | undefined;
  } = {},
) {
  let generation: number | undefined = 'generation' in opts ? opts.generation : 1;
  let enabled = true;
  let layout: RoomLayout = defaultChatLayout();
  let localSpaceId: string | null = null;
  let localEscapedToChat = false;
  let installedSpaces: InstalledRoomSpaceOption[] = [];
  let layoutError: string | null = null;
  let catalogError: string | null = null;
  let busy = false;
  const updateErrors: string[] = [];

  const readCoreQueue: ReturnType<typeof deferred<RoomLayout | null | undefined>>[] = [];
  const readInstalledQueue: ReturnType<typeof deferred<InstalledRoomSpaceOption[]>>[] = [];
  const writeLayoutQueue: ReturnType<typeof deferred<RoomLayoutUpdateOutcome>>[] = [];

  const controller = createRoomSpaceLayoutController({
    guest: opts.guest ?? false,
    generation: () => generation,
    isEnabled: () => enabled,
    readState: opts.readState,
    readCore: () => {
      const d = deferred<RoomLayout | null | undefined>();
      readCoreQueue.push(d);
      return d.promise;
    },
    readInstalled: () => {
      const d = deferred<InstalledRoomSpaceOption[]>();
      readInstalledQueue.push(d);
      return d.promise;
    },
    writeLayout: () => {
      const d = deferred<RoomLayoutUpdateOutcome>();
      writeLayoutQueue.push(d);
      return d.promise;
    },
    getLayout: () => layout,
    setLayout: (next) => {
      layout = next;
    },
    getLocalSpaceId: () => localSpaceId,
    setLocalSpaceId: (id) => {
      localSpaceId = id;
    },
    setLocalEscapedToChat: (escaped) => {
      localEscapedToChat = escaped;
    },
    setInstalledSpaces: (spaces) => {
      installedSpaces = spaces;
    },
    setLayoutError: (error) => {
      layoutError = error;
    },
    setCatalogError: (error) => {
      catalogError = error;
    },
    getBusy: () => busy,
    setBusy: (next) => {
      busy = next;
    },
    onUpdateError: (message) => {
      updateErrors.push(message);
    },
  });

  return {
    controller,
    readCoreQueue,
    readInstalledQueue,
    writeLayoutQueue,
    setGeneration: (next: number | undefined) => {
      generation = next;
    },
    setEnabled: (next: boolean) => {
      enabled = next;
    },
    setLocalSpaceId: (id: string | null) => {
      localSpaceId = id;
    },
    setLocalEscapedToChat: (escaped: boolean) => {
      localEscapedToChat = escaped;
    },
    setLayoutError: (error: string | null) => {
      layoutError = error;
    },
    state: () => ({
      layout,
      localSpaceId,
      localEscapedToChat,
      installedSpaces,
      layoutError,
      catalogError,
      busy,
      updateErrors,
    }),
  };
}

test('stale loadLayout rejection or resolution does not overwrite newer layout', async () => {
  const h = harness();
  const first = h.controller.loadLayout();
  const second = h.controller.loadLayout();
  const newer = layoutWith('space-2', ['space-2']);

  h.readCoreQueue[1].resolve(newer);
  await second;
  assert.equal(h.state().layout.primary, 'space-2');
  assert.equal(h.state().layoutError, null);

  h.readCoreQueue[0].reject(new Error('stale failure'));
  await first;
  assert.equal(h.state().layout.primary, 'space-2');
  assert.equal(h.state().layoutError, null);

  const third = h.controller.loadLayout();
  const fourth = h.controller.loadLayout();
  h.readCoreQueue[3].resolve(layoutWith('space-4', ['space-4']));
  await fourth;
  h.readCoreQueue[2].resolve(layoutWith('space-3', ['space-3']));
  await third;
  assert.equal(h.state().layout.primary, 'space-4');
});

test('stale refreshInstalled rejection or resolution does not overwrite newer catalog', async () => {
  const h = harness();
  const first = h.controller.refreshInstalled();
  const second = h.controller.refreshInstalled();

  h.readInstalledQueue[1].resolve([option('new-space')]);
  await second;
  assert.deepEqual(
    h.state().installedSpaces.map((s) => s.spaceId),
    ['new-space'],
  );
  assert.equal(h.state().catalogError, null);

  h.readInstalledQueue[0].reject(new Error('stale catalog failure'));
  await first;
  assert.deepEqual(
    h.state().installedSpaces.map((s) => s.spaceId),
    ['new-space'],
  );
  assert.equal(h.state().catalogError, null);

  const third = h.controller.refreshInstalled();
  const fourth = h.controller.refreshInstalled();
  h.readInstalledQueue[3].resolve([option('latest')]);
  await fourth;
  h.readInstalledQueue[2].resolve([option('old')]);
  await third;
  assert.deepEqual(
    h.state().installedSpaces.map((s) => s.spaceId),
    ['latest'],
  );
});

test('generation change fences in-flight layout and catalog writes on resolve and reject', async () => {
  const h = harness({ generation: 1 });
  const loadResolve = h.controller.loadLayout();
  const catResolve = h.controller.refreshInstalled();
  h.setGeneration(undefined);
  h.readCoreQueue[0].resolve(layoutWith('stale-gen', ['stale-gen']));
  h.readInstalledQueue[0].resolve([option('stale-gen')]);
  await Promise.all([loadResolve, catResolve]);
  assert.equal(h.state().layout.primary, 'chat');
  assert.deepEqual(h.state().installedSpaces, []);

  h.setGeneration(2);
  const loadReject = h.controller.loadLayout();
  const catReject = h.controller.refreshInstalled();
  h.setGeneration(3);
  h.readCoreQueue[1].reject(new Error('old gen layout err'));
  h.readInstalledQueue[1].reject(new Error('old gen catalog err'));
  await Promise.all([loadReject, catReject]);
  assert.equal(h.state().layoutError, null);
  assert.equal(h.state().catalogError, null);
});

test('dispose fences all in-flight try, catch, and finally writes', async () => {
  const h = harness({ generation: 1 });
  const load = h.controller.loadLayout();
  const catalog = h.controller.refreshInstalled();
  const update = h.controller.updateLayout(layoutWith('space-a', ['space-a']));
  assert.equal(h.state().busy, true);

  h.controller.dispose();
  assert.equal(h.controller.isAlive(), false);

  h.readCoreQueue[0].reject(new Error('unmounted layout err'));
  h.readInstalledQueue[0].resolve([option('unmounted')]);
  h.writeLayoutQueue[0].reject(new Error('unmounted update err'));
  await Promise.all([load, catalog, update]);

  assert.equal(h.state().layoutError, null);
  assert.deepEqual(h.state().installedSpaces, []);
  assert.deepEqual(h.state().updateErrors, []);
  assert.equal(h.state().busy, true);

  await h.controller.loadLayout();
  assert.equal(h.readCoreQueue.length, 1);
});

test('updateLayout clears layoutError and bumps layoutSeq against earlier in-flight loadLayout', async () => {
  const h = harness({ generation: 1 });
  h.setLayoutError('previous load failure');
  h.setLocalSpaceId('space-old');
  h.setLocalEscapedToChat(true);

  const staleLoad = h.controller.loadLayout();
  const updatedLayout = layoutWith('space-new', ['space-new']);
  const updatePromise = h.controller.updateLayout(updatedLayout);
  h.writeLayoutQueue[0].resolve({ updated: true, layout: updatedLayout });
  const ok = await updatePromise;

  assert.equal(ok, true);
  assert.equal(h.state().layoutError, null);
  assert.equal(h.state().layout.primary, 'space-new');
  assert.equal(h.state().localSpaceId, null);
  assert.equal(h.state().localEscapedToChat, false);
  assert.equal(h.state().busy, false);

  h.readCoreQueue[0].reject(new Error('stale read failed after update'));
  await staleLoad;
  assert.equal(h.state().layoutError, null);
  assert.equal(h.state().layout.primary, 'space-new');
});

test('guest skips catalog and updateLayout, and resets localSpaceId only when removed or primary changes', async () => {
  const h = harness({ guest: true, generation: 1 });
  await h.controller.refreshInstalled();
  assert.equal(h.readInstalledQueue.length, 0);
  const updated = await h.controller.updateLayout(layoutWith('space-a', ['space-a']));
  assert.equal(updated, false);
  assert.equal(h.writeLayoutQueue.length, 0);

  h.setLocalSpaceId('space-a');
  h.setLocalEscapedToChat(true);
  const load1 = h.controller.loadLayout();
  h.readCoreQueue[0].resolve(layoutWith('chat', ['space-a', 'space-b']));
  await load1;
  assert.equal(h.state().localSpaceId, 'space-a');
  assert.equal(h.state().localEscapedToChat, true);

  const load2 = h.controller.loadLayout();
  h.readCoreQueue[1].resolve(layoutWith('chat', ['space-b']));
  await load2;
  assert.equal(h.state().localSpaceId, null);
  assert.equal(h.state().localEscapedToChat, true);

  h.setLocalSpaceId('space-b');
  const load3 = h.controller.loadLayout();
  h.readCoreQueue[2].resolve(layoutWith('space-b', ['space-b']));
  await load3;
  assert.equal(h.state().localSpaceId, null);
  assert.equal(h.state().localEscapedToChat, false);
});

test('roomSpaceBottomPadding avoids double-counting safe area with keyboard and clears inset in fullscreen', () => {
  // Non-fullscreen, keyboard closed: keep bottom safe area.
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 0, bottomInset: 34 }),
    34,
  );
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 0, bottomInset: 21 }),
    21,
  );
  assert.equal(roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 0, bottomInset: 0 }), 0);

  // Non-fullscreen, keyboard open: keyboardHeight already covers the home indicator.
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 336, bottomInset: 34 }),
    336,
  );
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 198, bottomInset: 21 }),
    198,
  );

  // Non-fullscreen, accessory shorter than safe area: preserve bottomInset.
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: 20, bottomInset: 34 }),
    34,
  );

  // Fullscreen: no bottom safe area when closed, track keyboard when open.
  assert.equal(roomSpaceBottomPadding({ fullscreen: true, keyboardHeight: 0, bottomInset: 34 }), 0);
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: true, keyboardHeight: 336, bottomInset: 34 }),
    336,
  );

  // Negative values clamp to 0.
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: false, keyboardHeight: -10, bottomInset: -5 }),
    0,
  );
  assert.equal(
    roomSpaceBottomPadding({ fullscreen: true, keyboardHeight: -10, bottomInset: 34 }),
    0,
  );
});

test('syncInitialLayout seeds once from warm roomState without readCore and uses readCore afterwards', async () => {
  const warmState = { layout: layoutWith('poker', ['poker']) };
  const h = harness({ readState: () => warmState });

  // First mount uses warm roomState synchronously without calling readCore.
  h.controller.syncInitialLayout();
  assert.equal(h.readCoreQueue.length, 0);
  assert.equal(h.state().layout.primary, 'poker');

  // Subsequent syncs (for example foreground resume) always query readCore rather than stale seed.
  h.controller.syncInitialLayout();
  assert.equal(h.readCoreQueue.length, 1);
  h.readCoreQueue[0]!.resolve(layoutWith('board', ['poker', 'board']));
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(h.state().layout.primary, 'board');
});

test('plugin-only room without chat mounts primary plugin space via readCore when roomState stays undefined', async () => {
  const h = harness({ readState: () => undefined });
  const pluginOnlyLayout: RoomLayout = {
    primary: 'poker',
    spaces: [
      {
        id: 'poker',
        package: 'pkg.room.demo',
        entry: 'poker',
        config: {},
        authority: 'home',
      },
    ],
    bindings: [],
  };

  h.controller.syncInitialLayout();
  assert.equal(h.readCoreQueue.length, 1);

  h.readCoreQueue[0]!.resolve(pluginOnlyLayout);
  await Promise.resolve();
  await Promise.resolve();

  assert.equal(h.state().layout.primary, 'poker');
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['poker'],
  );
  assert.equal(h.state().layoutError, null);
});

test('reopening spaces menu before roomState watch refreshes reads fresh roomCore and preserves newly mounted spaces', async () => {
  const staleRoomState = { layout: defaultChatLayout() };
  let serverLayout: RoomLayout = defaultChatLayout();
  const h = harness({ readState: () => staleRoomState });

  // Initial mount consumes warm roomState without extra readCore roundtrip.
  h.controller.syncInitialLayout();
  assert.equal(h.readCoreQueue.length, 0);
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat'],
  );

  // Add Board: server commits Chat + Board while roomState watch still holds stale Chat.
  const withBoard = mountSpaceInLayout(h.state().layout, option('board'), false);
  const addBoard = h.controller.updateLayout(withBoard);
  assert.equal(h.writeLayoutQueue.length, 1);
  serverLayout = withBoard;
  h.writeLayoutQueue[0]!.resolve({ updated: true, layout: serverLayout });
  assert.equal(await addBoard, true);
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board'],
  );

  // Reopening the spaces menu calls real readCore to get Chat + Board.
  const reopen = h.controller.loadLayout();
  assert.equal(h.readCoreQueue.length, 1);
  h.readCoreQueue[0]!.resolve(serverLayout);
  await reopen;
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board'],
  );

  // Adding Poker builds on Chat + Board -> Chat + Board + Poker.
  const withPoker = mountSpaceInLayout(h.state().layout, option('poker'), false);
  const addPoker = h.controller.updateLayout(withPoker);
  assert.equal(h.writeLayoutQueue.length, 2);
  serverLayout = withPoker;
  h.writeLayoutQueue[1]!.resolve({ updated: true, layout: serverLayout });
  assert.equal(await addPoker, true);
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board', 'poker'],
  );

  // Confirm staleRoomState was never mutated and still held the pre-watch snapshot.
  assert.deepEqual(
    staleRoomState.layout.spaces.map((s) => s.id),
    ['chat'],
  );
});

test('late slow initial roomState response cannot clobber committed layout or invalidate in-flight roomCore', async () => {
  let roomState: { layout: RoomLayout } | null = null;
  let serverLayout: RoomLayout = defaultChatLayout();
  const h = harness({ readState: () => roomState });

  // Initial mount: slow roomState RPC has not resolved yet, so syncInitialLayout fetches roomCore.
  h.controller.syncInitialLayout();
  assert.equal(h.readCoreQueue.length, 1);
  h.readCoreQueue[0]!.resolve(serverLayout);
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat'],
  );

  // User adds Board before the slow initial roomState resolves.
  const withBoard = mountSpaceInLayout(h.state().layout, option('board'), false);
  const addBoard = h.controller.updateLayout(withBoard);
  assert.equal(h.writeLayoutQueue.length, 1);
  serverLayout = withBoard;
  h.writeLayoutQueue[0]!.resolve({ updated: true, layout: serverLayout });
  assert.equal(await addBoard, true);
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board'],
  );

  // User reopens the spaces menu, starting a fresh in-flight roomCore query.
  const reopen = h.controller.loadLayout();
  assert.equal(h.readCoreQueue.length, 2);

  // The slow initial roomState finally returns with a brand-new object reference carrying stale Chat.
  roomState = { layout: defaultChatLayout() };
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board'],
  );

  // The latest in-flight roomCore response must still be accepted with Chat + Board.
  h.readCoreQueue[1]!.resolve(serverLayout);
  await reopen;
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board'],
  );

  // Adding Poker must preserve Board and commit Chat + Board + Poker.
  const withPoker = mountSpaceInLayout(h.state().layout, option('poker'), false);
  const addPoker = h.controller.updateLayout(withPoker);
  assert.equal(h.writeLayoutQueue.length, 2);
  serverLayout = withPoker;
  h.writeLayoutQueue[1]!.resolve({ updated: true, layout: serverLayout });
  assert.equal(await addPoker, true);
  assert.deepEqual(
    h.state().layout.spaces.map((s) => s.id),
    ['chat', 'board', 'poker'],
  );
});
