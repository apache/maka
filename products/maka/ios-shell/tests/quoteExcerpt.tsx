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

import { mount, Text } from 'nsh';
import type { AgentHistoryChunk } from '../app/bridge';
import { sentQuoteSource } from '../app/screens/chats/quoteSelection';
import { appendDraftQuotes, getDraft, historyQuote, setDraft } from '../app/state/chat';

mount(() => {
  const source: AgentHistoryChunk = {
    importedTurn: null,
    role: 'user',
    field: 'body',
    tool: null,
    messageId: 'original',
    turnId: 'turn',
    position: { kind: 'live', sequence: 1, itemIndex: 0, fact: 'message' },
    order: { path: [], itemIndex: 0 },
    offset: 0,
    totalBytes: 5,
    text: 'Hello',
  };
  const row = { key: 'row', first: source, last: source, text: source.text };
  setDraft('root', 'chat', 'unfinished');
  appendDraftQuotes('root', 'chat', [
    { sourceKey: row.key, reference: historyQuote(row, source.text.slice(1, 4)) },
  ]);
  const draft = getDraft('root', 'chat');
  const { text, sourceMessageId, sourceTurnId } = draft.quotes[0].reference;
  const matches = sentQuoteSource(
    { text, sourceMessageId, sourceTurnId, truncated: false },
    'chat',
  );
  const candidates = [source, { ...source, messageId: 'other' }];
  const ids = candidates.filter((chunk) => matches?.(chunk)).map((chunk) => chunk.messageId);
  return <Text>{[draft.input.text, text, ids.join(',')].join(' | ')}</Text>;
});
