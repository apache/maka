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

import { TextView, type TextViewBlock, type TextViewInline } from 'nsh/base';
import { Share } from 'nsh-extra';
import { tr } from '../../locale';
import { historyTurnKey, isCompleteHistoryRow, type HistoryRow } from '../../state/chat';
import { showToast } from '../../state/hostPool';

// plainText includes image alt text and even the contents of closed disclosures.
function omitImages(content: TextViewInline[]) {
  for (const inline of content) {
    if (inline.type === 'image') inline.alt = '';
    else if ('content' in inline && inline.content) omitImages(inline.content);
  }
}

function visibleBlocks(blocks: TextViewBlock[]) {
  for (const block of blocks) {
    switch (block.type) {
      case 'paragraph':
      case 'heading':
        omitImages(block.content);
        break;
      case 'details':
        omitImages(block.summary);
        block.children = [];
        break;
      case 'blockquote':
        visibleBlocks(block.children);
        break;
      case 'list':
        for (const item of block.items) visibleBlocks(item.children);
        break;
      case 'table':
        for (const cell of block.head) omitImages(cell.content);
        for (const row of block.rows ?? []) for (const cell of row) omitImages(cell.content);
        break;
    }
  }
}

function plainBody(row: HistoryRow) {
  const { blocks } = TextView.parse(row.text);
  visibleBlocks(blocks);
  return TextView.plainText({ blocks });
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

export function replyShare(bodies: readonly HistoryRow[]) {
  const rows = bodies.filter(isFinalBody);
  if (!rows.length) return;
  const turn = historyTurnKey(rows[0].first);
  if (
    !turn ||
    !rows.every((row) => historyTurnKey(row.first) === turn && isCompleteHistoryRow(row))
  )
    return;
  if (!rows.some((row) => row.text.trim())) return;
  return {
    id: 'share:' + turn,
    async onSelect() {
      try {
        const text = rows
          .map(plainBody)
          .filter((body) => body.trim())
          .join('\n\n');
        if (text) await Share.show({ text });
        else showToast(tr('No text to share.'));
      } catch {
        showToast(tr('Could not share the reply.'));
      }
    },
  };
}

export type ReplyShare = ReturnType<typeof replyShare>;
