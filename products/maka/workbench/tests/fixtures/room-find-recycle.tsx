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

import { host as shell, mount, Text, View } from 'nsh';
import { Window } from 'nsh/desktop';
import type {
  AgentRoomMember,
  AgentRoomMessage,
  AgentSession,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { Host } from '../../app/host';
import { HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomTimeline } from '../../app/RoomWorkspace';
import { CHAT_PACKAGE } from '../../app/roomSpacesCore';

const ROOM_ID = 'room_find_recycle';
const AGENT_ID = 'agent_recycle_helper';

const MEMBERS: AgentRoomMember[] = [
  {
    sessionId: AGENT_ID,
    title: 'Release Helper',
    workspacePath: '/workspace',
    activity: 'idle',
    addedAt: 1,
    archived: false,
    unavailable: false,
  },
];

function buildLongCollapsedBody(): string {
  const lines: string[] = [
    'Deployment checklist before production cutover:',
    '01. Verify database backup snapshot checksum.',
    '02. Confirm canary error budget is green.',
    '03. Validate rollback script against staging.',
    '04. Audit rate limiter thresholds for peak load.',
    '05. Check certificate expiry on edge proxies.',
    '06. Confirm queue consumers are caught up.',
    '07. Review telemetry dashboards for memory drift.',
    '08. Verify feature flags default to safe mode.',
    '09. Notify on-call rotation of release window.',
    '10. Confirm synthetic probes pass in all regions.',
    '11. Capture baseline p99 latency metrics.',
    '12. Final sign-off from release captain.',
    'Tail verification marker: RECYCLE_TAIL_NEEDLE_ALPHA',
  ];
  return lines.join('\n');
}

function buildMessages(): AgentRoomMessage[] {
  const baseAt = 1_700_000_000_000;
  const out: AgentRoomMessage[] = [
    {
      id: 'rm_1',
      sequence: 1,
      at: baseAt,
      author: { kind: 'human' },
      content: { text: buildLongCollapsedBody(), attachments: [] },
      mentions: [],
      reactions: [],
      pinned: false,
      deliveryStates: [],
    },
  ];
  for (let seq = 2; seq <= 44; seq += 1) {
    const isAgent = seq % 2 === 0;
    out.push({
      id: `rm_${seq}`,
      sequence: seq,
      at: baseAt + seq * 60_000,
      author: isAgent
        ? {
            kind: 'session',
            execution: {
              sessionId: AGENT_ID,
              turnId: `turn_${seq}`,
              runId: `run_${seq}`,
            },
          }
        : { kind: 'human' },
      content: {
        text: `Status update #${seq}: filler timeline entry to push row 1 far outside the virtual list window.\nSecond line for stable row height #${seq}.`,
        attachments: [],
      },
      mentions: [],
      reactions: [],
      pinned: false,
      deliveryStates: [],
    });
  }
  out.push({
    id: 'rm_45',
    sequence: 45,
    at: baseAt + 45 * 60_000,
    author: { kind: 'human' },
    content: {
      text: 'Latest check: RECYCLE_TAIL_NEEDLE_ALPHA',
      attachments: [],
    },
    mentions: [],
    reactions: [],
    pinned: false,
    deliveryStates: [],
  });
  return out;
}

const MESSAGES = buildMessages();
const REMOTE_RETRY_MESSAGE: AgentRoomMessage = {
  id: 'rm_0',
  sequence: 0,
  at: 1_699_999_940_000,
  author: { kind: 'human' },
  content: {
    text: 'Recovered remote needle: REMOTE_RETRY_NEEDLE',
    attachments: [],
  },
  mentions: [],
  reactions: [],
  pinned: false,
  deliveryStates: [],
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  let remoteRetryAttempts = 0;

  let openFindHandler: (() => boolean) | null = null;
  shell.on('fixture-cmd', (cmd: unknown) => {
    if (cmd === 'open-find') openFindHandler?.();
  });

  const idleStream = () => ({
    next: async () => new Promise<never>(() => {}),
    close: async () => {},
  });

  const clientStub = () => ({
    subscribe: async () => idleStream(),
    query: async () => ({}),
  });

  const host = {
    rootId: 'local-root',
    session: () => clientStub(),
    query: async (_endpoint: string, method: string, input?: Record<string, unknown>) => {
      if (method === 'roles') return { revision: 0, roles: [], writableLocations: [] };
      if (method === 'roomState') {
        return {
          sessionId: ROOM_ID,
          topic: 'Release coordination',
          ownerDisplayName: 'Owner',
          members: MEMBERS,
          pinned: [],
        };
      }
      if (method === 'history') {
        const position = input?.position as { kind?: string; messageId?: string } | undefined;
        if (position?.kind === 'around_message' && position.messageId === 'rm_0') {
          remoteRetryAttempts += 1;
          if (remoteRetryAttempts === 1) {
            throw new Error('transient history failure');
          }
          return {
            kind: 'room',
            page: {
              items: [REMOTE_RETRY_MESSAGE, ...MESSAGES.slice(0, 5)],
              participants: MEMBERS,
              through: MESSAGES.length,
              before: null,
              after: 'rm_5',
            },
          };
        }
        if (position?.kind === 'around_message' && position.messageId === 'rm_missing') {
          return {
            kind: 'room',
            page: {
              items: MESSAGES,
              participants: MEMBERS,
              through: MESSAGES.length,
              before: 'rm_1',
              after: null,
            },
          };
        }
        if (position?.kind === 'before_message') {
          return {
            kind: 'room',
            page: {
              items: [],
              participants: MEMBERS,
              through: MESSAGES.length,
              before: null,
              after: null,
            },
          };
        }
        return {
          kind: 'room',
          page: {
            items: MESSAGES,
            participants: MEMBERS,
            through: MESSAGES.length,
            before: 'rm_1',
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
            id: ROOM_ID,
            title: 'Release Room',
            hasUnread: false,
            lastReadMessageId: null,
          },
        };
      }
      if (method === 'roomSearch') {
        const q = typeof input?.query === 'string' ? input.query : '';
        if (q === 'REMOTE_RETRY_NEEDLE') {
          return {
            items: [
              {
                message: REMOTE_RETRY_MESSAGE,
                snippet: 'Recovered remote needle: REMOTE_RETRY_NEEDLE',
              },
            ],
            nextBeforeSequence: null,
          };
        }
        if (q === 'REMOTE_MISSING_NEEDLE') {
          return {
            items: [
              {
                message: {
                  ...REMOTE_RETRY_MESSAGE,
                  id: 'rm_missing',
                  content: {
                    text: 'Deleted remote needle: REMOTE_MISSING_NEEDLE',
                    attachments: [],
                  },
                },
                snippet: 'Deleted remote needle: REMOTE_MISSING_NEEDLE',
              },
            ],
            nextBeforeSequence: null,
          };
        }
        return { items: [], nextBeforeSequence: null };
      }
      if (method === 'scheduledTasks') {
        return { tasks: [] };
      }
      throw new Error(`Unexpected host query: ${method}`);
    },
    control: async (method: string) => {
      if (method === 'markRead') return { kind: 'read' };
      throw new Error(`Unexpected host control: ${method}`);
    },
    subscribe: async (_endpoint: string, method: string) => {
      if (method === 'watch' || method === 'watchRoom') {
        let first = true;
        return {
          next: async () => {
            if (!first) return new Promise<never>(() => {});
            first = false;
            return { kind: 'room', through: MESSAGES.length, revision: 1 };
          },
          close: async () => {},
        };
      }
      return idleStream();
    },
  } as unknown as Host;

  return (
    <View style={{ flex: 1, height: 500 }}>
      <HostProvider value={host}>
        <RoomTimeline
          sessionId={ROOM_ID}
          host={host}
          visible={() => true}
          foreground={() => true}
          name={(id) => (id === AGENT_ID ? 'Release Helper' : id)}
          resolveNames={async () => {}}
          searchSessions={async (): Promise<AgentSession[]> => []}
          openAgent={() => {}}
          openLink={async () => {}}
          attach={() => {}}
          attachFind={(handler) => {
            openFindHandler = handler;
            return () => {
              if (openFindHandler === handler) openFindHandler = null;
            };
          }}
        />
      </HostProvider>
      <Text>{'Fixture ready'}</Text>
    </View>
  );
}

mount(() => (
  <Window id="main" title="Room Find Recycle">
    <Fixture />
  </Window>
));
