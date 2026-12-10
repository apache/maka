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

import { cleanup, mount, signal, Text, View } from 'nsh';
import type { AgentRoomMessage } from '../../../../../packages/plugin-sdk/src/index.js';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';
import { FinalActions } from '../../app/FinalActions';
import { RoomMessageRow } from '../../app/RoomMessageRow';
import { BotReply } from '../../app/BotReply';
import { toast } from '../../app/toastStore';

const ASSISTANT_TEXT =
  'Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron';
const USER_TEXT = 'User first second third fourth';
const ROOM_PLAIN_TEXT =
  'Room one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty';
const ROOM_AGENT_TEXT =
  'Agent **bold** mercury venus earth mars jupiter saturn uranus neptune pluto ceres eris haumea makemake mercury venus earth mars jupiter saturn uranus neptune';
const BOT_TEXT =
  'Bot apple banana cherry date elderberry fig grape honeydew kiwi lemon mango nectarine orange papaya quince raspberry strawberry tangerine';

mount(() => {
  installWorkbenchLocaleCatalog();
  toast.clear({ includePersistent: true });
  const exportState = signal('idle');
  const toastState = signal('none');
  const unsubToast = toast.subscribe(() => {
    const records = toast.snapshot();
    const latest = records[records.length - 1];
    toastState.set(latest ? `${latest.tone}:${latest.message}` : 'none');
  });
  cleanup(unsubToast);

  const waitTick = () => new Promise<void>((resolve) => setTimeout(resolve, 15));

  const host = {
    query: async (_endpoint: string, method: string, input: Record<string, unknown>) => {
      if (method === 'source') {
        await waitTick();
        const source = input.source as {
          position?: { kind: 'live'; sequence: number; fact: string; itemIndex: number };
        };
        const isUser = source?.position?.sequence === 2;
        const text = isUser ? USER_TEXT : ASSISTANT_TEXT;
        return {
          kind: 'ready',
          through: input.through,
          source: {
            position: source.position,
            field: 'body',
            role: isUser ? 'user' : 'assistant',
            format: 'text',
            offset: 0,
            totalBytes: new TextEncoder().encode(text).byteLength,
            text,
          },
        };
      }
      return { text: ASSISTANT_TEXT };
    },
    command: async () => ({}),
    subscribe: () => () => {},
    exportMessageText: async (format: 'md' | 'txt', _title: string, content: string) => {
      await waitTick();
      const firstBodyLine = content.includes('Alpha beta gamma')
        ? 'assistant'
        : content.includes('Room one two three')
          ? 'room'
          : content.includes('Bot apple banana')
            ? 'bot'
            : 'other';
      exportState.set(`text:${format}:${firstBodyLine}`);
      return { saved: true, path: `/tmp/out.${format}`, mode: format };
    },
    exportMessageImage: async (mode: 'save' | 'copy', _title: string, html: string) => {
      await waitTick();
      const target = html.includes('Alpha beta gamma')
        ? 'assistant'
        : html.includes('Room one two three')
          ? 'room'
          : html.includes('Bot apple banana')
            ? 'bot'
            : 'other';
      const truncated = target === 'bot';
      exportState.set(`image:${mode}:${target}:truncated=${truncated}`);
      return mode === 'copy'
        ? { copied: true, mode: 'png', truncated }
        : { saved: true, path: '/tmp/out.png', mode: 'png', truncated };
    },
  } as unknown as Host;

  const assistantRow = () => ({
    key: 'a1',
    messageId: 'a1',
    field: 'body' as const,
    role: 'assistant' as const,
    text: ASSISTANT_TEXT,
    prefix: true,
    finalOutput: true,
    position: { kind: 'live' as const, sequence: 1, fact: 'f1', itemIndex: 0 },
    attachments: [],
  });

  const userRow = () => ({
    key: 'u1',
    messageId: 'u1',
    field: 'body' as const,
    role: 'user' as const,
    text: USER_TEXT,
    prefix: true,
    position: { kind: 'live' as const, sequence: 2, fact: 'f2', itemIndex: 0 },
    attachments: [],
  });

  const roomHumanMsg = (): AgentRoomMessage => ({
    id: 'r1',
    sequence: 1,
    at: 1000,
    author: { kind: 'human' },
    content: { text: ROOM_PLAIN_TEXT, attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const roomAgentMsg = (): AgentRoomMessage => ({
    id: 'r2',
    sequence: 2,
    at: 2000,
    author: {
      kind: 'session',
      execution: { sessionId: 'agent1', turnId: 't1', runId: 'run1' },
    },
    content: { text: ROOM_AGENT_TEXT, attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const roomCallbacks = {
    sessionId: 'room1',
    through: () => 10,
    isFirst: () => true,
    isContinuation: () => false,
    showDateDivider: () => false,
    dayLabel: () => ({ short: '10:32', long: 'Dec 9 Wednesday 10:32' }),
    timeLabel: '12:00',
    isLive: () => false,
    isHighlighted: () => false,
    highlightTick: () => 0,
    isEditing: () => false,
    editDraft: () => '',
    setEditDraft: () => {},
    inspecting: () => null,
    repliedMessage: () => undefined,
    name: () => 'Agent',
    burstFor: () => 0,
    onReply: () => {},
    onJump: () => {},
    onReact: () => {},
    onTogglePin: () => {},
    onStartEdit: () => {},
    onSaveEdit: () => {},
    onCancelEdit: () => {},
    onDelete: () => {},
    onOpenAgent: () => {},
    onOpenLink: async () => {},
    onPreviewImage: () => {},
    onUserScroll: () => {},
  };

  return (
    <HostProvider value={host}>
      <View style={{ padding: 16, gap: 20, width: 700 }}>
        <Text>{`export-state:${exportState()}|toast:${toastState()}`}</Text>
        <MessageRow
          item={assistantRow}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
          quoteMessage={() => true}
          commentMessage={() => true}
          finalActions={(row, ownerKey, menu, selection, exporter) => (
            <FinalActions
              row={row}
              ownerKey={ownerKey}
              sessionId="s1"
              through={() => 10}
              menu={menu}
              selection={selection}
              exporter={exporter}
              quote={() => true}
              comment={() => true}
            />
          )}
        />
        <MessageRow
          item={userRow}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
          quoteMessage={() => true}
          commentMessage={() => true}
        />
        <RoomMessageRow {...roomCallbacks} message={roomHumanMsg} />
        <RoomMessageRow {...roomCallbacks} message={roomAgentMsg} />
        <BotReply
          messages={() => [
            {
              sequence: 1,
              messageId: 'b1',
              index: 0,
              at: 1000,
              turnId: 't1',
              text: BOT_TEXT,
            },
          ]}
          userScroll={() => {}}
          openLink={async () => {}}
          quote={() => {}}
        />
      </View>
    </HostProvider>
  );
});
