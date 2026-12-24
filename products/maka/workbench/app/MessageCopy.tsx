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

import type { HistoryRowAddress } from '../../../../packages/plugin-sdk/src/index.js';
import { UiError, errorText, renderText } from './text';
import { tr } from './locale';
import { toast } from './toastStore';
import { cleanup, computed, effect, signal, untracked } from 'nsh';
import { Clipboard } from 'nsh';
import { useHost } from './host';
import { messageBytes, sameHistoryRow, type Row } from './history';
import type { MessageMenu } from './messageMenu';
import { IconButton } from './ui';

export async function writeClipboardText(text: string): Promise<void> {
  if ((await Clipboard.writeText(text)) === 'failed') {
    throw new UiError('Could not copy to the clipboard.');
  }
}

export function reportClipboardError(reason: unknown): void {
  toast.show({
    id: 'message.copy',
    tone: 'danger',
    message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
  });
}

export type OriginalMessage = {
  sessionId: string;
  key: string;
  role: 'user' | 'assistant';
  position: HistoryRowAddress;
  through: number;
};
/** The whole original text of a message, read page by page; null once it is no longer current. */
export async function readOriginal(
  host: ReturnType<typeof useHost>,
  original: OriginalMessage,
  current: () => boolean,
): Promise<string | null> {
  let content = '';
  let offset = 0;
  let total: number | null = null;
  for (;;) {
    const page = await host.query('agent', 'source', {
      sessionId: original.sessionId,
      through: original.through,
      source: { kind: 'row', position: original.position },
      field: 'body',
      position: offset === 0 ? { kind: 'start' } : { kind: 'after', offset },
    });
    if (!current()) return null;
    const source = page.source;
    const end = offset + messageBytes(source.text);
    if (
      page.kind !== 'ready' ||
      page.through !== original.through ||
      !sameHistoryRow(source.position, original.position) ||
      source.field !== 'body' ||
      source.role !== original.role ||
      source.format !== 'text' ||
      source.path != null ||
      source.offset !== offset ||
      !Number.isSafeInteger(source.totalBytes) ||
      source.totalBytes < 0 ||
      (total !== null && source.totalBytes !== total) ||
      end > source.totalBytes ||
      (end === offset && end !== source.totalBytes)
    ) {
      throw new UiError('The original message source could not be verified.');
    }
    total = source.totalBytes;
    content += source.text;
    offset = end;
    if (offset === total) break;
  }
  return content;
}

type CopySource =
  | { kind: 'original'; message: OriginalMessage }
  | { kind: 'snapshot'; text: string };

export function createMessageCopy(
  host: ReturnType<typeof useHost>,
  props: {
    row(): Row;
    ownerKey(): string;
    sessionId: string;
    through(): number;
    menu?: MessageMenu;
  },
) {
  const pending = signal<CopySource['kind'] | null>(null);
  const busy = () => pending() !== null;
  const copied = signal(false);
  let alive = true;
  let resetTimer: ReturnType<typeof setTimeout> | null = null;
  const resetCopied = () => {
    if (resetTimer !== null) clearTimeout(resetTimer);
    resetTimer = null;
    copied.set(false);
  };
  cleanup(() => {
    alive = false;
    if (resetTimer !== null) clearTimeout(resetTimer);
  });
  const ownerKey = computed(props.ownerKey);
  effect(() => {
    ownerKey();
    untracked(resetCopied);
  });
  const eligible = (row: Row): row is Row & { role: OriginalMessage['role'] } =>
    row.field === 'body' &&
    (row.role === 'user' || row.role === 'assistant') &&
    !row.tool &&
    !row.sourceCitation;
  const available = computed(() => {
    const row = props.row();
    return eligible(row) && (row.position !== undefined || row.text.length > 0);
  });
  const source = (key: string): CopySource | null => {
    const row = props.row();
    if (!eligible(row)) return null;
    if (!row.position) return row.text.length > 0 ? { kind: 'snapshot', text: row.text } : null;
    return {
      kind: 'original',
      message: {
        sessionId: props.sessionId,
        key,
        role: row.role,
        position: row.position,
        through: row.metadataThrough ?? props.through(),
      },
    };
  };
  const copy = async () => {
    if (!alive || busy()) return;
    const key = ownerKey();
    const request = source(key);
    if (request === null) return;
    const current = () => {
      if (!alive || ownerKey() !== key) return false;
      if (request.kind === 'snapshot') return true;
      const row = props.row();
      return (
        eligible(row) &&
        row.role === request.message.role &&
        row.position !== undefined &&
        sameHistoryRow(row.position, request.message.position)
      );
    };
    pending.set(request.kind);
    try {
      const content =
        request.kind === 'snapshot'
          ? request.text
          : await readOriginal(host, request.message, current);
      if (content === null || !current()) return;
      await writeClipboardText(content);
      if (current()) {
        if (resetTimer !== null) clearTimeout(resetTimer);
        copied.set(true);
        resetTimer = setTimeout(resetCopied, 1500);
      }
    } catch (reason) {
      if (current()) {
        resetCopied();
        reportClipboardError(reason);
      }
    } finally {
      if (alive) pending.set(null);
    }
  };
  const label = () => (props.row().role === 'user' ? tr('Copy user message') : tr('Copy message'));
  props.menu?.add({
    kind: 'copy',
    label,
    busy,
    action: () => (available() ? copy : null),
  });
  return { available, busy, copied, copy, label, readingOriginal: () => pending() === 'original' };
}

export function MessageCopyButton(props: {
  compact?: boolean;
  controller: ReturnType<typeof createMessageCopy>;
}) {
  const { available, busy, copied, copy, label, readingOriginal } = props.controller;
  return (
    <IconButton
      compact={props.compact}
      label={label()}
      tooltip={
        readingOriginal() ? tr('Reading original message…') : copied() ? tr('Copied') : undefined
      }
      icon={copied() ? 'check' : 'copy'}
      disabled={!available() || busy()}
      onPress={copy}
    />
  );
}

export function MessageCopy(
  props: Parameters<typeof createMessageCopy>[1] & { compact?: boolean },
) {
  const controller = createMessageCopy(useHost(), props);
  return <MessageCopyButton compact={props.compact} controller={controller} />;
}
