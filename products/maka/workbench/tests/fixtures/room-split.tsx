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
  const room = {
    id: 'room-a',
    kind: 'room',
    title: 'Split room',
    workspace: { path: '/workspace' },
  };
  const context = {
    configuration: {},
    services: {},
    runtime: { reloading: () => false, contributions: () => [] },
    application: {
      rootId: 'local',
      hasService: () => false,
      state: () => 'connected',
      pendingControls: async () => [],
      async query(_endpoint: string, method: string) {
        if (method === 'observe') return { session: room };
        if (method === 'roomState') return { topic: '', members: [], pinned: [] };
        if (method === 'history')
          return { kind: 'room', page: { items: [], before: null, after: null } };
        if (method === 'projects')
          return { kind: 'projects', revision: '1', projects: [], next: null };
        if (method === 'connections') return { connections: [{}], next: null };
        throw new Error(`Unexpected query ${method}`);
      },
      subscribe: async () => idleStream(),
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
        <Button onPress={openRooms}>Rooms</Button>
      </If>
      {session.render({ context, runtime: context.runtime, input })}
    </View>
  );
}

mount(() => <Fixture />);
