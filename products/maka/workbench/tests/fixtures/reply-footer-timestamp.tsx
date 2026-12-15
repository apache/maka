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

import { mount, View } from 'nsh';
import { BotReply } from '../../app/BotReply';
import type { BotTranscriptMessage } from '../../app/botTranscript';
import { FinalActions } from '../../app/FinalActions';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { MessageRow } from '../../app/MessageRow';

const ts = (hour: number, minute: number) => Date.UTC(2026, 11, 12, hour, minute);

mount(() => {
  installWorkbenchLocaleCatalog();

  const host = {
    query: async () => ({}),
    command: async () => ({}),
    subscribe: () => () => {},
  } as unknown as Host;

  const desktopAssistant = () => ({
    key: 'a-desktop',
    messageId: 'a-desktop',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Desktop assistant answer',
    finalOutput: true,
    timestamp: ts(19, 30),
    position: { kind: 'live' as const, sequence: 1, fact: 'f1', itemIndex: 0 },
    attachments: [],
  });

  const quickDetailsAssistant = () => ({
    key: 'a-quick',
    messageId: 'a-quick',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Quick details assistant answer',
    timestamp: ts(19, 31),
    replyInfo: {
      modelId: 'quick-model',
      durationMs: 1200,
    },
    attachments: [],
  });

  const compactAssistant = () => ({
    key: 'a-compact',
    messageId: 'a-compact',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Compact assistant answer',
    finalOutput: true,
    timestamp: ts(19, 32),
    position: { kind: 'live' as const, sequence: 2, fact: 'f2', itemIndex: 0 },
    attachments: [],
  });

  const streamingAssistant = () => ({
    key: 'a-streaming',
    messageId: 'a-streaming',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Streaming assistant answer',
    finalOutput: false,
    timestamp: ts(19, 33),
    position: { kind: 'live' as const, sequence: 3, fact: 'f3', itemIndex: 0 },
    attachments: [],
  });

  const invalidTsQuickDetails = () => ({
    key: 'a-invalid-ts',
    messageId: 'a-invalid-ts',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Invalid timestamp answer',
    timestamp: Number.NaN,
    replyInfo: {
      modelId: 'only-model',
    },
    attachments: [],
  });

  const localQuickAssistant = () => ({
    key: 'a-local-quick',
    messageId: 'a-local-quick',
    field: 'body' as const,
    role: 'assistant' as const,
    text: 'Local quick reply answer',
    timestamp: ts(19, 39),
    replyInfo: {
      modelId: 'local-model',
      durationMs: 400,
    },
    attachments: [],
  });

  const desktopBotMessages: BotTranscriptMessage[] = [
    {
      sequence: 1,
      messageId: 'b-text',
      index: 0,
      at: ts(19, 34),
      turnId: 't1',
      text: 'Bot text reply',
    },
    {
      sequence: 2,
      messageId: 'b-attachment',
      index: 0,
      at: ts(19, 35),
      turnId: 't2',
      text: '',
      attachments: [
        {
          id: 'att-1',
          kind: 'file',
          name: 'report.pdf',
          mimeType: 'application/pdf',
          sizeBytes: 128,
        },
      ],
    },
    {
      sequence: 3,
      messageId: 'b-choice',
      index: 0,
      at: ts(19, 36),
      turnId: 't3',
      text: '',
      choices: {
        promptId: 'p1',
        title: 'Pick one',
        mode: 'single',
        options: [{ id: 'o1', label: 'Option A' }],
      },
    },
    {
      sequence: 4,
      messageId: 'b-empty',
      index: 0,
      at: ts(19, 37),
      turnId: 't4',
      text: '   ',
    },
    {
      sequence: 5,
      messageId: 'b-invalid-ts',
      index: 0,
      at: Number.NaN,
      turnId: 't5',
      text: 'Bot invalid timestamp reply',
    },
  ];

  const compactBotMessages: BotTranscriptMessage[] = [
    {
      sequence: 6,
      messageId: 'b-compact',
      index: 0,
      at: ts(19, 38),
      turnId: 't6',
      text: 'Compact bot reply',
    },
  ];

  return (
    <HostProvider value={host}>
      <View style={{ padding: 12, gap: 8, width: 720 }}>
        <MessageRow
          item={desktopAssistant}
          ownerKey={() => 'a-desktop'}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
          finalActions={(row, ownerKey, menu, selection, exporter) => (
            <FinalActions
              row={row}
              ownerKey={ownerKey}
              sessionId="s1"
              through={() => 10}
              menu={menu}
              selection={selection}
              exporter={exporter}
            />
          )}
        />
        <MessageRow
          item={quickDetailsAssistant}
          ownerKey={() => 'a-quick'}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
        />
        <MessageRow
          item={compactAssistant}
          ownerKey={() => 'a-compact'}
          compactChat
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
          finalActions={(row, ownerKey, menu, selection, exporter) => (
            <FinalActions
              compact
              row={row}
              ownerKey={ownerKey}
              sessionId="s1"
              through={() => 10}
              menu={menu}
              selection={selection}
              exporter={exporter}
            />
          )}
        />
        <MessageRow
          item={streamingAssistant}
          ownerKey={() => 'a-streaming'}
          hasSources={() => true}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
        />
        <MessageRow
          item={invalidTsQuickDetails}
          ownerKey={() => 'a-invalid-ts'}
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
        />
        <MessageRow
          item={localQuickAssistant}
          ownerKey={() => 'a-local-quick'}
          compactChat
          localQuickReply
          sessionId="s1"
          through={() => 10}
          previewImage={() => {}}
          openLink={async () => {}}
          userScroll={() => {}}
          toolMaxHeight={() => 400}
        />
        <BotReply
          messages={() => desktopBotMessages}
          sessionId="s1"
          quote={() => true}
          askBeside={() => true}
          openLink={async () => {}}
          userScroll={() => {}}
        />
        <BotReply
          messages={() => compactBotMessages}
          sessionId="s1"
          metrics={() => ({ name: 'bot-model', elapsed: 500 })}
          openLink={async () => {}}
          userScroll={() => {}}
        />
      </View>
    </HostProvider>
  );
});
