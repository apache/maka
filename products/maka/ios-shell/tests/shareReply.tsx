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

import { Buffer } from 'buffer';
import { mount, signal, Text, View } from 'nsh';
import type { AgentHistoryChunk } from '../app/bridge';
import { createReplyActions, ReplyActions } from '../app/screens/chats/ChatQuotes';
import { createMessageSelection } from '../app/screens/chats/messageSelection';
import { MessageSelectionBar } from '../app/screens/chats/MessageSelectionBar';
import { finalReply, projectReply, replyShare } from '../app/screens/chats/replyShare';
import { currentToastMessage } from '../app/state/hostPool';
import { Button } from '../app/ui';

function row(text: string, fields: Partial<AgentHistoryChunk> = {}) {
  const first: AgentHistoryChunk = {
    importedTurn: null,
    role: 'assistant',
    field: 'body',
    tool: null,
    finalOutput: true,
    turnId: 'private-turn',
    position: { kind: 'live', sequence: 1, itemIndex: 0, fact: 'private-fact' },
    order: { path: [], itemIndex: 0 },
    offset: 0,
    totalBytes: Buffer.byteLength(text, 'utf8'),
    text,
    ...fields,
  };
  return { key: text, first, last: first, text };
}

mount(() => {
  const final = row('**Hello** [world](https://example.invalid/private)\n\n<!-- private -->');
  const excluded = [
    row('prompt', { role: 'user' }),
    row('thought', { field: 'thinking' }),
    row('tool', { role: 'tool_result' }),
    row('source', { sourceCitation: true }),
    row('commentary', { finalOutput: false }),
    row('unfinished', { finalOutput: false, finalAnswer: true }),
  ];
  const bodies = [
    ...excluded,
    final,
    row('![hidden alt](attachment:private)'),
    row('[label](file:///private/attachment.pdf)'),
    row('<details><summary>Summary</summary>hidden details</details>'),
    row('完毕', {
      attachments: [{ name: 'private.pdf', kind: 'pdf', mimeType: 'application/pdf', bytes: 8 }],
      quotes: [{ text: 'private quote', truncated: false }],
      messageId: 'private-id',
    }),
  ];
  const complete = finalReply(bodies);
  if (
    !complete ||
    finalReply(excluded) ||
    finalReply([final, row('partial', { offset: 1 })]) ||
    finalReply([final, row('other', { turnId: 'other' })])
  ) {
    throw new Error('Unexpected reply scope');
  }
  const question = {
    key: 'q',
    role: 'user',
    bodies: [row('a*b\n- user\n  2) next', { role: 'user' })],
  } as const;
  const skipped = {
    key: 'skip',
    role: 'user',
    bodies: [
      row('not selected', {
        role: 'user',
        position: { kind: 'live', sequence: 2, itemIndex: 0, fact: 'skip' },
      }),
    ],
  } as const;
  const reply = { key: 'a', role: 'assistant', bodies } as const;
  const actions = createReplyActions(
    () => reply,
    async () => {
      throw new Error('The share fixture has no folded rows');
    },
    () => true,
    () => false,
  );
  const preview = signal('');
  let previews = 0;
  const previewImage = (rows: Parameters<typeof projectReply>[0]) =>
    preview.set('Preview ' + ++previews + ': ' + projectReply(rows, 'txt').replaceAll('\n\n', ' '));
  const share = replyShare(complete, () => () => true, previewImage);
  const batch = createMessageSelection({
    previewImage,
    canQuote: () => true,
    quote: async (selected) => {
      status.set('quoted: ' + selected.map((turn) => turn.key).join(','));
      return true;
    },
    generation: () => 1,
    turns: () => [question, skipped, reply],
    hasMoreBefore: () => false,
    expanded: () => false,
    compact: () => true,
  });
  const status = signal('ready');
  let closed = 0;
  const didClose = () => status.set(currentToastMessage() ?? 'closed ' + ++closed);
  return (
    <View>
      <Text>{status()}</Text>
      <Text>{preview()}</Text>
      <If when={batch.active()}>
        <MessageSelectionBar selection={batch} />
      </If>
      <Button
        accessibilityLabel="Single pick"
        onPress={async () => {
          batch.enter(batch.candidate(reply));
          await batch.share();
          status.set('picked: ' + batch.count());
        }}
      >
        <Text>Single pick</Text>
      </Button>
      <Button
        accessibilityLabel="Batch"
        onPress={async () => {
          if (!batch.active()) {
            batch.enter(batch.candidate(reply));
            batch.toggle(batch.candidate(question)!);
          }
          await batch.share();
          status.set('batch ' + ++closed + ': ' + (batch.active() ? batch.count() : 'done'));
        }}
      >
        <Text>Batch</Text>
      </Button>
      <ReplyActions
        details={{ label: 'Details', onSelect: () => status.set('details') }}
        bodies={bodies}
        details={{ label: 'Details', onSelect: () => status.set('details') }}
        actions={actions}
        onQuote={() => false}
        share={{
          ...share,
          async onSelect() {
            await share.onSelect();
            didClose();
          },
        }}
      />
      <Button
        accessibilityLabel="Selection"
        onPress={async () => {
          await share.onSelection('world\n- one\n  + two\n1. three\n4) four\n---\nTitle\n===');
          didClose();
        }}
      >
        <Text>Selection</Text>
      </Button>
    </View>
  );
});
