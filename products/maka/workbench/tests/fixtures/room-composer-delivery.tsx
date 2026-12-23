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
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomComposer, type RoomComposerHandle } from '../../app/RoomComposer';

const REMOTE_ROOT = 'b'.repeat(64);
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

type FixtureMode = 'remote-working' | 'local-working' | 'remote-idle';

const MEMBERS: Record<FixtureMode, readonly AgentRoomMember[]> = {
  'remote-working': [localIdle, remoteMember],
  'local-working': [localWorking, remoteIdle],
  'remote-idle': [localIdle, remoteIdle],
};

const LABELS: Record<string, string> = {
  [REMOTE_MENTION_ID]: 'Remote Builder',
  local_1: 'Local Builder',
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  const mode = signal<FixtureMode>('remote-working');
  let composer: RoomComposerHandle | null = null;

  shell.on('fixture-mode', (value: unknown) => {
    const next = String(value) as FixtureMode;
    if (next in MEMBERS) mode.set(next);
  });
  shell.on('fixture-mention', (value: unknown) => {
    composer?.mention(String(value));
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

  const hostStub = () =>
    ({
      session: () => clientStub(),
      query: async (_endpoint: string, method: string) => {
        if (method === 'roles') return { revision: 0, roles: [], writableLocations: [] };
        throw new Error(`Unexpected host query: ${method}`);
      },
    }) as unknown as Host;

  return (
    <View>
      <Text>{`Mode: ${mode()}`}</Text>
      <HostProvider value={hostStub()}>
        <RoomComposer
          sessionId="planning"
          members={() => MEMBERS[mode()]}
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
