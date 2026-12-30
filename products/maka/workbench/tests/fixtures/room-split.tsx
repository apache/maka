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

import { mount, signal, Text, View, type JSX } from 'nsh';
import type {
  RoomWorkspaceHandle,
  RoomWorkspaceInput,
  ConversationSessionHandle,
  ConversationSessionInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate } from '../../../../../plugins/agent/conversations/ui/index';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { Button } from '../../app/ui';

function Fixture() {
  installWorkbenchLocaleCatalog();
  const idleStream = () => ({ next: () => new Promise(() => {}), async close() {} });
  let primary = 'chat';
  let revision = 0;
  const deployment = signal(1);
  const reads = signal(0);
  const connections = signal(0);
  const lastSend = signal('');
  const roomMain = signal(false);
  const watchFrame = () => ({ kind: 'room', through: roomMain() ? 1 : 0, revision: ++revision });
  let publish: (frame: ReturnType<typeof watchFrame>) => void;
  const showSpace = (id: string) => {
    primary = id;
    publish(watchFrame());
  };
  const room = {
    id: 'room-a',
    kind: 'room',
    title: 'Split room',
    workspace: { path: '/workspace' },
  };
  const guest = {
    sessionId: `maka://root/${'a'.repeat(64)}/session/room-b`,
    membershipId: 'member-b',
    title: 'Joined room',
    hostName: 'Home',
    homeRootId: 'a'.repeat(64),
    roomId: 'room-b',
    mode: 'chat_only',
    name: 'Guest',
  };
  const selected = signal(room.id);
  const status = signal('');
  const pendingSave = signal('');
  let finishSave: () => void;
  let saved = '';
  const context = {
    configuration: {},
    services: {},
    runtime: {
      source: () => ({ revision: deployment() }),
      reloading: () => false,
      ready: () => true,
      stages: () => [],
      handleStages: () => () => {},
      stageForScheme: () => undefined,
      contributions: () => [],
    },
    application: {
      rootId: 'local',
      hasService: () => false,
      state: () => 'connected',
      pendingControls: async () => [],
      async query(
        _endpoint: string,
        method: string,
        input: { sessionId: string; token: string; payload: { type: string } },
      ) {
        if (method === 'roomSpaceSend') {
          lastSend.set(`${input.token}:${input.payload.type}`);
          return { ok: true };
        }
        if (method === 'joinedRooms') return { rooms: [guest] };
        if (method === 'sessionMetadata')
          return {
            sessions: [
              {
                id: room.id,
                kind: room.kind,
                title: room.title,
                workspacePath: room.workspace.path,
                parentSessionId: null,
                ancestorIds: [],
                archived: false,
              },
            ],
          };
        if (method === 'observe') return { session: room };
        if (method === 'roomSpaces') {
          const packages = ['first', 'second', 'rebuild']
            .slice(0, deployment())
            .map((revision) => ({
              package: { id: 'maka.room.poker', revision },
              version: revision === 'first' ? '1.0.0' : '1.1.0',
              spaces: [{ id: 'main', displayName: 'Poker' }],
            }));
          return { packages };
        }
        if (method === 'roomState') return { topic: '', members: [], pinned: [] };
        if (method === 'resolveFileLink') {
          status.set('Resolved from ' + input.sessionId);
          return { absolute: '/workspace/guide.txt' };
        }
        if (method === 'history' && roomMain() && input.sessionId === room.id) {
          return {
            kind: 'room',
            page: {
              through: 1,
              before: null,
              after: null,
              items: [
                {
                  id: 'post-1',
                  sequence: 1,
                  at: 1000,
                  author: {
                    kind: 'session',
                    execution: { sessionId: 'writer', turnId: 't', runId: 'r' },
                  },
                  content: {
                    text: '[Guide](file:///workspace/guide.txt)',
                    attachments: [
                      {
                        index: 0,
                        name: 'notes.txt',
                        bytes: 10,
                        mimeType: 'text/plain',
                        kind: 'file',
                      },
                    ],
                  },
                  mentions: [],
                  deliveries: [],
                  reactions: [],
                  pinned: false,
                },
              ],
            },
          };
        }
        if (method === 'history')
          return { kind: 'room', page: { items: [], before: null, after: null } };
        if (method === 'projects')
          return { kind: 'projects', revision: '1', projects: [], next: null };
        if (method === 'connections') return { connections: [{}], next: null };
        throw new Error(`Unexpected query ${method}`);
      },
      async control(method: string) {
        if (method !== 'roomManage') throw new Error(`Unexpected control ${method}`);
        reads.update((n) => n + 1);
        const spaces = ['chat', 'poker', 'arena'].map((id) => ({
          id,
          package: `maka.room.${id}`,
          entry: 'main',
        }));
        const value = { kind: 'core', core: { layout: { primary, spaces, bindings: [] } } };
        const outcome = { kind: 'returned', result: { kind: 'success', value } };
        return { operationId: 'read', reply: { receipt: { kind: 'recorded', outcome } } };
      },
      async subscribe(
        _endpoint: string,
        method: string,
        input: { spaceId: string; sessionId: string },
      ) {
        if (method === 'watchRoom' && input.sessionId === guest.sessionId)
          status.set('Watching joined room');
        if (method === 'watch' || method === 'watchRoom') {
          let first = true;
          return {
            async next() {
              if (first) {
                first = false;
                return watchFrame();
              }
              return new Promise((resolve) => {
                publish = resolve;
              });
            },
            async close() {},
          };
        }
        if (method !== 'roomSpaceConnect') return idleStream();
        connections.update((n) => n + 1);
        const frames = [
          {
            kind: 'connected',
            token: input.spaceId + revision,
            capabilities: [],
            uiRuntime: 'webview',
            uiSource: '<html></html>',
          },
        ];
        return { ...idleStream(), next: async () => frames.shift() ?? new Promise(() => {}) };
      },
      session: (sessionId: string) => ({
        loadDraft: async () => ({ revision: 0, text: '', attachments: [] }),
        async saveDraft(revision: number, edit: { text: string }) {
          await new Promise<void>((resolve) => {
            finishSave = resolve;
            pendingSave.set(`${sessionId} ${edit.text}`);
          });
          saved = pendingSave();
          pendingSave.set('');
          return { ...edit, revision: revision + 1 };
        },
        pending: async () => [],
        watchUploads: idleStream,
      }),
    },
  } as unknown as Parameters<typeof activate>[0];
  const { session, rooms } = activate(context).exports;
  const MainRoom = () => {
    if (rooms.kind !== 'view') throw new Error('Expected rooms view');
    const owner = signal<RoomWorkspaceHandle<JSX.Element> | null>(null);
    const input: RoomWorkspaceInput<JSX.Element> = {
      sessionId: () => null,
      selectRoom: () => true,
      agentSessionId: () => null,
      active: () => true,
      visible: () => true,
      blocked: () => false,
      sidebarExpanded: () => false,
      setSidebarExpanded() {},
      sidebarWidth: () => 240,
      openSettings() {},
      openSession() {},
      openRoom() {},
      attach: owner.set,
    };
    return (
      <View style={{ flex: 1 }}>
        <Button onPress={() => owner()!.openBeside!(room.id)}>Open side room</Button>
        <If when={owner()?.previewShown()}>
          <Text>Room stage visible</Text>
          <Button onPress={() => owner()!.closePreview()}>Close room stage</Button>
        </If>
        <View style={{ flex: 1, flexDirection: 'row' }}>
          {rooms.render({ context, runtime: context.runtime, input })}
          <Each of={owner()?.sides() ?? []} key={(pane) => pane}>
            {(pane) => pane().render()}
          </Each>
        </View>
      </View>
    );
  };
  if (session.kind !== 'view') throw new Error('Expected a session view');
  const active = signal(true);
  let pane: ConversationSessionHandle;
  const input: ConversationSessionInput = {
    active,
    shell: {
      sessionId: selected,
      visible: active,
      paneVisible: active,
      openInMain: (id: string) => status.set(id === guest.sessionId ? 'Joined room in main' : id),
      blocked: () => false,
      connectionLost: () => false,
      openSession: async () => false,
      openSettings() {},
      sidebarShown: () => false,
      sidebarDocked: () => false,
      previewDocked: () => false,
      showSidebar() {},
      hideSidebar() {},
      dismissRoute: () => false,
      closePane() {},
    },
    attach(handle) {
      pane = handle;
    },
  };
  const flush = async () => {
    status.set('Flushing');
    const ok = await pane.flushDraft!();
    status.set(ok && !pane.hasUnsavedDraft!() ? `Flushed ${saved}` : 'Draft pending');
  };
  const openRooms = async () => {
    if (await pane.leave()) active.set(false);
  };
  const switchComputer = async (current: boolean) => {
    status.set((await pane.leave(() => current)) ? 'Other computer' : 'Switch cancelled');
  };
  return (
    <View style={{ flex: 1 }}>
      <If
        when={active()}
        else={
          <View>
            <Text>Rooms active</Text>
            <Button onPress={() => switchComputer(false)}>Superseded switch</Button>
            <Button onPress={() => switchComputer(true)}>Switch computer</Button>
            <Text>{status()}</Text>
          </View>
        }
      >
        <View style={{ flexDirection: 'row' }}>
          <Button onPress={openRooms}>Rooms</Button>
          <Button onPress={() => deployment.update((n) => n + 1)}>Deploy</Button>
          <Button onPress={() => showSpace('poker')}>Poker</Button>
          <Button onPress={() => showSpace('arena')}>Arena</Button>
          <Button onPress={() => showSpace('chat')}>Chat only</Button>
          <Text>{lastSend()}</Text>
          <Text>{() => `reads:${reads()} connections:${connections()}`}</Text>
        </View>
        <View style={{ flexDirection: 'row' }}>
          <Button onPress={() => selected.set(guest.sessionId)}>Joined</Button>
          <Button onPress={() => roomMain.set(true)}>Room main</Button>
          <If when={pendingSave()}>
            <Button onPress={flush}>Flush</Button>
            <Button onPress={() => finishSave()}>Finish save</Button>
            <Text>{pendingSave()}</Text>
          </If>
          <Text>{status()}</Text>
        </View>
      </If>
      <If when={roomMain()} else={session.render({ context, runtime: context.runtime, input })}>
        <MainRoom />
      </If>
    </View>
  );
}

mount(() => <Fixture />);
