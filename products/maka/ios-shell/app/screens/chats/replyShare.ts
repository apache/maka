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

import { iosAttachments } from 'maka/host';
import { AlertDialog, TextView } from 'nsh/base';
import { Share } from 'nsh-extra';
import { tr } from '../../locale';
import { historyTurnKey } from '../../state/historyTurns';
import { isCompleteHistoryRow, type HistoryRow } from '../../state/chat';
import { showToast } from '../../state/hostPool';
import { literalText, projectBody, type BodyFormat } from './bodyExport';

export async function shareBodyMenu(
  title: string,
  current: () => boolean,
  content: (format: BodyFormat) => string | undefined,
  preview?: () => void,
) {
  if (!current()) return false;
  try {
    const { action } = await AlertDialog.show({
      presentation: 'actionSheet',
      title,
      actions: [
        { id: 'share', label: tr('Share text') },
        { id: 'md', label: tr('Export Markdown (.md)') },
        { id: 'txt', label: tr('Export plain text (.txt)') },
        ...(preview ? [{ id: 'image', label: tr('Preview full reply as image') }] : []),
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      ],
    });
    if (!current()) return false;
    if (action === 'image') {
      preview?.();
      return false;
    }
    if (action !== 'share' && action !== 'md' && action !== 'txt') return false;
    const text = content(action === 'share' ? 'txt' : action);
    if (text === undefined) return false;
    if (!text.trim()) showToast(tr('No text to share.'));
    else if (action === 'share') return (await Share.show({ text })).action === 'shared';
    else return await iosAttachments.exportText(action, text);
  } catch {
    if (current()) showToast(tr('Could not share text.'));
  }
  return false;
}

export function isFinalBody({ first }: HistoryRow) {
  return (
    first.finalOutput &&
    first.role === 'assistant' &&
    first.field === 'body' &&
    !first.tool &&
    !first.work &&
    !first.sourceCitation
  );
}

export interface ExportMessage {
  id: string;
  rows: readonly HistoryRow[];
}

export function finalReply(bodies: readonly HistoryRow[]): ExportMessage | undefined {
  const rows = bodies.filter(isFinalBody);
  if (!rows.length) return;
  const turn = historyTurnKey(rows[0].first);
  if (
    !turn ||
    !rows.every((row) => historyTurnKey(row.first) === turn && isCompleteHistoryRow(row))
  )
    return;
  if (!rows.some((row) => /\S/.test(row.text))) return;
  return { id: turn, rows };
}

export function withinPreviewBudget(rows: readonly HistoryRow[]) {
  let remaining = 16 * 1024;
  for (const row of rows) {
    remaining -= row.text.length;
    if (remaining < 0) return false;
  }
  return true;
}

export function projectReply(rows: readonly HistoryRow[], format: BodyFormat) {
  return rows
    .map((row) => projectBody(TextView.parse(row.text).blocks, format))
    .filter(Boolean)
    .join('\n\n');
}

export function replyShare(
  reply: ExportMessage,
  begin: () => () => boolean,
  preview: (rows: readonly HistoryRow[]) => void,
) {
  return {
    id: 'share:' + reply.id,
    async onSelect() {
      await shareBodyMenu(
        tr('Share or export full reply…'),
        begin(),
        (format) => projectReply(reply.rows, format),
        () => preview(reply.rows),
      );
    },
    onSelection(text: string) {
      if (text.trim())
        return shareBodyMenu(tr('Share or export selection…'), begin(), (format) =>
          literalText(text, format),
        );
    },
  };
}

export type ReplyShare = ReturnType<typeof replyShare>;
