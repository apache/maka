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

import type {
  HistoryRowAddress,
  SourcePosition,
} from '../../../../packages/plugin-sdk/src/index.js';
import { UiError, errorText, renderText } from './text';
import { tr } from './locale';
import { toast } from './toastStore';
import { cleanup, computed, effect, inputAction, signal, untracked } from 'nsh';
import { Clipboard } from 'nsh';
import { useHost } from './host';
import { messageBytes, sameHistoryRow, type Row } from './history';
import type { MessageMenu } from './messageMenu';
import { IconButton } from '@maka-agent/ui';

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
  totalBytes?: number;
};
const sameMessage = (left: OriginalMessage | null, right: OriginalMessage | null) =>
  left === right ||
  (left !== null &&
    right !== null &&
    left.sessionId === right.sessionId &&
    left.key === right.key &&
    left.role === right.role &&
    sameHistoryRow(left.position, right.position));

export type OriginalPagePosition = Exclude<SourcePosition, { kind: 'tail' }>;

export async function readOriginalPage(
  host: ReturnType<typeof useHost>,
  original: Omit<OriginalMessage, 'key'>,
  position: OriginalPagePosition,
  current: () => boolean,
) {
  const page = await host.query('agent', 'source', {
    sessionId: original.sessionId,
    through: original.through,
    source: { kind: 'row', position: original.position },
    field: 'body',
    position,
  });
  if (!current()) return null;
  const source = page.source;
  const { offset, totalBytes, text } = source;
  const end = offset + messageBytes(text);
  const aligned =
    position.kind === 'before'
      ? end === position.offset
      : offset === (position.kind === 'start' ? 0 : position.offset);
  if (
    page.kind !== 'ready' ||
    page.through !== original.through ||
    !sameHistoryRow(source.position, original.position) ||
    source.field !== 'body' ||
    source.role !== original.role ||
    source.format !== 'text' ||
    source.path != null ||
    !aligned ||
    !Number.isSafeInteger(offset) ||
    offset < 0 ||
    !Number.isSafeInteger(totalBytes) ||
    (original.totalBytes !== undefined && totalBytes !== original.totalBytes) ||
    end > totalBytes ||
    (end === offset && totalBytes !== 0)
  ) {
    throw new UiError('The original message source could not be verified.');
  }
  return { text, offset, end, totalBytes };
}

export async function readOriginal(
  host: ReturnType<typeof useHost>,
  original: OriginalMessage,
  current: () => boolean,
  firstPageOnly = false,
): Promise<string | null> {
  let content = '';
  let offset = 0;
  let pinned = original;
  for (;;) {
    const page = await readOriginalPage(
      host,
      pinned,
      offset === 0 ? { kind: 'start' } : { kind: 'after', offset },
      current,
    );
    if (!page) return null;
    content += page.text;
    offset = page.end;
    if (firstPageOnly || offset === page.totalBytes) break;
    if (pinned.totalBytes === undefined) pinned = { ...original, totalBytes: page.totalBytes };
  }
  return content;
}

/** Copy one canonical body, including text outside the loaded history window. */
export function MessageCopy(props: {
  compact?: boolean;
  row(): Row;
  ownerKey(): string;
  sessionId: string;
  through(): number;
  menu?: MessageMenu;
}) {
  const host = useHost();
  const busy = signal(false);
  const copied = signal(false);
  let alive = true;
  let resetTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    alive = false;
    if (resetTimer !== null) clearTimeout(resetTimer);
  });
  const target = computed<OriginalMessage | null>(
    () => {
      const row = props.row();
      if (row.field !== 'body' || !row.position) return null;
      if (
        row.role !== 'user' &&
        (row.role !== 'assistant' || (!row.finalOutput && row.position.kind === 'live'))
      )
        return null;
      return {
        sessionId: props.sessionId,
        key: props.ownerKey(),
        role: row.role,
        position: { ...row.position },
        through: row.metadataThrough ?? props.through(),
      };
    },
    // A canonical body is immutable at its position. New metadata fences
    // do not replace the original copy target while another turn streams.
    { equals: sameMessage },
  );
  let copyGeneration = 0;
  effect(() => {
    void target();
    copyGeneration += 1;
    if (resetTimer !== null) {
      clearTimeout(resetTimer);
      resetTimer = null;
    }
    untracked(() => {
      if (busy()) busy.set(false);
      if (copied()) copied.set(false);
    });
  });
  const owns = (original: OriginalMessage) => alive && sameMessage(target(), original);
  const copy = async (original: OriginalMessage | null) => {
    if (original === null || !owns(original) || busy()) return;
    const generation = ++copyGeneration;
    busy.set(true);
    try {
      const content = await readOriginal(host, original, () => owns(original));
      if (content === null) return;
      await writeClipboardText(content);
      if (owns(original)) {
        copied.set(true);
        if (resetTimer !== null) clearTimeout(resetTimer);
        resetTimer = setTimeout(() => {
          resetTimer = null;
          if (alive) copied.set(false);
        }, 1500);
      }
    } catch (reason) {
      if (owns(original)) {
        copied.set(false);
        reportClipboardError(reason);
      }
    } finally {
      if (alive && generation === copyGeneration) busy.set(false);
    }
  };
  const label = () => (props.row().role === 'user' ? tr('Copy user message') : tr('Copy message'));
  props.menu?.add({
    kind: 'copy',
    label,
    busy,
    action: () => (target() === null ? null : inputAction(copy, target())),
  });
  return (
    <IconButton
      size={props.compact ? 'sm' : 'md'}
      label={label()}
      tooltip={busy() ? tr('Reading original message…') : copied() ? tr('Copied') : undefined}
      icon={copied() ? 'check' : 'copy'}
      disabled={target() === null}
      onPress={inputAction(copy, target())}
    />
  );
}
