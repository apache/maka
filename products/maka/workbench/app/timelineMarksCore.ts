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

import { calendarDayKey } from './messageTimeCore.ts';

export function dayKey(at: number, timeZone?: string): string {
  return calendarDayKey(at, timeZone);
}

/** The first entry of a Turn and the Turn's time; `at` is absent until a row of the Turn has one. */
export type TurnHead = { key: string; turn: string; at?: number; day?: string };

type EntryAccess<E> = {
  key(entry: E): string;
  turn(entry: E): string | null;
  time(entry: E): number | undefined;
};

/** One head per run of entries sharing a Turn. `complete` is false while a Turn has no time. */
export function turnHeads<E>(
  entries: readonly E[],
  access: EntryAccess<E>,
): { heads: TurnHead[]; complete: boolean } {
  const heads: TurnHead[] = [];
  let turn: string | null = null;
  let head: TurnHead | undefined;
  for (const entry of entries) {
    const key = access.turn(entry);
    if (key !== null && key !== turn) {
      turn = key;
      head = { key: access.key(entry), turn: key };
      heads.push(head);
    }
    if (head && head.at === undefined) {
      const at = access.time(entry);
      if (at !== undefined) head.at = at;
    }
  }
  return { heads, complete: heads.every((item) => item.at !== undefined) };
}

/**
 * The heads that start a new day, with their time. The first timed head is marked only when the
 * start of history is loaded, so paging in older history does not move the marks.
 */
export function dayMarks(
  sections: readonly (readonly TurnHead[])[],
  startLoaded: boolean,
  timeZone?: string,
): Map<string, number> {
  const marks = new Map<string, number>();
  let last: string | null = null;
  let turn: string | null = null;
  for (const heads of sections) {
    for (const head of heads) {
      // A Turn split across sections keeps the head of its first part.
      if (head.at === undefined || head.turn === turn) continue;
      turn = head.turn;
      const day = head.day ?? dayKey(head.at, timeZone);
      if (last === null ? startLoaded : day !== last) marks.set(head.key, head.at);
      last = day;
    }
  }
  return marks;
}

type UnreadAccess<E> = {
  key(entry: E): string;
  turn(entry: E): string | null;
  rows(entry: E): readonly string[];
  /** The user's own prompt or a placeholder: never where unread starts. */
  skip(entry: E): boolean;
};

/** Where reading stopped: after a row, or before everything when nothing was ever read. */
export type ReadBoundary = { kind: 'after'; rowId: string; turn?: string } | { kind: 'start' };

/** The first entry after `boundary` that is not skipped; none when the boundary is not loaded. */
export function unreadAfter<E>(
  sections: readonly (readonly E[])[],
  access: UnreadAccess<E>,
  boundary: ReadBoundary,
  startLoaded: boolean,
): string | undefined {
  let section = 0;
  let index = -1;
  if (boundary.kind === 'start') {
    if (!startLoaded) return undefined;
  } else {
    const found =
      lastPosition(sections, (entry) => access.rows(entry).includes(boundary.rowId)) ??
      (boundary.turn === undefined
        ? undefined
        : lastPosition(sections, (entry) => access.turn(entry) === boundary.turn));
    if (!found) return undefined;
    [section, index] = found;
  }
  for (let s = section; s < sections.length; s++) {
    for (let i = s === section ? index + 1 : 0; i < sections[s].length; i++) {
      if (!access.skip(sections[s][i])) return access.key(sections[s][i]);
    }
  }
  return undefined;
}

/**
 * Baka Chat: the first entry of the earliest Turn with an unread reply, skipping the user's own
 * prompt. Unread replies are the newest, so the walk runs backward and stops at a read one.
 */
export function unreadReplyTurn<E>(
  sections: readonly (readonly E[])[],
  access: UnreadAccess<E>,
  reply: (entry: E) => 'unread' | 'read' | null,
): string | undefined {
  const flat = (s: number, i: number) => sections[s][i];
  let at: [number, number] | undefined;
  outer: for (let s = sections.length - 1; s >= 0; s--) {
    for (let i = sections[s].length - 1; i >= 0; i--) {
      const state = reply(flat(s, i));
      if (state === 'read') break outer;
      if (state === 'unread') at = [s, i];
    }
  }
  if (!at) return undefined;
  const turn = access.turn(flat(...at));
  let [s, i] = at;
  // Back up to the first entry of that Turn, then forward past the user's prompt.
  for (;;) {
    const previous: [number, number] | undefined =
      i > 0 ? [s, i - 1] : s > 0 ? [s - 1, sections[s - 1].length - 1] : undefined;
    if (!previous || previous[1] < 0 || access.turn(flat(...previous)) !== turn) break;
    [s, i] = previous;
  }
  for (; s < sections.length; s++, i = 0) {
    for (; i < sections[s].length; i++) {
      const entry = flat(s, i);
      if (access.turn(entry) !== turn) return undefined;
      if (!access.skip(entry)) return access.key(entry);
    }
  }
  return undefined;
}

/**
 * Where the first unread entry starts in the viewport: `above` it, at its `top` (up to `inset`
 * below), or further `below`. A long reply still shows its last lines when it starts above, so
 * being partly visible does not count. `viewport` is the row at its start and the depth into it.
 * `top` also stands for a start that is on screen while a row before it is not laid out.
 */
export function unreadPlacement(input: {
  index: number;
  viewport: { index: number; offset: number };
  /** The height of a laid out row; unknown for the others. */
  height(index: number): number | undefined;
  inset: number;
  tolerance: number;
}): 'above' | 'top' | 'below' {
  const { index, viewport, inset, tolerance } = input;
  if (index < 0) return 'below';
  if (index < viewport.index) return 'above';
  let y = -viewport.offset;
  for (let row = viewport.index; row < index; row++) {
    const height = input.height(row);
    if (height === undefined) return 'top';
    y += height;
  }
  if (y < -tolerance) return 'above';
  return y > inset + tolerance ? 'below' : 'top';
}

/** Whether every row from `first` to `last` is laid out, so a distance across them is exact. */
export function rowsLaidOut(
  first: number,
  last: number,
  height: (index: number) => number | undefined,
): boolean {
  for (let row = first; row <= last; row++) if (height(row) === undefined) return false;
  return true;
}

/**
 * Whether the rows and the `padding` after them reach past the viewport's end; `false` means
 * nothing is left to scroll to, `undefined` that a row in the viewport is not laid out yet.
 */
export function rowsPastViewport(input: {
  count: number;
  viewport: { index: number; offset: number; height: number };
  height(index: number): number | undefined;
  padding: number;
  tolerance: number;
}): boolean | undefined {
  const { count, viewport, padding, tolerance } = input;
  const end = viewport.height + tolerance;
  let y = -viewport.offset;
  for (let row = viewport.index; row < count; row++) {
    if (y > end) return true;
    const height = input.height(row);
    if (height === undefined) return undefined;
    y += height;
  }
  return y + padding > end;
}

export type RowHeightCell = {
  bind(key: string): number | undefined;
  unbind(key: string): void;
  measure(key: string, height: number): void;
};

export type RowHeightTracker = {
  get(key: string): number | undefined;
  createCell(): RowHeightCell;
};

// NSH <List> skips onLayout when a reused cell keeps the exact same frame size (frames.rs),
// so each cell carries its last measured height onto its next key until a new layout arrives.
export function createRowHeightTracker(): RowHeightTracker {
  const heights = new Map<string, number>();
  const owners = new Map<string, object>();
  return {
    get: (key) => heights.get(key),
    createCell() {
      const owner = {};
      let lastHeight: number | undefined;
      return {
        bind(key) {
          if (lastHeight !== undefined) {
            heights.set(key, lastHeight);
            owners.set(key, owner);
          }
          return lastHeight;
        },
        unbind(key) {
          if (owners.get(key) === owner) {
            owners.delete(key);
            heights.delete(key);
          }
        },
        measure(key, height) {
          lastHeight = height;
          heights.set(key, height);
          owners.set(key, owner);
        },
      };
    },
  };
}

export type ReadVisitCaptureInput = {
  readRevision: number;
  readHasUnread: boolean;
  readTailMessageId: string | null;
  hasPendingObserve: boolean;
  knownSession?: {
    revision: number;
    hasUnread: boolean;
    tailMessageId: string | null;
  };
  bakaIdentity: 'unknown' | 'baka' | 'ordinary';
  knownBakaSessionId: string | null | undefined;
  sessionId: string;
};

export type ReadVisitCapturePlan = {
  observe: 'reuse' | 'await_pending' | 'fetch';
  awaitBakaIdentity: boolean;
  queryBakaOutbox: boolean;
};

export function isKnownSessionNewerRead(
  current: {
    revision: number;
    hasUnread: boolean;
    tailMessageId: string | null;
  },
  known:
    | {
        revision: number;
        hasUnread: boolean;
        tailMessageId: string | null;
        lastReadMessageId?: string | null;
      }
    | undefined,
): boolean {
  if (current.revision < 0 || !known || known.hasUnread) return false;
  if (known.revision > current.revision) return true;
  return (
    known.revision === current.revision &&
    current.hasUnread &&
    known.tailMessageId != null &&
    known.tailMessageId === current.tailMessageId &&
    known.lastReadMessageId === known.tailMessageId
  );
}

export function planReadVisitCapture(input: ReadVisitCaptureInput): ReadVisitCapturePlan {
  const { knownSession } = input;
  const knownHasNewerUnread =
    knownSession !== undefined &&
    knownSession.revision >= input.readRevision &&
    knownSession.hasUnread &&
    (!input.readHasUnread || knownSession.tailMessageId !== input.readTailMessageId);
  const observe: ReadVisitCapturePlan['observe'] = input.hasPendingObserve
    ? 'await_pending'
    : input.readRevision < 0 || knownHasNewerUnread
      ? 'fetch'
      : 'reuse';
  const queryBakaOutbox =
    input.bakaIdentity === 'baka' || input.knownBakaSessionId === input.sessionId;
  const awaitBakaIdentity = !queryBakaOutbox && input.bakaIdentity === 'unknown';
  return { observe, awaitBakaIdentity, queryBakaOutbox };
}

export type PlacingViewport = { index: number; offset: number; height: number };

export type UnreadPlacingState = {
  readonly jumped: boolean;
  readonly fits: boolean;
  readonly previous: PlacingViewport | null;
};

export const INITIAL_UNREAD_PLACING: UnreadPlacingState = {
  jumped: false,
  fits: false,
  previous: null,
};

export type UnreadPlacingStep =
  | { kind: 'jump'; state: UnreadPlacingState }
  | { kind: 'wait'; state: UnreadPlacingState }
  | { kind: 'done'; resumeFollowing: boolean };

export function stepUnreadPlacing(
  state: UnreadPlacingState,
  input: {
    index: number;
    canOpen: boolean;
    viewport: PlacingViewport | null;
    count: number;
    height(index: number): number | undefined;
    inset: number;
    tolerance: number;
    padding: number;
    endTolerance: number;
  },
): UnreadPlacingStep {
  if (input.index < 0 || (!state.jumped && !input.canOpen)) {
    return { kind: 'done', resumeFollowing: false };
  }
  if (input.viewport === null) {
    return {
      kind: 'wait',
      state: { jumped: state.jumped, fits: false, previous: null },
    };
  }
  const { index, viewport, count, height, inset, tolerance, padding, endTolerance } = input;
  const placement = unreadPlacement({ index, viewport, height, inset, tolerance });
  const past = rowsPastViewport({
    count,
    viewport,
    height,
    padding,
    tolerance: endTolerance,
  });
  if (!state.jumped && placement === 'above') {
    return { kind: 'jump', state: { jumped: true, fits: false, previous: null } };
  }
  const fits = state.jumped && past === false;
  if (
    state.previous !== null &&
    state.previous.index === viewport.index &&
    Math.abs(viewport.offset - state.previous.offset) < 1 &&
    state.previous.height === viewport.height &&
    past !== undefined &&
    rowsLaidOut(Math.min(viewport.index, index), index, height)
  ) {
    return { kind: 'done', resumeFollowing: fits };
  }
  return { kind: 'wait', state: { jumped: state.jumped, fits, previous: viewport } };
}

export type UnreadVisitPhase<R, B> =
  | { phase: 'away' }
  | { phase: 'capturing' }
  | { phase: 'settling'; raw: R }
  | { phase: 'placing'; boundary: B }
  | { phase: 'reading'; boundary: B | null };

export type PlacingControl<R, B> = {
  readonly visit: UnreadVisitPhase<R, B>;
  readonly ticket: number;
  readonly interrupted: boolean;
  readonly pausedAtUnread: boolean;
};

export function stopPlacingVisit<R, B>(control: PlacingControl<R, B>): PlacingControl<R, B> {
  if (control.visit.phase !== 'placing') return control;
  return {
    visit: { phase: 'reading', boundary: control.visit.boundary },
    ticket: control.ticket,
    interrupted: true,
    pausedAtUnread: control.pausedAtUnread,
  };
}

export function cancelPlacingVisit<R, B>(control: PlacingControl<R, B>): PlacingControl<R, B> {
  if (control.visit.phase === 'placing') {
    return {
      visit: { phase: 'reading', boundary: control.visit.boundary },
      ticket: control.ticket,
      interrupted: false,
      pausedAtUnread: false,
    };
  }
  return control.interrupted || control.pausedAtUnread
    ? { ...control, interrupted: false, pausedAtUnread: false }
    : control;
}

export function clearReadVisitState<R, B>(control: PlacingControl<R, B>): PlacingControl<R, B> {
  if (control.visit.phase === 'away') {
    return control.interrupted ? { ...control, interrupted: false } : control;
  }
  return {
    visit: { phase: 'reading', boundary: null },
    ticket: control.ticket + 1,
    interrupted: false,
    pausedAtUnread: control.pausedAtUnread,
  };
}

export function endReadVisitState<R, B>(control: PlacingControl<R, B>): PlacingControl<R, B> {
  return {
    visit: { phase: 'away' },
    ticket: control.ticket + 1,
    interrupted: false,
    pausedAtUnread: control.pausedAtUnread,
  };
}

export type CompactScrollInput = 'idle' | 'dragging' | 'pending';

export function compactScrollEndState(
  scrollInput: CompactScrollInput,
  offsetY: number,
  historyOffset: number,
  interrupted: boolean,
): { scrollInput: CompactScrollInput; interrupted: boolean } {
  const nextInput: CompactScrollInput =
    scrollInput === 'idle' ? 'idle' : offsetY === historyOffset ? 'idle' : 'pending';
  return {
    scrollInput: nextInput,
    interrupted: nextInput === 'idle' ? false : interrupted,
  };
}

export function compactScrollIntentCancelsPlacing(
  intent: 'start' | 'end' | 'scroll',
  delta: number | undefined,
  scrollInput: CompactScrollInput,
): boolean {
  return (
    intent === 'end' || (intent === 'scroll' && scrollInput !== 'dragging' && (delta ?? 0) > 0)
  );
}

function lastPosition<E>(
  sections: readonly (readonly E[])[],
  match: (entry: E) => boolean,
): [number, number] | undefined {
  for (let s = sections.length - 1; s >= 0; s--)
    for (let i = sections[s].length - 1; i >= 0; i--) if (match(sections[s][i])) return [s, i];
  return undefined;
}

export type RoomVisitMessage = { id: string; sequence: number; own: boolean };

/**
 * What a room does when a visit has read its previous position:
 * - `none`: no line.
 * - `line`: show the line where it is; do not move the view.
 * - `place`: show the line and open at `target`.
 * - `fetch`: the read message is not loaded; load the page around it.
 */
type RoomVisitPlan =
  | { kind: 'none' }
  | { kind: 'line'; readSeq: number }
  | { kind: 'place'; readSeq: number; target: string }
  | { kind: 'fetch' };

export function resolveRoomVisit(input: {
  boundary: { kind: 'message'; id: string } | { kind: 'start' } | null;
  messages: readonly RoomVisitMessage[];
  startLoaded: boolean;
  /** The user was at the end with no saved reading position. */
  mayPlace: boolean;
}): RoomVisitPlan {
  const { boundary, messages } = input;
  if (boundary === null) return { kind: 'none' };
  let readSeq: number;
  if (boundary.kind === 'start') {
    if (!input.startLoaded) return { kind: 'none' };
    readSeq = -1;
  } else {
    const read = messages.find((message) => message.id === boundary.id);
    if (!read) return input.mayPlace ? { kind: 'fetch' } : { kind: 'none' };
    readSeq = read.sequence;
  }
  const target = messages.find((message) => message.sequence > readSeq && !message.own);
  if (!target) return { kind: 'none' };
  return input.mayPlace ? { kind: 'place', readSeq, target: target.id } : { kind: 'line', readSeq };
}
