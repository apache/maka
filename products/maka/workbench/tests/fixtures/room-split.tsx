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

import { mount, signal, Text, View } from 'nsh';
import type {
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
  const watchFrame = () => ({ kind: 'room', through: 0, revision: ++revision });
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
  const context = {
    configuration: {},
    services: {},
    runtime: {
      source: () => ({ revision: deployment() }),
      reloading: () => false,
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
        input: { token: string; payload: { type: string } },
      ) {
        if (method === 'roomSpaceSend') {
          lastSend.set(`${input.token}:${input.payload.type}`);
          return { ok: true };
        }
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
      async subscribe(_endpoint: string, method: string, input: { spaceId: string }) {
        if (method === 'watch') {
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
      session: () => ({
        loadDraft: async () => ({ revision: 0, text: '', attachments: [] }),
        pending: async () => [],
        watchUploads: idleStream,
      }),
    },
  } as unknown as Parameters<typeof activate>[0];
  const session = activate(context).exports.session;
  if (session.kind !== 'view') throw new Error('Expected a session view');
  const active = signal(true);
  const status = signal('');
  let pane: ConversationSessionHandle;
  const input: ConversationSessionInput = {
    active,
    shell: {
      sessionId: () => room.id,
      visible: active,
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
      </If>
      {session.render({ context, runtime: context.runtime, input })}
    </View>
  );
}

mount(() => <Fixture />);
