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

import { host as shell, mount, signal, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import type { AgentSession } from '../../../../../packages/plugin-sdk/src/index.js';
import type { Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { CHAT_PACKAGE } from '../../app/roomSpacesCore';
import { createRoomWorkspace } from '../../app/RoomWorkspace';

const ROOM_ID = 'room-offpage';
const MEMBER_ID = 'agent-member-1';

const recorded = (value: unknown) => ({
  operationId: 'op_fixture',
  reply: {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'returned', result: { kind: 'success', value } },
    },
  },
});

const idleStream = () => ({
  next: () => new Promise<never>(() => {}),
  close: async () => {},
});

const OFFPAGE_SESSION: AgentSession = {
  id: ROOM_ID,
  kind: 'room',
  title: 'Offpage Local Room',
  automaticTitle: false,
  revision: 3,
  createdAt: 1000,
  updatedAt: 2000,
  activity: 'idle',
  pinned: false,
  archived: false,
  incognito: false,
  labels: [],
  workspace: { kind: 'directory', path: '/work/offpage-project' },
  unreadCount: 0,
  hasUnread: false,
} as AgentSession;

function Fixture() {
  installWorkbenchLocaleCatalog();

  const selected = signal<string | null>(null);
  const observeCalls = signal<string[]>([]);
  const metadataCalls = signal<string[]>([]);
  const mutationCalls = signal<string[]>([]);
  let releaseObserve: (() => void) | null = null;
  const observePending = new Promise<void>((resolve) => {
    releaseObserve = resolve;
  });

  const host: Host = {
    rootId: 'local-root',
    session: () => ({
      loadDraft: async () => ({
        revision: 0,
        text: '',
        attachments: [],
        mentions: [],
        replyTo: null,
      }),
      saveDraft: async (revision: number, edit: Record<string, unknown>) => ({
        revision,
        ...edit,
      }),
      pending: async () => [],
      watchUploads: () => idleStream(),
    }),
    query: async (_endpoint: string, method: string, input?: Record<string, unknown>) => {
      if (method === 'list') {
        return { sessions: [], after: null, revision: 1 };
      }
      if (method === 'joinedRooms') {
        return { rooms: [] };
      }
      if (method === 'sessionMetadata') {
        const ids = Array.isArray(input?.sessionIds) ? (input.sessionIds as string[]) : [];
        metadataCalls.set([...metadataCalls(), ...ids]);
        const sessions: unknown[] = [];
        for (const id of ids) {
          if (id === ROOM_ID) {
            sessions.push({
              id: ROOM_ID,
              kind: 'room',
              title: 'Offpage Local Room',
              workspacePath: '/work/offpage-project',
            });
          } else if (id === MEMBER_ID) {
            sessions.push({
              id: MEMBER_ID,
              kind: 'agent',
              title: 'Offpage Member Agent',
              workspacePath: '/work/member',
            });
          }
        }
        return { sessions };
      }
      if (method === 'observe') {
        const id = String(input?.sessionId ?? '');
        observeCalls.set([...observeCalls(), id]);
        if (id === ROOM_ID) await observePending;
        return { session: OFFPAGE_SESSION };
      }
      if (method === 'roomState') {
        return {
          topic: 'Offpage topic',
          members: [],
          pinned: [],
          ownerDisplayName: 'Owner',
          layout: {
            primary: 'chat',
            spaces: [
              {
                id: 'chat',
                package: CHAT_PACKAGE,
                entry: 'main',
                config: {},
                authority: 'home',
              },
            ],
            bindings: [],
          },
        };
      }
      if (method === 'history') {
        return {
          kind: 'room',
          page: {
            items: [
              {
                id: 'msg-1',
                sequence: 1,
                at: 1500,
                author: {
                  kind: 'session',
                  execution: { sessionId: MEMBER_ID, turnId: 't1', runId: 'r1' },
                },
                content: { text: 'Hello from member', attachments: [] },
                mentions: [],
                deliveries: [],
              },
            ],
            through: 1,
            before: null,
            after: null,
          },
        };
      }
      if (method === 'roomPresence') return { members: [] };
      if (method === 'plugins') return { packages: [] };
      if (method === 'listInstalled') return { packages: [] };
      return {};
    },
    control: async (method: string, input?: Record<string, unknown>) => {
      const actionKind =
        input && typeof input.action === 'object' && input.action !== null && 'kind' in input.action
          ? ':' + String((input.action as { kind?: unknown }).kind ?? '')
          : '';
      mutationCalls.set([...mutationCalls(), method + actionKind]);
      if (method === 'roomManage' && actionKind === ':preview_removal') {
        return recorded({ kind: 'removal_preview', exclusiveSessionIds: [] });
      }
      if (method === 'changeSession') {
        return recorded({ kind: 'removed', sessionId: String(input?.sessionId ?? ROOM_ID) });
      }
      return recorded({});
    },
    subscribe: async (_endpoint: string, method: string, input?: Record<string, unknown>) => {
      if (method === 'watch' && input?.sessionId === ROOM_ID) {
        let first = true;
        return {
          next: async () => {
            if (!first) return new Promise<never>(() => {});
            first = false;
            return { kind: 'room', through: 0, revision: 1 };
          },
          close: async () => {},
        };
      }
      return idleStream();
    },
  } as unknown as Host;

  const rooms = createRoomWorkspace({
    host,
    selected,
    selectRoom: (id) => {
      selected.set(id);
      return true;
    },
    agentSession: () => null,
    active: () => true,
    visible: () => true,
    foreground: () => true,
    browser: () => ({
      navigationDocked: false,
      previewDocked: false,
      expanded: false,
      hidden: false,
      toggle() {},
    }),
    closeNavigation: () => {},
    openAgent: () => {},
    openRoom: (id) => void rooms.open(id),
    openLink: async () => {},
  });

  shell.on('fixture-cmd', (cmd: unknown) => {
    const command = String(cmd);
    if (command === 'open-offpage') {
      void rooms.open(ROOM_ID);
    } else if (command === 'release-observe') {
      releaseObserve?.();
    }
  });

  return (
    <Window id="main" title="Room Non-First-Page Fixture" width={960} height={720}>
      <View style={{ flex: 1, minHeight: 0 }}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, padding: 4 }}>
          <Text>{'selected:' + (selected() ?? 'none')}</Text>
          <Text>{'title:' + rooms.title(ROOM_ID)}</Text>
          <Text>{'dir:' + (rooms.directory() ?? 'none')}</Text>
          <Text>{'observed:' + ([...new Set(observeCalls())].join(',') || 'none')}</Text>
          <Text>{'meta:' + (metadataCalls().join(',') || 'none')}</Text>
          <Text>{'mutations:' + (mutationCalls().join(',') || 'none')}</Text>
        </View>
        <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
          <View style={{ width: 220, minHeight: 0 }}>{rooms.navigation()}</View>
          <View style={{ flex: 1, minHeight: 0 }}>{rooms.content()}</View>
        </View>
        {rooms.overlays()}
      </View>
    </Window>
  );
}

mount(() => <Fixture />);
