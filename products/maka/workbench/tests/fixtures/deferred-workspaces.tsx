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

import { host, mount, signal, Text, untracked, View, type JSX } from 'nsh';
import { Window } from 'nsh/desktop';
import type {
  UiContext,
  UiHost,
  UiRuntime,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  ConversationSessionInput,
  RoomWorkspaceInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate } from '../../app/App';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

mount(() => {
  installWorkbenchLocaleCatalog();

  const counts = {
    navigation: 0,
    session: 0,
    preview: 0,
    rooms: 0,
    settings: 0,
  };
  let allowLeave = false;
  let capturedShell: ConversationSessionInput['shell'] | null = null;
  let pendingRooms: RoomWorkspaceInput<JSX.Element> | null = null;
  let mountedInitialRoom: string | null = null;
  const openedRooms: (string | null)[] = [];
  const selectedRoom = signal<string | null>(null);
  const status = signal('init');

  const updateStatus = (extra?: string) => {
    status.set(
      `rooms=${counts.rooms} settings=${counts.settings} init=${mountedInitialRoom ?? 'none'} opened=${openedRooms.join(',')} selected=${selectedRoom() ?? 'none'}${extra ? ` ${extra}` : ''}`,
    );
  };

  const sessionHandle = {
    title: () => 'Test session',
    leave: async () => allowLeave,
    kind: async (sessionId: string) => (sessionId.startsWith('room-') ? 'room' : 'agent'),
    openBot: async () => 'bot',
  };

  const runtime = {
    source: () => ({ stateDomain: 'test', deployment: 'test', revision: 1 }),
    root: () => null,
    ready: () => true,
    contributions: () => [],
    panels: () => [],
    settings: () => [],
    renderer: () => undefined,
    view: () => {
      throw new Error('unexpected view()');
    },
    renderView(target, _contract, input) {
      const id = target.id as keyof typeof counts;
      if (id in counts) counts[id] += 1;
      if (id === 'session') {
        const sessionInput = input as ConversationSessionInput;
        capturedShell = sessionInput.shell;
        void Promise.resolve().then(() => sessionInput.attach(sessionHandle));
      } else if (id === 'rooms') {
        const roomInput = input as RoomWorkspaceInput<JSX.Element>;
        mountedInitialRoom = untracked(roomInput.sessionId);
        pendingRooms = roomInput;
      }
      void Promise.resolve().then(() => updateStatus());
      return <Text>{`view:${id}`}</Text>;
    },
    render: () => <View />,
    openPanel: () => {},
    commandEnabled: () => false,
    invoke: async () => false,
    handlePanels: () => () => {},
    locale: () => 'en',
    setLocale: () => {},
    reloading: () => false,
    updateError: () => null,
    retryUpdates: () => {},
  } as unknown as UiRuntime<JSX.Element>;

  const context: UiContext<UiHost, JSX.Element> = {
    source: { stateDomain: 'test', deployment: 'test', revision: 1 },
    instance: ['00000000-0000-0000-0000-000000000001'],
    package: { id: 'maka.workbench', digest: 'sha256-test' },
    configuration: {
      navigation: { path: ['conv'], id: 'navigation' },
      session: { path: ['conv'], id: 'session' },
      preview: { path: ['files'], id: 'preview' },
      rooms: { path: ['conv'], id: 'rooms' },
      settings: { path: ['settings'], id: 'settings' },
    },
    host: {} as UiHost,
    application: {} as UiHost,
    services: {},
    operations: {
      pending: async () => [],
      recover: async () => {
        throw new Error('unused');
      },
      abandon: async () => {
        throw new Error('unused');
      },
    },
    runtime,
    statusItems: {
      capabilities: async () => ({
        supported: false,
        platform: 'test',
        maxItemsPerOwner: 0,
        maxSvgBytes: 0,
        maxMenuItems: 0,
        maxMenuDepth: 0,
      }),
      upsert: async (item) => ({ supported: false, id: item.id }),
      remove: async () => ({ supported: false, removed: false }),
      clear: async () => ({ supported: false, removed: 0 }),
      onClick: () => () => {},
      onMenuSelect: () => () => {},
      onScroll: () => () => {},
    },
    restored: {
      selection: host.params.remoteRooms
        ? { rootId: 'remote', sessionId: 'room-a', kind: 'room' }
        : { rootId: 'test', sessionId: null, kind: 'agent' },
      sideSessionIds: [],
      sidebarExpanded: true,
      settings: null,
    },
    locale: () => 'en',
    asset: (p) => p,
    openPanel: () => {},
  };

  const activation = activate(context);
  const root = activation.exports.root;
  if (!root || root.kind !== 'root') throw new Error('missing root export');

  const results: string[] = [];
  host.on('allowLeave', (allowed: boolean) => {
    allowLeave = allowed;
  });
  host.on('openRoom', (roomId: string) => {
    void capturedShell!.openSession(roomId).then((ok) => {
      results.push(`${roomId}:${ok}`);
      updateStatus(`res=${results.join(',')}`);
    });
  });
  host.on('attachRooms', () => {
    const rooms = pendingRooms;
    pendingRooms = null;
    rooms?.attach({
      title: () => 'Rooms',
      open: async (id) => {
        openedRooms.push(id);
        if (!rooms.selectRoom(id)) return false;
        selectedRoom.set(id);
        updateStatus(`res=${results.join(',')}`);
        return true;
      },
      flush: async () => {},
    });
  });
  host.on('openSettings', () => {
    capturedShell!.openSettings();
    updateStatus(`res=${results.join(',')}`);
  });
  host.on('closeSettings', () => {
    capturedShell!.dismissRoute();
    updateStatus(`res=${results.join(',')}`);
  });

  return (
    <Window id="main" title="Maka">
      <View style={{ flex: 1 }}>
        <Text>{status()}</Text>
        {root.render({ context, runtime })}
      </View>
    </Window>
  );
});
