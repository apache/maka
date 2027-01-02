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
  AgentStarredReply,
  HistoryField,
  HistoryOrder,
  HistoryRowAddress,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  bakaTurnReply,
  type BakaIdentity,
  type BakaTranscriptMessage,
} from './bakaTranscriptCore.ts';
import { compareHistoryOrder, historyTurnKey, sameHistoryRow, type Row } from './history.ts';

export const historyFollowThreshold = 24;

export function historyEndZone(distance: number): 'near' | 'away' | 'showLatest' {
  if (distance <= historyFollowThreshold) return 'near';
  return distance >= 140 ? 'showLatest' : 'away';
}

export type TurnNavigationItem = {
  turnKey: string;
  label: string;
  order: HistoryOrder;
  /**
   * True when this rail item represents a non-human-triggered MakaBaka reply turn
   * (e.g. async worker completion or scheduled automation report) with no human prompt.
   */
  bakaReply?: boolean;
  anchor:
    | { kind: 'starred'; position: HistoryRowAddress; field?: never }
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
> & {
  roomReply?: AgentHistoryLandmark['roomReply'];
};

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
>;

export type BuildTurnNavigationItemsInput = {
  landmarks: {
    through: number;
    items: readonly NavigationLandmarkInput[];
  };
  userRows: Iterable<NavigationRowInput>;
  starred?: ReadonlyMap<string, AgentStarredReply>;
  /** Loaded rows grouped by `historyTurnKey`, used in Baka view to place non-human SendUser turns. */
  rowsByTurn?: ReadonlyMap<string, readonly NavigationRowInput[]>;
  /** Active reading surface (`'chat'` omits Room-only reply landmarks skipped by Baka Chat). */
  reading?: 'chat' | 'trajectory';
  /** Active Baka view mode (`'baka'` enables standalone non-human SendUser reply items). */
  bakaView: BakaIdentity;
  /** Visible `SendUser` messages for a given turn key (only consulted when `bakaView === 'baka'`). */
  bakaMessagesForTurn?: (turnKey: string) => readonly BakaTranscriptMessage[];
  /** Invoked when a landmark lacks source turn identity so callers can throw domain-specific errors. */
  onInvalidLandmark?: (landmark: NavigationLandmarkInput) => never;
};

/** Collapse a prompt or reply into a single-line bounded Rail label (240 chars). */
export function normalizeNavigationLabel(text: string): string {
  return (/\S[\s\S]{0,239}/u.exec(text)?.[0] ?? '').replace(/\s+/g, ' ').trim();
}

/**
 * Extract a clean Rail title/preview from a Baka turn's visible `SendUser` replies,
 * aligning with `bakaTurnReply` (latest message first, falling back to earlier
 * non-empty messages if the trailing message is blank) and never exposing internal
 * host wake-up prompt text.
 */
export function bakaReplyNavigationLabel(messages: readonly BakaTranscriptMessage[]): string {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const candidate = bakaTurnReply([messages[index]!]);
    if (candidate !== undefined) {
      const normalized = normalizeNavigationLabel(candidate);
      if (normalized) return normalized;
    }
  }
  return '';
}

type BakaTurnAnchor = {
  order: HistoryOrder;
  position: HistoryRowAddress;
  field: HistoryField;
};

function selectBakaTurnAnchorRow(rows: readonly NavigationRowInput[]): BakaTurnAnchor | null {
  let earliestBody: BakaTurnAnchor | null = null;
  let earliestThinking: BakaTurnAnchor | null = null;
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
 * and (in MakaBaka view only) non-human-triggered turns that produced visible `SendUser` replies.
 */
export function buildTurnNavigationItems(
  input: BuildTurnNavigationItemsInput,
): TurnNavigationItem[] {
  const items = new Map<string, TurnNavigationItem>();
  const isBakaView = input.bakaView === 'baka';

  for (const item of input.landmarks.items) {
    const turnKey = historyTurnKey(item);
    if (turnKey === undefined) {
      if (input.onInvalidLandmark) input.onInvalidLandmark(item);
      throw new Error('A history landmark has no source turn identity.');
    }
    if (item.origin != null) {
      if (!isBakaView) continue;
      const messages = input.bakaMessagesForTurn?.(turnKey) ?? [];
      if (input.reading !== 'trajectory' && item.roomReply != null && messages.length === 0)
        continue;
      const label =
        messages.length > 0
          ? bakaReplyNavigationLabel(messages) || normalizeNavigationLabel(item.label)
          : normalizeNavigationLabel(item.label);
      items.set(turnKey, {
        turnKey,
        order: item.order,
        label,
        bakaReply: true,
        anchor: {
          kind: 'landmark',
          through: input.landmarks.through,
          position: item.position,
          lastPosition: item.lastPosition,
        },
      });
      continue;
    }
    items.set(turnKey, {
      turnKey,
      order: item.order,
      label: item.label,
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
    const label = normalizeNavigationLabel(row.text);
    if (
      !previous ||
      previous.bakaReply ||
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

  if (input.bakaView === 'ordinary' && input.starred) {
    for (const [turnKey, reply] of input.starred) {
      if (items.has(turnKey)) continue;
      items.set(turnKey, {
        turnKey,
        order: reply.order,
        label: normalizeNavigationLabel(reply.label),
        anchor: { kind: 'starred', position: reply.position },
      });
    }
  }

  if (isBakaView && input.bakaMessagesForTurn && input.rowsByTurn) {
    for (const [turnKey, turnRows] of input.rowsByTurn) {
      if (!turnKey || items.has(turnKey)) continue;
      const messages = input.bakaMessagesForTurn(turnKey);
      if (messages.length === 0) continue;
      const anchorRow = selectBakaTurnAnchorRow(turnRows);
      if (!anchorRow) continue;
      items.set(turnKey, {
        turnKey,
        order: anchorRow.order,
        label: bakaReplyNavigationLabel(messages),
        bakaReply: true,
        anchor: { kind: 'loaded', position: anchorRow.position, field: anchorRow.field },
      });
    }
  }

  return [...items.values()].sort((left, right) => compareHistoryOrder(left.order, right.order));
}

/**
 * Resolve the currently loaded display list entry key for a Navigation Rail item.
 * Standalone MakaBaka reply items anchor directly to their rendered `baka/<turnKey>` bubble.
 */
export function resolveLoadedNavigationAnchorKey(input: {
  item: TurnNavigationItem;
  reading: 'chat' | 'trajectory';
  bakaView: BakaIdentity;
  resolveTrajectoryKey: (turnKey: string) => string | null;
  lookupDisplayEntry: (key: string) => { kind: string; key: string } | undefined;
  lookupUserRowKey: (position: HistoryRowAddress) => string | null;
}): string | null {
  if (input.reading === 'trajectory') return input.resolveTrajectoryKey(input.item.turnKey);
  if (input.bakaView === 'baka' && input.item.bakaReply) {
    const entry = input.lookupDisplayEntry(`baka/${input.item.turnKey}`);
    return entry?.kind === 'baka' ? entry.key : null;
  }
  const rowKey = input.lookupUserRowKey(input.item.anchor.position);
  if (rowKey === null) return null;
  const entry = input.lookupDisplayEntry(rowKey);
  return entry?.kind === 'row' ? entry.key : null;
}

/**
 * Secondary reply line for a Rail hover card in MakaBaka view.
 * Standalone Baka report items already surface their reply summary in the card title,
 * so they omit the secondary line to avoid repeating the same text twice.
 */
export function bakaNavigationCardReply(
  item: Pick<TurnNavigationItem, 'bakaReply'>,
  messages: readonly BakaTranscriptMessage[],
): string | undefined {
  if (item.bakaReply) return undefined;
  return bakaTurnReply(messages);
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
 * Standalone Baka report items always return their clean `SendUser` label and never expose
 * internal host wake-up prompts.
 */
export function resolveNavigationPreviewSync(
  item: TurnNavigationItem,
  loadedUserRow: Pick<NavigationRowInput, 'text' | 'origin'> | undefined,
): string | null {
  if (item.bakaReply) return item.label;
  if (loadedUserRow && !loadedUserRow.origin) return loadedUserRow.text;
  if (item.anchor.kind !== 'landmark') return item.label;
  return null;
}

export type LandmarkEligibility = 'baka' | 'ordinary';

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
 * Changing `eligibility` (e.g. restoring an archived former Baka on the same page without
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
