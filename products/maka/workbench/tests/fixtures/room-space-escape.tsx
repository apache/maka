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
import { HostProvider } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { RoomTimeline } from '../../app/RoomWorkspace';
import { CHAT_PACKAGE, type RoomLayout } from '../../app/roomSpacesCore';

const POKER_BINDING = {
  id: 'poker',
  package: 'club.poker',
  entry: 'poker',
  config: {},
  authority: 'home' as const,
};
const CHAT_BINDING = {
  id: 'chat',
  package: CHAT_PACKAGE,
  entry: 'main',
  config: {},
  authority: 'home' as const,
};

// Layouts are owned by the fixture host and served via roomState / roomCore / set_layout.
const POKER_PRIMARY: RoomLayout = {
  primary: 'poker',
  spaces: [POKER_BINDING, CHAT_BINDING],
  bindings: [],
};
const POKER_ONLY: RoomLayout = {
  primary: 'poker',
  spaces: [POKER_BINDING],
  bindings: [],
};

type FixtureMode = 'reject' | 'ok' | 'no-chat';

// Recording wrapper mirroring the control receipt shape roomResult unwraps.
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

function Fixture() {
  installWorkbenchLocaleCatalog();

  const mode = signal<FixtureMode | null>(null);
  const requested = signal('none');

  shell.on('fixture-go', (value: unknown) => {
    const next = String(value) as FixtureMode;
    if (next === 'reject' || next === 'ok' || next === 'no-chat') mode.set(next);
  });

  const layoutFor = (current: FixtureMode): RoomLayout =>
    current === 'no-chat' ? POKER_ONLY : POKER_PRIMARY;

  const makeHost = (): Host =>
    ({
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
      query: async (_endpoint: string, method: string) => {
        if (method === 'roomState')
          return {
            topic: '',
            members: [],
            pinned: [],
            ownerDisplayName: 'Owner',
            layout: layoutFor(mode()!),
          };
        if (method === 'roomCore') return { layout: layoutFor(mode()!), actors: [] };
        if (method === 'history')
          return { kind: 'room', page: { items: [], through: 0, before: null, after: null } };
        if (method === 'observe')
          return {
            session: {
              id: 'planning',
              title: 'Planning',
              hasUnread: false,
              lastReadMessageId: null,
            },
          };
        if (method === 'roles') return { revision: 0, roles: [], writableLocations: [] };
        throw new Error(`Unexpected fixture query: ${method}`);
      },
      control: async (
        method: string,
        input: { action?: { kind?: string; layout?: RoomLayout } },
      ) => {
        const action = input?.action?.kind;

        if (method === 'roomManage' && action === 'set_layout') {
          requested.set(input.action?.layout?.primary ?? 'missing');
          if (mode() === 'reject') throw new Error('layout host offline');
          return recorded({ kind: 'layout_updated', layout: input.action?.layout });
        }
        if (method === 'markRead') return recorded({ kind: 'read' });
        throw new Error(`Unexpected fixture control: ${method}:${String(action)}`);
      },
      subscribe: async (_endpoint: string, method: string) => {
        if (method === 'watch') {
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
        // The room space hub is unreachable in every mode: the stage's connect
        // subscription fails, which surfaces the error card with the escape button.
        if (method === 'roomSpaceConnect') throw new Error('space hub offline');
        return idleStream();
      },
    }) as unknown as Host;

  const host = makeHost();

  return (
    <View style={{ flex: 1 }}>
      <Text>{`fixture:${mode() ?? 'idle'}`}</Text>
      <Text>{`requested:${requested()}`}</Text>
      <If when={mode() !== null}>
        <HostProvider value={host}>
          <RoomTimeline
            sessionId="planning"
            browser={() => ({
              navigationDocked: false,
              previewDocked: false,
              expanded: false,
              hidden: false,
              toggle() {},
            })}
            host={host}
            visible={() => true}
            foreground={() => true}
            name={(id) => (id === 'human' ? 'Owner' : id)}
            resolveNames={async () => {}}
            searchSessions={async (): Promise<AgentSession[]> => []}
            openAgent={() => {}}
            openLink={async () => {}}
            attach={() => {}}
          />
        </HostProvider>
      </If>
    </View>
  );
}

mount(() => (
  <Window id="main" title="Room space escape">
    <Fixture />
  </Window>
));
