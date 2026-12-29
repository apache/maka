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

import { mount, signal, View, type JSX } from 'nsh';
import type {
  RoomWorkspaceHandle,
  RoomWorkspaceInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate } from '../../../../../plugins/agent/conversations/ui/index';
import { createBrowsing, type BrowserProject, type BrowserSession } from '../../app/browsing';
import type { WorkspaceBrowserFleet } from '../../app/ComputerFilterPopover';
import { type Host, HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createRootCatalog } from '../../app/rootCatalog';
import type { RootInfo, ScopedSessionRef } from '../../app/scopedRoots';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

const workspacePath = '/work/maka';
const project: BrowserProject = {
  reference: { id: 'project-1', revision: 'rev-1' },
  name: 'Maka',
  archived: false,
  available: true,
  path: workspacePath,
};

function makeSession(id: string, title: string, kind: 'agent' | 'room'): BrowserSession {
  return {
    id,
    kind,
    revision: 1,
    title,
    labels: [],
    updatedAt: Date.now(),
    archived: false,
    pinned: false,
    parentSessionId: null,
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: 'msg-1',
    branch: null,
    permissions: { access: 'workspace_write', requestPermissions: true },
    boundaryRevision: 1,
    binding: { id: '47a24946-26e1-4451-9584-19e5120dfab8', permissionEpoch: 1 },
    dataSource: {
      stateDomain: '0'.repeat(64),
      deployment: '47a24946-26e1-4451-9584-19e5120dfab8',
      namespace: [],
    },
    workspace: { projectId: project.reference.id, path: workspacePath },
  };
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const room = makeSession('room-prod', 'Production room', 'room');
  const chat = makeSession('chat-1', 'Main chat', 'agent');
  const idleStream = () => ({ next: () => new Promise<null>(() => {}), async close() {} });
  const stubHost = {
    rootId: 'local',
    async query(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'joinedRooms') return { rooms: [] };
      if (endpoint === 'agent' && method === 'projects')
        return { kind: 'projects', projects: [project], next: null };
      if (endpoint === 'agent' && method === 'sessionGroups') return { groups: [] };
      return {};
    },
    async subscribe(endpoint: string, method: string, input: { kind?: string }) {
      if (endpoint === 'agent' && method === 'catalog') {
        let first = true;
        const rows = input.kind === 'room' ? [room] : [chat];
        return {
          async next() {
            if (first) {
              first = false;
              return { sessions: rows, after: null, revision: '1', needsYouCount: 0 };
            }
            return new Promise<null>(() => {});
          },
          async close() {},
        };
      }
      return idleStream();
    },
    async control() {
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: {} } },
          },
        },
      };
    },
    async mutation() {
      return {
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: {} } },
          },
        },
      };
    },
  } as unknown as Host;

  const pluginContext = {
    configuration: {},
    services: {},
    runtime: {
      source: () => ({ revision: 1 }),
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
      query: stubHost.query.bind(stubHost),
      subscribe: stubHost.subscribe.bind(stubHost),
      control: stubHost.control.bind(stubHost),
      mutation: stubHost.mutation.bind(stubHost),
      session: () => ({
        loadDraft: async () => ({ revision: 0, text: '', attachments: [] }),
        saveDraft: async (revision: number, edit: { text: string }) => ({
          ...edit,
          revision: revision + 1,
        }),
        pending: async () => [],
        watchUploads: idleStream,
      }),
    },
  } as unknown as Parameters<typeof activate>[0];
  const { rooms } = activate(pluginContext).exports;
  if (rooms.kind !== 'view') throw new Error('Expected rooms view export');

  const owner = signal<RoomWorkspaceHandle<JSX.Element> | null>(null);
  const selected = signal<string | null>(chat.id);
  const selectedRef = (): ScopedSessionRef | null =>
    selected() ? { rootId: 'local', sessionId: selected()!, kind: 'agent' } : null;
  const roots = signal<RootInfo[]>([]);
  const browsing = createBrowsing(stubHost);
  const catalog = createRootCatalog(
    () => false,
    roots,
    () => {},
  );
  const roomInput: RoomWorkspaceInput<JSX.Element> = {
    sessionId: () => null,
    selectRoom: () => true,
    agentSessionId: () => selected(),
    active: () => false,
    visible: () => false,
    blocked: () => false,
    sidebarExpanded: () => true,
    setSidebarExpanded() {},
    sidebarWidth: () => 240,
    openSettings() {},
    openSession: (id) => selected.set(id),
    openRoom() {},
    attach: owner.set,
  };
  const fleet: WorkspaceBrowserFleet = {
    roomActive: () => false,
    roomWorkspace: () => owner(),
    localRootId: 'local',
    activeRootId: () => 'local',
    roots,
    wslEnvs: () => [],
    selectedRef,
    catalog,
    computerFilter: () => null,
    setComputerFilter() {},
    openSession: (ref) => selected.set(ref.sessionId),
    newConversationOn() {},
    newConversationMulti() {},
    activateWsl() {},
    openRemoteSettings() {},
    openOfflineMirror() {},
  };

  return (
    <HostProvider value={stubHost}>
      <View style={{ flex: 1, flexDirection: 'row' }}>
        <View testID="navigation" style={{ width: 240, height: 640 }}>
          <WorkspaceBrowser
            fleet={fleet}
            browsing={browsing}
            docked={() => true}
            connectionLost={() => false}
            selected={selected}
            switching={() => false}
            focusRequest={() => false}
            focusHandled={() => {}}
            attach={() => {}}
            close={() => {}}
            collapse={() => {}}
            selectSession={async (id) => {
              selected.set(id);
              return true;
            }}
            create={async () => {}}
            newConversation={() => {}}
            settings={() => {}}
            search={() => {}}
            changeSession={async () => {}}
          />
        </View>
        <View style={{ width: 0, height: 0, overflow: 'hidden' }}>
          {rooms.render({
            context: pluginContext,
            runtime: pluginContext.runtime,
            input: roomInput,
          })}
        </View>
      </View>
    </HostProvider>
  );
}

mount(Fixture);
