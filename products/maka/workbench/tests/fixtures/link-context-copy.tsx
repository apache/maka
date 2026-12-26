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
import { AnswerSourceList } from '../../app/AnswerSources';
import { BotReply } from '../../app/BotReply';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { FinalActions } from '../../app/FinalActions';
import { MessageRow } from '../../app/MessageRow';
import { RoomMessageRow } from '../../app/RoomMessageRow';
import { toast } from '../../app/toastStore';

const CHAT_MARKDOWN =
  'Plain chat intro. Visit [Apache Maka](https://github.com/apache/maka) or [**bold** and `code` docs](https://example.com/nested?a=1&b=2) or [blank link](<>) today.';
const ROOM_MARKDOWN = 'Room notes with [Room Guide](https://example.com/room-guide).';
const BOT_MARKDOWN = 'Bot reply linking to [Bot Docs](https://example.com/bot-docs).';

mount(() => {
  installWorkbenchLocaleCatalog();
  toast.clear({ includePersistent: true });

  const opened = signal<string[]>([]);
  const toastState = signal('none');
  const unsubToast = toast.subscribe(() => {
    const records = toast.snapshot();
    const latest = records[records.length - 1];
    toastState.set(latest ? `${latest.tone}:${latest.message}` : 'none');
  });
  cleanup(unsubToast);

  const openLink = async (target: string) => {
    opened.set([...opened(), target]);
  };

  const host = {
    query: async () => ({ text: CHAT_MARKDOWN }),
    command: async () => ({}),
    subscribe: () => () => {},
  } as unknown as Host;

  const chatRow = () => ({
    key: 'a1',
    messageId: 'a1',
    field: 'body' as const,
    role: 'assistant' as const,
    text: CHAT_MARKDOWN,
    prefix: true,
    finalOutput: true,
    position: { kind: 'live' as const, sequence: 1, fact: 'f1', itemIndex: 0 },
    attachments: [],
  });

  const roomMsg = (): AgentRoomMessage => ({
    id: 'r1',
    sequence: 1,
    at: 1000,
    author: {
      kind: 'session',
      execution: { sessionId: 'agent1', turnId: 't1', runId: 'run1' },
    },
    content: { text: ROOM_MARKDOWN, attachments: [] },
    mentions: [],
    deliveries: [],
    reactions: [],
    pinned: false,
  });

  const botMessages = [
    {
      sequence: 1,
      messageId: 'b1',
      index: 0,
      at: 1000,
      turnId: 't1',
      text: BOT_MARKDOWN,
    },
  ];

  const sources = () => [
    {
      key: 'src1',
      title: 'Apache Source Link',
      url: 'https://apache.org/licenses/LICENSE-2.0',
      site: 'apache.org',
    },
    {
      key: 'src2',
      title: 'Blank Source Link',
      url: '   ',
      site: 'blank',
    },
  ];

  return (
    <HostProvider host={host}>
      <View style={{ padding: 16, gap: 14, width: 760 }}>
        <Text>{`opened:${opened().join(',') || 'none'}|toast:${toastState()}`}</Text>
        <MessageRow
          item={chatRow}
          ownerKey={() => 'a1'}
          sessionId="s1"
          through={() => 10}
          openLink={openLink}
          previewImage={() => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
          quoteMessage={() => true}
          commentMessage={() => true}
          finalActions={(row, ownerKey, menu, selection, exporter, copy, trailingIcons) => (
            <FinalActions
              copy={copy}
              row={row}
              ownerKey={ownerKey}
              sessionId="s1"
              through={() => 10}
              menu={menu}
              selection={selection}
              exporter={exporter}
              trailingIcons={trailingIcons}
              canRetry={() => false}
              retry={() => {}}
              canComment={() => false}
              comment={() => {}}
            />
          )}
        />
        <RoomMessageRow
          message={roomMsg}
          sessionId="room1"
          through={() => 10}
          isFirst={() => true}
          isContinuation={() => false}
          showDateDivider={() => false}
          dayLabel={() => ({ short: '10:32', long: 'Dec 11' })}
          isLive={() => false}
          isHighlighted={() => false}
          highlightTick={() => 0}
          isEditing={() => false}
          editDraft={() => ''}
          setEditDraft={() => {}}
          inspecting={() => null}
          repliedMessage={() => undefined}
          name={() => 'Agent'}
          burstFor={() => 0}
          onReply={() => {}}
          onJump={() => {}}
          onReact={() => {}}
          onTogglePin={() => {}}
          onStartEdit={() => {}}
          onSaveEdit={() => {}}
          onCancelEdit={() => {}}
          onDelete={() => {}}
          onOpenAgent={() => {}}
          onOpenLink={openLink}
          onPreviewImage={() => {}}
          onUserScroll={() => {}}
        />
        <BotReply
          messages={() => botMessages}
          sessionId="s1"
          live={() => false}
          openLink={openLink}
          userScroll={() => {}}
        />
        <AnswerSourceList sources={sources} openLink={openLink} />
      </View>
    </HostProvider>
  );
});
