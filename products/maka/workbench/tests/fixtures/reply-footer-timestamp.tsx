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
import { BakaReply } from '../../app/BakaReply';
import type { BakaTranscriptMessage } from '../../app/bakaTranscript';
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
      usage: {},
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
      durationMs: 800,
      usage: {},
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
      usage: {},
    },
    attachments: [],
  });

  const bakaText: BakaTranscriptMessage[] = [
    {
      sequence: 1,
      messageId: 'b-text',
      index: 0,
      at: ts(19, 34),
      turnId: 't1',
      text: 'Baka text reply',
    },
  ];

  const bakaAttachmentOnly: BakaTranscriptMessage[] = [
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
          kind: 'pdf',
          name: 'report.pdf',
          mimeType: 'application/pdf',
          bytes: 128,
        },
      ],
    },
  ];

  const bakaChoicesOnly: BakaTranscriptMessage[] = [
    {
      sequence: 3,
      messageId: 'b-choice',
      index: 0,
      at: ts(19, 36),
      turnId: 't3',
      text: '',
      choices: {
        id: 'p1',
        prompt: 'Pick one',
        mode: 'single',
        options: [
          { id: 'o1', label: 'Option A' },
          { id: 'o2', label: 'Option B' },
        ],
      },
    },
  ];

  const bakaDiscoveryOnly: BakaTranscriptMessage[] = [
    {
      sequence: 4,
      messageId: 'b-discovery',
      index: 0,
      at: ts(19, 40),
      turnId: 't4',
      text: '',
      discovery: {
        recordId: 'rec-1',
        workerSessionId: 'worker-1',
        workerTurnId: 'wt-1',
      },
    },
  ];

  const bakaEmpty: BakaTranscriptMessage[] = [
    {
      sequence: 5,
      messageId: 'b-empty',
      index: 0,
      at: ts(19, 37),
      turnId: 't5',
      text: '   ',
    },
  ];

  const bakaInvalidTs: BakaTranscriptMessage[] = [
    {
      sequence: 6,
      messageId: 'b-invalid-ts',
      index: 0,
      at: Number.NaN,
      turnId: 't6',
      text: 'Baka invalid timestamp reply',
    },
  ];

  const compactBakaMessages: BakaTranscriptMessage[] = [
    {
      sequence: 7,
      messageId: 'b-compact',
      index: 0,
      at: ts(19, 38),
      turnId: 't7',
      text: 'Compact baka reply',
    },
  ];

  return (
    <HostProvider value={host}>
      <View style={{ padding: 12, gap: 6, width: 720 }}>
        <View testID="msg-desktop">
          <MessageRow
            item={desktopAssistant}
            ownerKey={() => 'a-desktop'}
            sessionId="s1"
            through={() => 10}
            previewImage={() => {}}
            openLink={async () => {}}
            userScroll={() => {}}
            toolMaxHeight={() => 400}
            finalActions={(row, ownerKey, menu, selection, exporter, trailingIcons) => (
              <FinalActions
                row={row}
                ownerKey={ownerKey}
                sessionId="s1"
                through={() => 10}
                menu={menu}
                selection={selection}
                exporter={exporter}
                trailingIcons={trailingIcons}
              />
            )}
          />
        </View>
        <View testID="msg-quick">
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
        </View>
        <View testID="msg-compact">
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
            finalActions={(row, ownerKey, menu, selection, exporter, trailingIcons) => (
              <FinalActions
                compact
                row={row}
                ownerKey={ownerKey}
                sessionId="s1"
                through={() => 10}
                menu={menu}
                selection={selection}
                exporter={exporter}
                trailingIcons={trailingIcons}
              />
            )}
          />
        </View>
        <View testID="msg-streaming">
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
        </View>
        <View testID="msg-invalid-ts">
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
        </View>
        <View testID="msg-local-quick">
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
        </View>
        <View testID="baka-text">
          <BakaReply
            bakaChat={() => true}
            messages={() => bakaText}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-attachment">
          <BakaReply
            messages={() => bakaAttachmentOnly}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-choice">
          <BakaReply
            messages={() => bakaChoicesOnly}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-discovery">
          <BakaReply
            messages={() => bakaDiscoveryOnly}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-empty">
          <BakaReply
            messages={() => bakaEmpty}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-invalid-ts">
          <BakaReply
            messages={() => bakaInvalidTs}
            sessionId="s1"
            quote={() => true}
            askBeside={() => true}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
        <View testID="baka-compact">
          <BakaReply
            messages={() => compactBakaMessages}
            sessionId="s1"
            metrics={() => ({ name: 'baka-model', elapsed: 500 })}
            openLink={async () => {}}
            userScroll={() => {}}
          />
        </View>
      </View>
    </HostProvider>
  );
});
