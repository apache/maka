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

import type { MenuButtonItem } from 'nsh/base';
import type { HistoryRow } from '../../state/chat';
import type { DisplayTurn } from '../../state/historyTurns';

export function isLiveReplyRow(
  row: Pick<HistoryRow, 'last'>,
  activeRunId: string | null | undefined,
): boolean {
  return (
    activeRunId != null &&
    row.last.position.kind === 'live' &&
    row.last.runId === activeRunId &&
    row.last.timing != null &&
    !row.last.timing.finished
  );
}

export function canShowSenderMenu(input: { selecting: boolean; hasReply: boolean }): boolean {
  return !input.selecting && input.hasReply;
}

export function canShowReplyActions(input: {
  selecting: boolean;
  hasReply: boolean;
  turn: Pick<DisplayTurn, 'bodies' | 'folded'>;
  activeRunId?: string | null;
  isCompleteRow: (row: HistoryRow) => boolean;
}): boolean {
  if (input.selecting || !input.hasReply || !input.turn.bodies.length) return false;
  if (input.turn.bodies.some((row) => isLiveReplyRow(row, input.activeRunId))) return false;
  return input.turn.folded !== undefined || input.turn.bodies.every(input.isCompleteRow);
}

export function moreReplyMenuItems(
  items: readonly MenuButtonItem[],
  shareId?: string,
): MenuButtonItem[] {
  return items.filter(({ id }) => id !== 'copy' && id !== shareId);
}
