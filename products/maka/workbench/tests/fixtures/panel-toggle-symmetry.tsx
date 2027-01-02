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
  AgentHistoryChunk,
  AgentRoomMember,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type {
  ConversationSessionHandle,
  ConversationSessionInput,
  RoomWorkspaceHandle,
  RoomWorkspaceInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate } from '../../../../../plugins/agent/conversations/ui/index';
import { RoomView } from '../../../../../plugins/agent/conversations/ui/RoomView';
import { createHost, HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomTimeline } from '../../app/RoomWorkspace';
import { createResources } from '../../app/stage/resources';
import { Button, useResolvedTheme } from '@maka-agent/ui';
import { Header } from '../../app/WorkbenchHeader';

type Scene = 'stage' | 'room-guest' | 'room-members' | 'sources';

const idleStream = () => ({ next: () => new Promise(() => {}), async close() {} });

const recorded = (value: unknown) => ({
  operationId: 'op_fixture',
  reply: {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'returned', result: { kind: 'success', value } },
    },
  },
});

function StageToggleScene() {
  const sessionId = 'session-stage';
  const host = {
    rootId: 'local',
    hasService: () => false,
    localFolderPicker: true,
    pathLabel: (path: string) => path.split('/').at(-1) || path,
    query: async (_endpoint: string, method: string) => {
      if (method === 'listDir') return { entries: [] };
      if (method === 'listTerminals') return { entries: [] };
      if (method === 'diff' || method === 'gitStatus') return { files: [] };
      if (method === 'gitRevisions') return { branch: 'main', worktrees: [] };
      return {};
    },
    control: async () => recorded({}),
    subscribe: async () => idleStream(),
    session: (id: string) => ({
      sessionId: id,
      loadDraft: async () => ({ revision: 0, text: '', attachments: [] }),
      saveDraft: async (revision: number, edit: { text: string }) => ({
        ...edit,
        revision: revision + 1,
      }),
      pending: async () => [],
      watchUploads: idleStream,
    }),
  } as unknown as Host;

  const resources = createResources(host, {
    sessions: () => [sessionId],
    blocked: () => false,
    directory: () => '/workspace/demo',
    report: () => {},
  });

  const browser = {
    navigationDocked: true,
    previewDocked: false,
    expanded: true,
    hidden: false,
    toggle: () => {},
  };

  return (
    <HostProvider value={host}>
      <View
        style={{
          flex: 1,
          backgroundColor: useResolvedTheme().colors.background,
          gap: 8,
          padding: 8,
        }}
      >
        <Header
          title="Stage Toggle"
          workspace="/workspace/demo"
          commands={() => {}}
          browser={browser}
          files={() => resources.openFiles({ sessionId })}
          toggleFiles={() => resources.toggleFiles({ sessionId })}
          filesOpen={resources.filesOpen(sessionId)}
          filesOpener={(node) => resources.attachOpener(sessionId, node)}
          stage={{
            open: resources.shown(),
            toggle: () => resources.toggleStage({ sessionId }),
          }}
        />
        <View style={{ flexDirection: 'row', gap: 6 }}>
          <Button onPress={() => resources.openFiles({ sessionId })}>Open Files One-way</Button>
          <Button onPress={() => resources.openLaunchpad({ sessionId })}>Open Launchpad</Button>
          <Button onPress={() => resources.toggleTerminal(sessionId)}>Toggle Terminal</Button>
        </View>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Text>{`shown:${resources.shown()}`}</Text>
          <Text>{`active:${String(resources.active())}`}</Text>
          <Text>{`sections:${resources.openSections().join(',')}`}</Text>
        </View>
      </View>
    </HostProvider>
  );
}

function RoomGuestScene() {
  const reconnectingMode = signal(false);
  const sideId = signal<string | null>(null);
  const hostRootId = 'a'.repeat(64);
  const guestSessionId = `maka://root/${hostRootId}/session/room-guest`;
  const members: AgentRoomMember[] = [
    {
      sessionId: 'host_agent_1',
      title: 'Host Builder',
      workspacePath: '/workspace',
      activity: 'idle',
      addedAt: 1,
      archived: false,
      unavailable: false,
    },
    {
      sessionId: 'guest_agent_guest-1',
      title: 'My Guest Agent',
      workspacePath: '/workspace',
      activity: 'idle',
      addedAt: 2,
      archived: false,
      unavailable: false,
    },
  ];
  let breakLink: ((err: Error) => void) | null = null;
  const host = {
    rootId: 'local',
    hasService: () => false,
    query: async (_endpoint: string, method: string) => {
      if (method === 'roomState') return { topic: '', members, pinned: [] };
      if (method === 'history') {
        return { kind: 'room', page: { through: 0, before: null, after: null, items: [] } };
      }
      if (method === 'roomSpaces') return { packages: [] };
      if (method === 'connections') return { connections: [], next: null };
      return {};
    },
    control: async (method: string) => {
      if (method === 'roomManage') {
        return recorded({
          kind: 'core',
          core: { layout: { primary: 'chat', spaces: [], bindings: [] } },
        });
      }
      return recorded({});
    },
    subscribe: async (_endpoint: string, method: string) => {
      if (method === 'watchRoom') {
        let sentFirst = false;
        return {
          async next() {
            if (reconnectingMode()) return new Promise(() => {});
            if (!sentFirst) {
              sentFirst = true;
              return {
                kind: 'room',
                through: 0,
                revision: 1,
                link: { kind: 'direct', rttMs: 42 },
              };
            }
            return new Promise((_resolve, reject) => {
              breakLink = reject;
            });
          },
          async close() {},
        };
      }
      return idleStream();
    },
    session: () => ({
      loadDraft: async () => ({ revision: 0, text: '', attachments: [] }),
      saveDraft: async (revision: number, edit: { text: string }) => ({
        ...edit,
        revision: revision + 1,
      }),
      pending: async () => [],
      watchUploads: idleStream,
    }),
  } as unknown as Host;

  const browser = () => ({
    navigationDocked: true,
    previewDocked: false,
    expanded: true,
    hidden: false,
    toggle: () => {},
  });

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, backgroundColor: useResolvedTheme().colors.background }}>
        <View style={{ flexDirection: 'row', gap: 6, padding: 4 }}>
          <Button
            onPress={() => {
              reconnectingMode.set(true);
              breakLink?.(new Error('link lost'));
            }}
          >
            Simulate Reconnecting
          </Button>
        </View>
        <View style={{ flex: 1, flexDirection: 'row', minHeight: 0 }}>
          <View style={{ flex: 1, minWidth: 0 }}>
            <RoomTimeline
              guest={{
                activity: 'idle',
                sessionId: guestSessionId,
                membershipId: 'guest-1',
                title: 'Guest Room',
                hostName: 'Home',
                homeRootId: hostRootId,
                roomId: 'room-guest',
                mode: 'chat_only',
                name: 'Guest',
              }}
              guestLocalSessionId={() => 'local_guest_session'}
              sessionId={guestSessionId}
              host={host}
              visible={() => true}
              foreground={() => true}
              title={() => 'Guest Room'}
              browser={browser}
              inspecting={() => sideId()}
              name={(id) =>
                id === 'host_agent_1'
                  ? 'Host Builder'
                  : id === 'guest_agent_guest-1'
                    ? 'My Guest Agent'
                    : id
              }
              resolveNames={async () => {}}
              searchSessions={async () => []}
              openAgent={(id) => sideId.set(id)}
              toggleAgent={(id) => sideId.set(sideId() === id ? null : id)}
              openLink={async () => {}}
              attach={() => {}}
            />
          </View>
          <If when={sideId() !== null}>
            <View
              testID="guest-side-pane"
              style={{ width: 260, backgroundColor: useResolvedTheme().colors.surface }}
            >
              <Text>{`Side:${sideId()}`}</Text>
            </View>
          </If>
        </View>
      </View>
    </HostProvider>
  );
}

function RoomMembersScene() {
  const room = {
    id: 'room-members',
    kind: 'room',
    title: 'Members Room',
    workspace: { path: '/workspace' },
  };
  const localMember: AgentRoomMember = {
    sessionId: 'local_1',
    title: 'Local Builder',
    workspacePath: '/workspace',
    activity: 'idle',
    addedAt: 1,
    archived: false,
    unavailable: false,
  };
  const guestPeer: AgentRoomMember = {
    sessionId: 'guest_agent_peer',
    title: 'Guest Reviewer',
    workspacePath: '/workspace',
    activity: 'idle',
    addedAt: 2,
    archived: false,
    unavailable: false,
  };
  const context = {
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
      query: async (_endpoint: string, method: string) => {
        if (method === 'joinedRooms') return { rooms: [] };
        if (method === 'observe') return { session: room };
        if (method === 'roomState') {
          return { topic: '', members: [localMember, guestPeer], pinned: [] };
        }
        if (method === 'roomSpaces') return { packages: [] };
        if (method === 'history') {
          return {
            kind: 'room',
            page: {
              through: 1,
              before: null,
              after: null,
              items: [
                {
                  id: 'msg-1',
                  sequence: 1,
                  at: 1000,
                  author: { kind: 'human' },
                  content: {
                    text: 'Kickoff [Check Local](maka://session/local_1)',
                    attachments: [],
                  },
                  mentions: ['local_1'],
                  deliveryStates: [{ kind: 'waiting', sessionId: 'local_1', messageId: 'msg-1' }],
                  reactions: [],
                },
              ],
            },
          };
        }
        if (method === 'list') {
          return { kind: 'projects', revision: '1', projects: [], next: null };
        }
        if (method === 'connections') return { connections: [], next: null };
        return {};
      },
      control: async (method: string) => {
        if (method === 'roomManage') {
          return recorded({
            kind: 'core',
            core: { layout: { primary: 'chat', spaces: [], bindings: [] } },
          });
        }
        return recorded({});
      },
      subscribe: async (_endpoint: string, method: string) => {
        if (method === 'watchRoom' || method === 'watch') {
          let first = true;
          return {
            async next() {
              if (first) {
                first = false;
                return { kind: 'room', through: 1, revision: 1 };
              }
              return new Promise(() => {});
            },
            async close() {},
          };
        }
        return idleStream();
      },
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

  const host = createHost(context.application);
  const owner = signal<RoomWorkspaceHandle<JSX.Element> | null>(null);
  const input: RoomWorkspaceInput<JSX.Element> = {
    sessionId: () => room.id,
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
    <View
      style={{
        flex: 1,
        flexDirection: 'row',
        backgroundColor: useResolvedTheme().colors.background,
      }}
    >
      <View style={{ flex: 1, minWidth: 0 }}>
        <RoomView
          host={host}
          runtime={context.runtime}
          input={input}
          renderSide={(sideInput) => (
            <View
              testID="room-side-pane"
              style={{ width: 280, backgroundColor: useResolvedTheme().colors.surface }}
            >
              <Text>{`Side:${sideInput.sessionId()}`}</Text>
            </View>
          )}
        />
      </View>
      <Each of={owner()?.sides() ?? []} key={(pane) => pane}>
        {(pane) => pane().render()}
      </Each>
    </View>
  );
}

function SourcesScene() {
  const sessionId = 'session-sources';
  const sessionRow = {
    id: sessionId,
    kind: 'agent',
    title: 'Sources Check',
    revision: 1,
    parentSessionId: null,
    archived: false,
    pinned: false,
    workspace: { path: '/workspace/demo' },
    permissions: { access: 'workspace_write', requestPermissions: false },
    updatedAt: 1000,
    createdAt: 1000,
  };
  const chunks: AgentHistoryChunk[] = [
    {
      role: 'user',
      field: 'body',
      offset: 0,
      text: 'First question',
      turnId: 'turn-1',
      position: { kind: 'live', sequence: 1, fact: 'f1', itemIndex: 0 },
      order: { path: [1], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      offset: 0,
      text: 'Older answer with citation',
      finalOutput: true,
      runId: 'run-1',
      turnId: 'turn-1',
      position: { kind: 'live', sequence: 2, fact: 'f2', itemIndex: 0 },
      order: { path: [2], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      offset: 0,
      text: 'Older Reference',
      finalOutput: true,
      sourceCitation: true,
      citation: { kind: 'url', url: 'https://older.example.test/doc', title: 'Older Doc' },
      runId: 'run-1',
      turnId: 'turn-1',
      position: { kind: 'live', sequence: 3, fact: 'f3', itemIndex: 0 },
      order: { path: [3], itemIndex: 0 },
    },
    {
      role: 'user',
      field: 'body',
      offset: 0,
      text: 'Second question',
      turnId: 'turn-2',
      position: { kind: 'live', sequence: 4, fact: 'f4', itemIndex: 0 },
      order: { path: [4], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      offset: 0,
      text: 'Latest answer with citation',
      finalOutput: true,
      runId: 'run-2',
      turnId: 'turn-2',
      position: { kind: 'live', sequence: 5, fact: 'f5', itemIndex: 0 },
      order: { path: [5], itemIndex: 0 },
    },
    {
      role: 'assistant',
      field: 'body',
      offset: 0,
      text: 'Latest Reference',
      finalOutput: true,
      sourceCitation: true,
      citation: { kind: 'url', url: 'https://latest.example.test/doc', title: 'Latest Doc' },
      runId: 'run-2',
      turnId: 'turn-2',
      position: { kind: 'live', sequence: 6, fact: 'f6', itemIndex: 0 },
      order: { path: [6], itemIndex: 0 },
    },
  ] as unknown as AgentHistoryChunk[];

  const context = {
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
      commandEnabled: () => false,
      resolveView: () => undefined,
      handleViews: () => () => {},
    },
    application: {
      rootId: 'local',
      localFolderPicker: true,
      hasService: () => false,
      state: () => 'connected',
      onStateChange: () => () => {},
      pathLabel: (path: string) => path.split('/').at(-1) || path,
      assetUri: (value: string) => value,
      openBrowser: async () => {},
      recentWorkspaces: async () => [],
      setRecentWorkspace: async () => {},
      recentModel: async () => null,
      setRecentModel: async (m: unknown) => m,
      pendingControls: async () => [],
      query: async (_endpoint: string, method: string) => {
        if (method === 'bakaSession') return { sessionId: 'other-baka-session' };
        if (method === 'bakaOutbox') return { isBaka: false, sessionId: null, messages: [] };
        if (method === 'observe') {
          return {
            session: sessionRow,
            through: 6,
            state: { kind: 'idle' },
          };
        }
        if (method === 'history') {
          return {
            kind: 'ready',
            through: 6,
            before: null,
            after: null,
            chunks,
          };
        }
        if (method === 'list' || method === 'projects') {
          return {
            kind: 'projects',
            revision: '1',
            projects: [{ workspacePath: '/workspace/demo', sessions: [sessionRow] }],
            next: null,
          };
        }
        if (method === 'sessionMetadata') return { sessions: [sessionRow] };
        if (method === 'pendingInteractions') return { entries: [] };
        if (method === 'execution') return { state: { kind: 'idle' } };
        if (method === 'externalAgents') return { agents: [] };
        if (method === 'connections') return { connections: [], next: null };
        if (method === 'gitRevisions') return { branch: 'main', worktrees: [] };
        if (method === 'gitStatus' || method === 'diff') return { files: [] };
        if (method === 'sessionPermissions') {
          return { access: 'workspace_write', requestPermissions: false };
        }
        return {};
      },
      control: async () => recorded({}),
      subscribe: async (_endpoint: string, method: string) => {
        if (method === 'watch') {
          let sent = false;
          return {
            async next() {
              if (!sent) {
                sent = true;
                return { kind: 'ready', through: 6, state: { kind: 'idle' } };
              }
              return new Promise(() => {});
            },
            async close() {},
          };
        }
        return idleStream();
      },
      session: (id: string) => ({
        sessionId: id,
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

  const { session } = activate(context).exports;
  if (session.kind !== 'view') throw new Error('Expected session view');
  const active = signal(true);
  const selected = signal<string | null>(sessionId);
  const input: ConversationSessionInput = {
    active,
    shell: {
      sessionId: selected,
      visible: active,
      paneVisible: active,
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
    },
    attach(_pane: ConversationSessionHandle) {},
  };

  return (
    <View style={{ flex: 1, backgroundColor: useResolvedTheme().colors.background }}>
      {session.render({ context, runtime: context.runtime, input })}
    </View>
  );
}

mount(() => {
  installWorkbenchLocaleCatalog();
  const scene = signal<Scene>('stage');
  return (
    <View style={{ flex: 1, backgroundColor: useResolvedTheme().colors.background }}>
      <View style={{ flexDirection: 'row', gap: 6, padding: 6 }}>
        <Button onPress={() => scene.set('stage')}>Scene:stage</Button>
        <Button onPress={() => scene.set('room-guest')}>Scene:room-guest</Button>
        <Button onPress={() => scene.set('room-members')}>Scene:room-members</Button>
        <Button onPress={() => scene.set('sources')}>Scene:sources</Button>
      </View>
      <View style={{ flex: 1, minHeight: 0 }}>
        <If when={scene() === 'stage'}>
          <StageToggleScene />
        </If>
        <If when={scene() === 'room-guest'}>
          <RoomGuestScene />
        </If>
        <If when={scene() === 'room-members'}>
          <RoomMembersScene />
        </If>
        <If when={scene() === 'sources'}>
          <SourcesScene />
        </If>
      </View>
    </View>
  );
});
