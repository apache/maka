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

import { randomUUID } from 'crypto';
import type {
  AgentProject,
  AgentSession,
  AgentWorkspaceSelection,
  ForwardedMessage,
  ForwardedTranscript,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { OriginalMessage } from '../../../../products/maka/workbench/app/MessageCopy';
import {
  canRegenerateFromText,
  hasCompleteBody,
  isReplyWithActions,
  messageBytes,
  type Row,
} from '../../../../products/maka/workbench/app/history.ts';
import type { MessageKey } from '../../../../products/maka/workbench/app/locale';
import { DRAFT_QUOTE_LIMIT, FORWARD_BYTES } from './sendReceipt.ts';

export interface ForwardTarget {
  forwardDraftQuotes(quote: QuoteRef): Promise<'saved' | 'full' | 'oversize'>;
  focus(): void;
}

export type ForwardWorkspace = Extract<AgentWorkspaceSelection, { kind: 'project' | 'session' }>;
export type ForwardSession = Pick<AgentSession, 'id' | 'kind' | 'archived'>;

export interface ForwardDestinations {
  projects(): readonly AgentProject[];
  bakaSession(): string | null | undefined;
  target(sessionId: string): ForwardTarget | 'busy' | null;
  create(workspace: ForwardWorkspace, current: () => boolean): Promise<ForwardSession>;
  open(sessionId: string): void;
}

export type SelectedItem = { kind: 'row'; rowId: string; row: Row } | { kind: 'baka' };
export type ForwardQuote = QuoteRef & { transcript: ForwardedTranscript };
type ForwardPreview =
  | { kind: 'ready'; quote: ForwardQuote }
  | { kind: 'failed'; reason: MessageKey }
  | { kind: 'cancelled' };

const PREVIEW_BYTES = 1024;

function prefix(text: string, limit: number) {
  let bytes = 0;
  let end = 0;
  for (const point of text) {
    bytes += messageBytes(point);
    if (bytes > limit) break;
    end += point.length;
  }
  return text.slice(0, end);
}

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
    countLabel: string;
  },
  read: (original: OriginalMessage, preview: boolean) => Promise<string | null>,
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
      !Number.isSafeInteger(row.totalBytes) ||
      row.totalBytes < 0 ||
      (row.role === 'user'
        ? !canRegenerateFromText(row)
        : !isReplyWithActions(row) || row.attachments?.length)
    )
      return unsupported;

    bytes += row.totalBytes;
    const original = {
      sessionId: source.sessionId,
      key: item.rowId,
      role: row.role === 'user' ? 'user' : 'assistant',
      position: row.position,
      through: row.metadataThrough ?? source.through,
      totalBytes: row.totalBytes,
    } satisfies OriginalMessage;
    if (!Number.isSafeInteger(original.through) || original.through <= 0) return unsupported;
    messages.push({
      original,
      row,
      preview: false,
      messageId: row.messageId,
      turnId: row.turnId,
    });
  }

  if (bytes > FORWARD_BYTES) {
    const largest = [...messages].sort((a, b) => b.original.totalBytes - a.original.totalBytes);
    for (const entry of largest) {
      if (bytes <= FORWARD_BYTES) break;
      entry.preview = true;
      bytes -= entry.original.totalBytes - PREVIEW_BYTES;
    }
  }

  const forwarded: ForwardedMessage[] = [];
  for (const { original, row, preview: limited, messageId, turnId } of messages) {
    if (!current()) return { kind: 'cancelled' };
    const body = hasCompleteBody(row) ? row.text : await read(original, limited);
    if (!current() || body === null) return { kind: 'cancelled' };
    const text = limited ? prefix(body, PREVIEW_BYTES) : body;
    if (!text.trim() || (!limited && messageBytes(text) !== original.totalBytes))
      return unsupported;
    forwarded.push({
      role: original.role,
      through: original.through,
      position: original.position,
      totalBytes: original.totalBytes,
      text,
      ...(messageId ? { sourceMessageId: messageId } : {}),
      ...(turnId ? { sourceTurnId: turnId } : {}),
    });
  }
  const [first, ...rest] = forwarded;
  if (!first) return unsupported;
  const quote: ForwardQuote = {
    label: `${source.sessionName} · ${source.countLabel}`,
    text: forwarded
      .map((item) => {
        const excerpt = prefix(item.text, 96);
        return `${source[item.role]} · ${excerpt}${messageBytes(excerpt) < item.totalBytes ? '…' : ''}`;
      })
      .join('\n'),
    transcript: {
      id: randomUUID(),
      source: {
        sessionId: source.sessionId,
        sessionName: source.sessionName,
        capturedAt: source.capturedAt,
        truncated: messages.some((m) => m.preview),
      },
      items: [first, ...rest],
    },
  };
  return { kind: 'ready', quote };
}
