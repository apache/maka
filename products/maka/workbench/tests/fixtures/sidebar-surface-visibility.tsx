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

import { host as nshHost, mount, signal, Text, View, type JSX } from 'nsh';
import type { ConversationShell } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate } from '../../../../../plugins/agent/conversations/ui/index';
import type { BrowserProject, BrowserSession } from '../../app/browsing';
import type { WorkspaceBrowserFleet } from '../../app/ComputerFilterPopover';
import { type Host, HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createRootCatalog } from '../../app/rootCatalog';
import type { RootInfo, ScopedSessionRef } from '../../app/scopedRoots';

const workspacePath = '/work/maka';
const project: BrowserProject = {
  reference: { id: 'project-1', revision: 'rev-1' },
  name: 'Maka',
  archived: false,
  available: true,
  path: workspacePath,
};

function makeSession(
  id: string,
  title: string,
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    id,
    kind: 'agent',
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
    ...overrides,
  };
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const surface = signal<'conversations' | 'rooms'>('conversations');
  const settingsOpened = signal(false);
  nshHost.on('surface', (value: unknown) => {
    if (value === 'rooms' || value === 'conversations') surface.set(value);
  });
  nshHost.on('settings', (value: unknown) => {
    settingsOpened.set(value === true);
  });

  const idleChat = makeSession('chat-idle', 'Selected idle chat', { activity: 'idle' });
  const workingChat = makeSession('chat-working', 'Active build chat', { activity: 'working' });
  const bakaChat = makeSession('baka-root', 'Baka inbox', { activity: 'idle' });
  const idleStream = () => ({ next: () => new Promise<null>(() => {}), async close() {} });

  const stubHost = {
    rootId: 'local',
    async query(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'joinedRooms') return { rooms: [] };
      if (endpoint === 'agent' && method === 'projects')
        return { kind: 'projects', projects: [project], next: null };
      if (endpoint === 'agent' && method === 'sessionGroups') return { groups: [] };
      if (endpoint === 'agent' && method === 'bakaSession') return { sessionId: bakaChat.id };
      if (endpoint === 'agent' && method === 'sessionState')
        return {
          session: workingChat,
          turns: [],
          pendingInteractions: [],
          hasMore: false,
          revision: 1,
        };
      if (endpoint === 'agent' && method === 'models') return { models: [] };
      if (endpoint === 'agent' && method === 'unreadSummary')
        return { sessions: [], baka: null, count: 0 };
      return {};
    },
    async subscribe(endpoint: string, method: string, input: { kind?: string }) {
      if (endpoint === 'agent' && method === 'catalog') {
        let first = true;
        const rows = input.kind === 'room' ? [] : [idleChat, workingChat, bakaChat];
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
      renderView: () => <View />,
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

  const exports = activate(pluginContext).exports;
  if (exports.navigation.kind !== 'view' || exports.session.kind !== 'view') {
    throw new Error('Expected navigation and session view exports');
  }

  const selected = signal<string | null>(idleChat.id);
  const selectedRef = (): ScopedSessionRef | null =>
    selected() ? { rootId: 'local', sessionId: selected()!, kind: 'agent' } : null;
  const roots = signal<RootInfo[]>([]);
  const catalog = createRootCatalog(
    () => false,
    roots,
    () => {},
  );
  const fleet: WorkspaceBrowserFleet = {
    roomActive: () => surface() === 'rooms',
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

  const conversationShell: ConversationShell = {
    get fleet() {
      return fleet;
    },
    sessionId: selected,
    visible: () => surface() === 'conversations' && !settingsOpened(),
    paneVisible: () => surface() === 'conversations' && !settingsOpened(),
    blocked: () => false,
    connectionLost: () => false,
    openSession: (id) => selected.set(id),
    openSettings: () => settingsOpened.set(true),
    sidebarShown: () => true,
    sidebarDocked: () => true,
    previewDocked: () => false,
    showSidebar() {},
    hideSidebar() {},
    dismissRoute: () => false,
    openBaka: () => selected.set(bakaChat.id),
  };

  const sidebarShell: ConversationShell = Object.defineProperty(
    Object.create(
      Object.getPrototypeOf(conversationShell),
      Object.getOwnPropertyDescriptors(conversationShell),
    ) as ConversationShell,
    'visible',
    { value: () => !settingsOpened(), enumerable: true, configurable: true },
  );

  return (
    <HostProvider value={stubHost}>
      <View style={{ flex: 1, flexDirection: 'row' }}>
        <View testID="navigation" style={{ width: 240, height: 640 }}>
          {exports.navigation.render({
            context: pluginContext,
            runtime: pluginContext.runtime,
            input: { shell: sidebarShell, fleet },
          })}
        </View>
        <View testID="main" style={{ flex: 1, height: 640 }}>
          <Text testID="surface-state">
            {`surface=${surface()} settings=${settingsOpened()} convVisible=${conversationShell.visible()}`}
          </Text>
          {exports.session.render({
            context: pluginContext,
            runtime: pluginContext.runtime,
            input: { shell: conversationShell, attach() {} },
          })}
        </View>
      </View>
    </HostProvider>
  );
}

mount(() => <Fixture />);
