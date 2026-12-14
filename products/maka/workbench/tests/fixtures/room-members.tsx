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

import { host as events, mount, signal, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import type {
  AgentRoomMember,
  AgentSession,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { RoomDirectory } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import type { Host, Input } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { roomMemberId } from '../../app/roomMessage';
import { RoomMembersModal } from '../../app/RoomPanels';
import { createRoomPeople } from '../../app/RoomWorkspace';

const home = 'a'.repeat(64);
const remote = 'b'.repeat(64);
const reviewer = {
  id: 'reviewer',
  kind: 'agent',
  title: 'Reviewer',
  archived: false,
} as AgentSession;
const localMember: AgentRoomMember = {
  sessionId: 'reviewer',
  title: 'Local Reviewer',
  workspacePath: '/workspace',
  activity: 'idle',
  addedAt: 1,
  archived: false,
  unavailable: false,
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  const members = signal([localMember]);
  const refreshed = signal(false);
  let added: AgentRoomMember | undefined;
  const directory: RoomDirectory = {
    rootId: () => home,
    roots: () => [
      { rootId: home, name: 'Desk', connected: true, endpoints: ['agent'] },
      { rootId: remote, name: 'Build Mac', connected: true, endpoints: ['agent'] },
    ],
    searchAgents: async (rootId, query) =>
      rootId === remote && query === 'Review' ? [reviewer] : [],
    observeSession: async (rootId, sessionId) => {
      if (rootId !== remote || sessionId !== reviewer.id) throw Error('Unknown session');
      return reviewer;
    },
    openAgent: async () => true,
  };
  const host = {
    query: async (_: string, method: string) =>
      method === 'roles' ? { revision: 0, roles: [], writableLocations: [] } : [],
    control: async (method: string, input: Input<'agent', 'roomManage'>) => {
      await events.call('fixture.roomManage', { method, input });
      const action = input.action;
      if (action.kind !== 'add_remote_member') throw Error('Expected a remote member');
      added = {
        ...localMember,
        rootId: action.rootId,
        sessionId: action.sessionId,
        title: action.sessionId,
      };
      return {
        operationId: 'fixture-room-manage',
        reply: {
          receipt: {
            kind: 'recorded',
            outcome: {
              kind: 'returned',
              result: { kind: 'success', value: { kind: 'members_added' } },
            },
          },
        },
      };
    },
  } as Pick<Host, 'query' | 'control'>;
  const people = createRoomPeople(host, directory);
  return (
    <View>
      <RoomMembersModal
        sessionId="planning"
        workspacePath={undefined}
        host={host}
        directory={directory}
        name={people.name}
        members={members}
        searchSessions={async () => [reviewer]}
        onOpenAgent={() => {}}
        onChanged={async () => {
          if (!added) throw Error('The Room roster did not change');
          members.set([localMember, added]);
          people.rememberParticipants(members());
          await people.resolveNames([roomMemberId(added)]);
          refreshed.set(true);
        }}
        onClose={() => {}}
      />
      <If when={refreshed()}>
        <Text>Roster refreshed</Text>
      </If>
    </View>
  );
}

mount(() => (
  <Window id="main" title="Room">
    <Fixture />
  </Window>
));
