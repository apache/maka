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
  AgentHistoryLandmark,
  HistoryField,
  HistoryOrder,
  HistoryRowAddress,
} from '../../../../packages/plugin-sdk/src/index.js';
import { botTurnReply, type BotIdentity, type BotTranscriptMessage } from './botTranscriptCore.ts';
import { compareHistoryOrder, historyTurnKey, sameHistoryRow, type Row } from './history.ts';

export type TurnNavigationItem = {
  turnKey: string;
  label: string;
  order: HistoryOrder;
  /**
   * True when this rail item represents a non-human-triggered MakaBot reply turn
   * (e.g. async worker completion or scheduled automation report) with no human prompt.
   */
  botReply?: boolean;
  anchor:
    | { kind: 'loaded'; position: HistoryRowAddress; field?: HistoryField }
    | {
        kind: 'landmark';
        through: number;
        position: HistoryRowAddress;
        lastPosition: HistoryRowAddress;
        field?: HistoryField;
      };
};

export type NavigationLandmarkInput = Pick<
  AgentHistoryLandmark,
  'turnId' | 'importedTurn' | 'order' | 'position' | 'lastPosition' | 'label' | 'origin'
>;

export type NavigationRowInput = Pick<
  Row,
  | 'role'
  | 'field'
  | 'origin'
  | 'text'
  | 'position'
  | 'order'
  | 'fragments'
  | 'turnId'
  | 'importedTurn'
> &
  Partial<Pick<Row, 'messageId' | 'quotes'>>;

export type BuildTurnNavigationItemsInput = {
  landmarks: {
    through: number;
    items: readonly NavigationLandmarkInput[];
  };
  userRows: Iterable<NavigationRowInput>;
  /** Loaded rows grouped by `historyTurnKey`, used in Bot view to place non-human SendUser turns. */
  rowsByTurn?: ReadonlyMap<string, readonly NavigationRowInput[]>;
  /** Active Bot view mode (`'bot'` enables standalone non-human SendUser reply items). */
  botView: BotIdentity;
  /** Visible `SendUser` messages for a given turn key (only consulted when `botView === 'bot'`). */
  botMessagesForTurn?: (turnKey: string) => readonly BotTranscriptMessage[];
  /** Optional display label cleaner for structured user rows (e.g. Bot choice decisions). */
  formatUserRowLabel?: (row: NavigationRowInput) => string | null;
  /** Optional display label cleaner for human landmarks (e.g. unloaded Bot choice turns). */
  formatLandmarkLabel?: (turnKey: string, label: string) => string | null;
  /** Invoked when a landmark lacks source turn identity so callers can throw domain-specific errors. */
  onInvalidLandmark?: (landmark: NavigationLandmarkInput) => never;
};

/** Collapse a prompt or reply into a single-line bounded Rail label (240 chars). */
export function normalizeNavigationLabel(text: string): string {
  return (/\S[\s\S]{0,239}/u.exec(text)?.[0] ?? '').replace(/\s+/g, ' ').trim();
}

/**
 * Extract a clean Rail title/preview from a Bot turn's visible `SendUser` replies,
 * aligning with `botTurnReply` (latest message first, falling back to earlier
 * non-empty messages if the trailing message is blank) and never exposing internal
 * host wake-up prompt text.
 */
export function botReplyNavigationLabel(messages: readonly BotTranscriptMessage[]): string {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const candidate = botTurnReply([messages[index]!]);
    if (candidate !== undefined) {
      const normalized = normalizeNavigationLabel(candidate);
      if (normalized) return normalized;
    }
  }
  return '';
}

type BotTurnAnchor = {
  order: HistoryOrder;
  position: HistoryRowAddress;
  field: HistoryField;
};

function selectBotTurnAnchorRow(rows: readonly NavigationRowInput[]): BotTurnAnchor | null {
  let earliestBody: BotTurnAnchor | null = null;
  let earliestThinking: BotTurnAnchor | null = null;
  for (const row of rows) {
    if (!row.order || !row.position) continue;
    if (row.field === 'body') {
      if (!earliestBody || compareHistoryOrder(row.order, earliestBody.order) < 0) {
        earliestBody = { order: row.order, position: row.position, field: 'body' };
      }
    } else if (row.field === 'thinking') {
      if (!earliestThinking || compareHistoryOrder(row.order, earliestThinking.order) < 0) {
        earliestThinking = { order: row.order, position: row.position, field: 'thinking' };
      }
    }
  }
  return earliestBody ?? earliestThinking;
}

/**
 * Build the ordered list of Navigation Rail items from landmarks, loaded human user rows,
 * and (in MakaBot view only) non-human-triggered turns that produced visible `SendUser` replies.
 */
export function buildTurnNavigationItems(
  input: BuildTurnNavigationItemsInput,
): TurnNavigationItem[] {
  const items = new Map<string, TurnNavigationItem>();
  const isBotView = input.botView === 'bot';

  for (const item of input.landmarks.items) {
    const turnKey = historyTurnKey(item);
    if (turnKey === undefined) {
      if (input.onInvalidLandmark) input.onInvalidLandmark(item);
      throw new Error('A history landmark has no source turn identity.');
    }
    if (item.origin != null) {
      if (!isBotView) continue;
      const messages = input.botMessagesForTurn?.(turnKey) ?? [];
      const label =
        messages.length > 0
          ? botReplyNavigationLabel(messages) || normalizeNavigationLabel(item.label)
          : normalizeNavigationLabel(item.label);
      items.set(turnKey, {
        turnKey,
        order: item.order,
        label,
        botReply: true,
        anchor: {
          kind: 'landmark',
          through: input.landmarks.through,
          position: item.position,
          lastPosition: item.lastPosition,
        },
      });
      continue;
    }
    const cleanedLandmark = input.formatLandmarkLabel?.(turnKey, item.label);
    const normalizedLandmark = cleanedLandmark ? normalizeNavigationLabel(cleanedLandmark) : '';
    items.set(turnKey, {
      turnKey,
      order: item.order,
      label: normalizedLandmark || item.label,
      anchor: {
        kind: 'landmark',
        through: input.landmarks.through,
        position: item.position,
        lastPosition: item.lastPosition,
      },
    });
  }

  for (const row of input.userRows) {
    const turnKey = historyTurnKey(row);
    if (
      turnKey === undefined ||
      !row.position ||
      !row.order ||
      row.role !== 'user' ||
      row.origin ||
      row.field !== 'body' ||
      (row.fragments && row.fragments[0]?.offset !== 0)
    )
      continue;
    const previous = items.get(turnKey);
    const cleanedRow = input.formatUserRowLabel?.(row);
    const label =
      (cleanedRow ? normalizeNavigationLabel(cleanedRow) : '') ||
      normalizeNavigationLabel(row.text);
    if (
      !previous ||
      previous.botReply ||
      (previous.anchor.kind === 'loaded' && compareHistoryOrder(row.order, previous.order) < 0)
    )
      items.set(turnKey, {
        turnKey,
        order: row.order,
        label,
        anchor: { kind: 'loaded', position: row.position },
      });
    else if (sameHistoryRow(previous.anchor.position, row.position) && label)
      items.set(turnKey, { ...previous, label });
  }

  if (isBotView && input.botMessagesForTurn && input.rowsByTurn) {
    for (const [turnKey, turnRows] of input.rowsByTurn) {
      if (!turnKey || items.has(turnKey)) continue;
      const messages = input.botMessagesForTurn(turnKey);
      if (messages.length === 0) continue;
      const anchorRow = selectBotTurnAnchorRow(turnRows);
      if (!anchorRow) continue;
      items.set(turnKey, {
        turnKey,
        order: anchorRow.order,
        label: botReplyNavigationLabel(messages),
        botReply: true,
        anchor: { kind: 'loaded', position: anchorRow.position, field: anchorRow.field },
      });
    }
  }

  return [...items.values()].sort((left, right) => compareHistoryOrder(left.order, right.order));
}

/**
 * Resolve the currently loaded display list entry key for a Navigation Rail item.
 * Standalone MakaBot reply items anchor directly to their rendered `bot/<turnKey>` bubble.
 */
export function resolveLoadedNavigationAnchorKey(input: {
  item: TurnNavigationItem;
  reading: 'chat' | 'trajectory';
  botView: BotIdentity;
  resolveTrajectoryKey: (turnKey: string) => string | null;
  lookupDisplayEntry: (key: string) => { kind: string; key: string } | undefined;
  lookupUserRowKey: (position: HistoryRowAddress) => string | null;
}): string | null {
  if (input.reading === 'trajectory') return input.resolveTrajectoryKey(input.item.turnKey);
  if (input.botView === 'bot' && input.item.botReply) {
    const entry = input.lookupDisplayEntry(`bot/${input.item.turnKey}`);
    return entry?.kind === 'bot' ? entry.key : null;
  }
  const rowKey = input.lookupUserRowKey(input.item.anchor.position);
  if (rowKey === null) return null;
  const entry = input.lookupDisplayEntry(rowKey);
  return entry?.kind === 'row' ? entry.key : null;
}

/**
 * Secondary reply line for a Rail hover card in MakaBot view.
 * Standalone Bot report items already surface their reply summary in the card title,
 * so they omit the secondary line to avoid repeating the same text twice.
 */
export function botNavigationCardReply(
  item: Pick<TurnNavigationItem, 'botReply'>,
  messages: readonly BotTranscriptMessage[],
): string | undefined {
  if (item.botReply) return undefined;
  return botTurnReply(messages);
}

/** Build the canonical `Position::Row` payload for `resetHistory`, preserving anchor field. */
export function navigationHistoryPosition(item: TurnNavigationItem): {
  readonly kind: 'row';
  readonly position: HistoryRowAddress;
  readonly field: HistoryField;
} {
  return {
    kind: 'row',
    position: item.anchor.position,
    field: item.anchor.field ?? 'body',
  };
}

/**
 * Resolve the synchronous preview text for a Rail hover card when available.
 * Returns `null` only when an unloaded human landmark needs an async `historyPrompt` fetch.
 * Standalone Bot report items always return their clean `SendUser` label and never expose
 * internal host wake-up prompts.
 */
export function resolveNavigationPreviewSync(
  item: TurnNavigationItem,
  loadedUserRow: Pick<NavigationRowInput, 'text' | 'origin'> | undefined,
): string | null {
  if (item.botReply) return item.label;
  if (loadedUserRow && !loadedUserRow.origin) return loadedUserRow.text;
  if (item.anchor.kind !== 'landmark') return item.label;
  return null;
}

export type LandmarkEligibility = 'bot' | 'ordinary';

export type LandmarkRefreshState = {
  generation: number;
  eligibility: LandmarkEligibility;
  requestedThrough: number;
  settledThrough: number;
};

export type LandmarkRequestTicket = {
  readonly generation: number;
  readonly eligibility: LandmarkEligibility;
  readonly through: number;
};

export function createLandmarkRefreshState(eligibility: LandmarkEligibility): LandmarkRefreshState {
  return {
    generation: 0,
    eligibility,
    requestedThrough: -1,
    settledThrough: -1,
  };
}

/**
 * Decide whether a `historyLandmarks` fetch should be issued for `(through, eligibility)`.
 * Changing `eligibility` (e.g. restoring an archived former Bot on the same page without
 * advancing `through`) bumps the generation and resets freshness so same-`through` refetches
 * run immediately and stale in-flight responses from the previous eligibility are rejected.
 */
export function beginLandmarkRequest(
  state: LandmarkRefreshState,
  through: number,
  eligibility: LandmarkEligibility,
): LandmarkRequestTicket | null {
  if (eligibility !== state.eligibility) {
    state.generation += 1;
    state.eligibility = eligibility;
    state.requestedThrough = -1;
    state.settledThrough = -1;
  }
  if (through <= state.requestedThrough) return null;
  state.requestedThrough = through;
  return { generation: state.generation, eligibility, through };
}

/** Accept a settled landmark response only if it matches the active eligibility generation. */
export function applyLandmarkResponse(
  state: LandmarkRefreshState,
  ticket: LandmarkRequestTicket,
): boolean {
  if (ticket.generation !== state.generation || ticket.through < state.settledThrough) {
    return false;
  }
  state.settledThrough = ticket.through;
  return true;
}

/**
 * Roll back in-flight freshness on failure so the same `through` can be retried,
 * ignoring stale failures from superseded eligibility generations.
 */
export function failLandmarkRequest(
  state: LandmarkRefreshState,
  ticket: LandmarkRequestTicket,
): boolean {
  if (ticket.generation !== state.generation || ticket.through < state.settledThrough) {
    return false;
  }
  if (state.requestedThrough === ticket.through) {
    state.requestedThrough = state.settledThrough;
  }
  return true;
}
