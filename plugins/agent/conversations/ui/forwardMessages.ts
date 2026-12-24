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

import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import type { OriginalMessage } from '../../../../products/maka/workbench/app/MessageCopy';
import {
  canRegenerateFromText,
  hasCompleteBody,
  isReplyWithActions,
  type Row,
} from '../../../../products/maka/workbench/app/history.ts';
import type { MessageKey } from '../../../../products/maka/workbench/app/locale';
import { DRAFT_QUOTE_LIMIT } from './sendReceipt.ts';

export interface ForwardTarget {
  readonly sessionId: string;
  title(): string | null;
  forwardDraftQuotes(quotes: readonly QuoteRef[]): Promise<'saved' | 'full'>;
  focus(): void;
}

export type SelectedItem = { kind: 'row'; rowId: string; row: Row } | { kind: 'bot' };
type ForwardPreview =
  | { kind: 'ready'; quotes: QuoteRef[] }
  | { kind: 'failed'; reason: MessageKey }
  | { kind: 'cancelled' };

const FORWARD_BYTES = 64 * 1024;
const unsupported = {
  kind: 'failed',
  reason: 'Select only completed text messages without attachments or quotes.',
} as const;

export async function prepareForward(
  items: readonly SelectedItem[],
  count: number,
  source: {
    sessionId: string;
    sessionName: string;
    through: number;
    capturedAt: number;
    user: string;
    assistant: string;
  },
  read: (original: OriginalMessage) => Promise<string | null>,
  current: () => boolean,
): Promise<ForwardPreview> {
  if (count > DRAFT_QUOTE_LIMIT) return { kind: 'failed', reason: 'Too many quotes' };
  if (!count || items.length !== count)
    return { kind: 'failed', reason: 'The original message is no longer available.' };

  let bytes = 0;
  const messages = [];
  for (const item of items) {
    if (item.kind !== 'row') return unsupported;
    const { row } = item;
    if (
      !row.position ||
      row.field !== 'body' ||
      !row.totalBytes ||
      (row.role === 'user'
        ? !canRegenerateFromText(row)
        : !isReplyWithActions(row) || row.attachments?.length)
    )
      return unsupported;

    bytes += row.totalBytes;
    if (bytes > FORWARD_BYTES)
      return { kind: 'failed', reason: 'Selected text exceeds 64 KiB. Select fewer messages.' };
    const original: OriginalMessage = {
      sessionId: source.sessionId,
      key: item.rowId,
      role: row.role === 'user' ? 'user' : 'assistant',
      position: row.position,
      through: row.metadataThrough ?? source.through,
      totalBytes: row.totalBytes,
    };
    messages.push({
      original,
      body: hasCompleteBody(row) ? row.text : null,
      messageId: row.messageId,
      turnId: row.turnId,
    });
  }

  const quotes: QuoteRef[] = [];
  for (const { original, body, messageId, turnId } of messages) {
    if (!current()) return { kind: 'cancelled' };
    const text = body ?? (await read(original));
    if (!current() || text === null) return { kind: 'cancelled' };
    if (!text.trim()) return unsupported;
    quotes.push({
      text,
      label: `${quotes.length + 1}. ${source[original.role]} · ${source.sessionName}`,
      ...(messageId ? { sourceMessageId: messageId } : {}),
      ...(turnId ? { sourceTurnId: turnId } : {}),
      source: {
        sessionId: source.sessionId,
        sessionName: source.sessionName,
        capturedAt: source.capturedAt,
        truncated: false,
      },
    });
  }
  return { kind: 'ready', quotes };
}
