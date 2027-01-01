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
import type {
  AgentRoomMember,
  AgentSession,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { Host } from '../../app/host';
import { HostProvider } from '../../app/host';
import { immutableAsset } from '../../app/immutableAsset';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomComposer, type RoomComposerHandle } from '../../app/RoomComposer';
import { RoomInspectorPane, RoomMembersModal } from '../../app/RoomPanels';
import { RoomTimeline } from '../../app/RoomWorkspace';
import { CHAT_PACKAGE } from '../../app/roomSpacesCore';

const REMOTE_ROOT = 'b'.repeat(64);
const HOME_ROOT = 'c'.repeat(64);
const ARCHIVED_HOST_AGENT_ID = 'agent_archived_host';
const ARCHIVED_AVATAR_ID = 'a'.repeat(64);
const REMOTE_MENTION_ID = `maka://root/${REMOTE_ROOT}/session/remote_1`;

const localIdle: AgentRoomMember = {
  sessionId: 'local_1',
  title: 'Local Builder',
  workspacePath: '/workspace',
  activity: 'idle',
  addedAt: 1,
  archived: false,
  unavailable: false,
};

const localWorking: AgentRoomMember = { ...localIdle, activity: 'working' };

const remoteMember: AgentRoomMember = {
  sessionId: 'remote_1',
  rootId: REMOTE_ROOT,
  rootName: 'Build Mac',
  title: 'Remote Builder',
  workspacePath: '/workspace',
  activity: 'working',
  addedAt: 2,
  archived: false,
  unavailable: false,
};

const remoteIdle: AgentRoomMember = { ...remoteMember, activity: 'idle' };

const archivedMember: AgentRoomMember = {
  sessionId: 'archived_1',
  title: 'Archived Builder',
  workspacePath: '/workspace',
  activity: 'idle',
  addedAt: 3,
  archived: true,
  unavailable: false,
};

const restoredMember: AgentRoomMember = { ...archivedMember, archived: false };

const GUEST_ACTIVE_HUMAN: AgentRoomMember = {
  sessionId: 'human',
  title: 'Owner',
  workspacePath: '',
  activity: 'idle',
  archived: false,
  unavailable: false,
};

type FixtureMode =
  | 'remote-working'
  | 'local-working'
  | 'remote-idle'
  | 'archived-member'
  | 'restored-member'
  | 'guest-archived-author'
  | 'empty-members'
  | 'guest-collab-default'
  | 'guest-chat-only-default'
  | 'members-modal';

const MEMBERS: Record<FixtureMode, readonly AgentRoomMember[]> = {
  'remote-working': [localIdle, remoteMember],
  'local-working': [localWorking, remoteIdle],
  'remote-idle': [localIdle, remoteIdle],
  'archived-member': [localIdle, archivedMember],
  'restored-member': [localIdle, restoredMember],
  'guest-archived-author': [localIdle],
  'empty-members': [GUEST_ACTIVE_HUMAN],
  'guest-collab-default': [GUEST_ACTIVE_HUMAN, localIdle],
  'guest-chat-only-default': [GUEST_ACTIVE_HUMAN, localIdle],
  'members-modal': [localIdle, remoteIdle],
};

const LABELS: Record<string, string> = {
  [REMOTE_MENTION_ID]: 'Remote Builder',
  local_1: 'Local Builder',
  archived_1: 'Archived Builder',
};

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

const GUEST_ROOM = {
  activity: 'idle' as const,
  sessionId: 'joined_room_1',
  membershipId: 'm_guest_1',
  title: 'Shared Room',
  hostName: 'Home',
  homeRootId: HOME_ROOT,
  roomId: 'room_remote_1',
  mode: 'collaborate' as const,
  name: 'Guest Alice',
};

const GUEST_HISTORICAL_ARCHIVED_HOST: AgentRoomMember = {
  sessionId: ARCHIVED_HOST_AGENT_ID,
  title: 'Room Nick',
  workspacePath: '',
  activity: 'idle',
  archived: false,
  unavailable: true,
  avatarId: ARCHIVED_AVATAR_ID,
};

const GUEST_CHAT_ONLY_ROOM = {
  ...GUEST_ROOM,
  mode: 'chat_only' as const,
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  const mode = signal<FixtureMode>('remote-working');
  const defaultResponder = signal<string | null>(null);
  const requestedAvatar = signal('none');
  let composer: RoomComposerHandle | null = null;

  shell.on('fixture-mode', (value: unknown) => {
    const next = String(value) as FixtureMode;
    if (next in MEMBERS) mode.set(next);
  });
  shell.on('fixture-mention', (value: unknown) => {
    composer?.mention(String(value));
  });
  shell.on('fixture-default', (value: unknown) => {
    const next = String(value);
    defaultResponder.set(next ? next : null);
  });
  shell.on('fixture-insert-text', (value: unknown) => {
    composer?.deliverPrompt({ text: String(value), mode: 'insert' });
  });

  const clientStub = () => ({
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
    watchUploads: () => {
      // Attachment recovery stays pending until the first upload snapshot.
      let first = true;
      return {
        next: async () => {
          if (!first) return new Promise<never>(() => {});
          first = false;
          return [];
        },
        close: () => {},
      };
    },
  });

  const host = {
    session: () => clientStub(),
    assetUri: (selector: string) => {
      const expected = immutableAsset('attachment-image', {
        sessionId: GUEST_ROOM.sessionId,
        source: { kind: 'room_avatar', avatarId: ARCHIVED_AVATAR_ID },
        offset: 0,
      });
      if (selector === expected) requestedAvatar.set(ARCHIVED_AVATAR_ID);
      return `asset://${selector}`;
    },
    query: async (_endpoint: string, method: string) => {
      if (method === 'roles') return { revision: 0, roles: [], writableLocations: [] };
      if (method === 'roomState') {
        return {
          sessionId: GUEST_ROOM.sessionId,
          topic: '',
          ownerDisplayName: 'Owner',
          members: [GUEST_ACTIVE_HUMAN],
          pinned: [],
        };
      }
      if (method === 'history') {
        return {
          kind: 'room',
          page: {
            items: [
              {
                id: 'rm_hist_1',
                sequence: 1,
                at: 1000,
                author: {
                  kind: 'remote',
                  rootId: HOME_ROOT,
                  sessionId: ARCHIVED_HOST_AGENT_ID,
                },
                content: {
                  text: 'Historical update before archive',
                  attachments: [],
                },
                mentions: [],
                deliveries: [],
              },
            ],
            participants: [GUEST_ACTIVE_HUMAN, GUEST_HISTORICAL_ARCHIVED_HOST],
            through: 1,
            before: null,
            after: null,
          },
        };
      }
      if (method === 'roomCore') {
        return {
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
          actors: [],
        };
      }
      if (method === 'observe') {
        return {
          session: {
            id: GUEST_ROOM.sessionId,
            title: GUEST_ROOM.title,
            hasUnread: false,
            lastReadMessageId: null,
          },
        };
      }
      throw new Error(`Unexpected host query: ${method}`);
    },
    control: async (method: string, input: { action?: { kind?: string } }) => {
      if (method === 'markRead') return recorded({ kind: 'read' });
      throw new Error(`Unexpected host control: ${method}`);
    },
    subscribe: async (_endpoint: string, method: string) => {
      if (method === 'watch' || method === 'watchRoom') {
        let first = true;
        return {
          next: async () => {
            if (!first) return new Promise<never>(() => {});
            first = false;
            return { kind: 'room', through: 1, revision: 1 };
          },
          close: async () => {},
        };
      }
      return idleStream();
    },
  } as unknown as Host;

  return (
    <View style={{ flex: 1 }}>
      <Text>{`Mode: ${mode()}`}</Text>
      <Text>{`default:${defaultResponder() ?? 'none'}`}</Text>
      <Text>{`avatar:${requestedAvatar()}`}</Text>
      <HostProvider value={host}>
        <If when={mode() === 'archived-member' || mode() === 'restored-member'}>
          <RoomInspectorPane
            sessionId="planning"
            host={host}
            members={() => MEMBERS[mode()]}
            pinned={() => []}
            inspecting={() => null}
            name={(id: string) => LABELS[id] ?? id}
            onOpenAgent={() => {}}
            onOpenMembers={() => {}}
            onJump={() => {}}
            onUnpin={() => {}}
          />
        </If>
        <If when={mode() === 'members-modal'}>
          <RoomMembersModal
            sessionId="planning"
            workspacePath="/workspace"
            host={host}
            members={() => MEMBERS[mode()]}
            defaultResponder={defaultResponder}
            onSetDefaultResponder={async (next) => {
              defaultResponder.set(next);
            }}
            name={(id: string) => LABELS[id] ?? id}
            searchSessions={async (): Promise<AgentSession[]> => []}
            onOpenAgent={() => {}}
            onChanged={async () => {}}
            onClose={() => {}}
          />
        </If>
        <If when={mode() === 'guest-archived-author'}>
          <RoomTimeline
            guest={GUEST_ROOM}
            sessionId={GUEST_ROOM.sessionId}
            host={host}
            visible={() => true}
            foreground={() => true}
            name={(id) => LABELS[id] ?? id}
            resolveNames={async () => {}}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            openLink={async () => {}}
            attach={() => {}}
          />
        </If>
        <If when={mode() === 'guest-collab-default'}>
          <RoomComposer
            guest={GUEST_ROOM}
            sessionId="planning"
            members={() => MEMBERS[mode()]}
            defaultResponder={defaultResponder}
            name={(id) => LABELS[id] ?? id}
            resolveNames={async () => {}}
            message={() => undefined}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            posted={async () => {}}
            preview={() => {}}
            attach={() => {}}
          />
        </If>
        <If when={mode() === 'guest-chat-only-default'}>
          <RoomComposer
            guest={GUEST_CHAT_ONLY_ROOM}
            sessionId="planning"
            members={() => MEMBERS[mode()]}
            defaultResponder={defaultResponder}
            name={(id) => LABELS[id] ?? id}
            resolveNames={async () => {}}
            message={() => undefined}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            posted={async () => {}}
            preview={() => {}}
            attach={() => {}}
          />
        </If>
        <If
          when={
            mode() !== 'guest-archived-author' &&
            mode() !== 'members-modal' &&
            mode() !== 'guest-collab-default' &&
            mode() !== 'guest-chat-only-default'
          }
        >
          <RoomComposer
            sessionId="planning"
            members={() => MEMBERS[mode()]}
            defaultResponder={defaultResponder}
            onSetDefaultResponder={async (next) => {
              defaultResponder.set(next);
            }}
            name={(id) => LABELS[id] ?? id}
            resolveNames={async () => {}}
            message={() => undefined}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            posted={async () => {}}
            preview={() => {}}
            attach={(handle) => {
              composer = handle;
            }}
          />
        </If>
      </HostProvider>
      <Text>{`Composer ready`}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main" title="Room">
    <Fixture />
  </Window>
));
