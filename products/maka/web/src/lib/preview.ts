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

import type { AgentHistoryChunk, AgentPreviewPage } from '@sdk/runtime';

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function utf8ByteLength(text: string): number {
  return encoder.encode(text).byteLength;
}

function utf8SliceFrom(text: string, byteOffset: number): string {
  if (byteOffset <= 0) return text;
  const bytes = encoder.encode(text);
  if (byteOffset >= bytes.byteLength) return '';
  return decoder.decode(bytes.subarray(byteOffset));
}

export interface LiveToolPreview {
  toolUseId: string;
  name: string;
  inputPreview: string;
}

export interface LivePreviewSnapshot {
  runId: string | null;
  thinking: string;
  body: string;
  tools: LiveToolPreview[];
  awaitingHistoryHandoff: boolean;
}

export const EMPTY_PREVIEW: LivePreviewSnapshot = {
  runId: null,
  thinking: '',
  body: '',
  tools: [],
  awaitingHistoryHandoff: false,
};

interface PreviewPartState {
  key: string;
  kind: 'thinking' | 'body' | 'tool_input';
  ordinal: number;
  arrival: number;
  toolUseId?: string;
  toolName?: string;
  text: string;
  startBytes: number;
  endBytes: number;
}

/**
 * Accumulates paginated AgentPreviewPage frames into a contiguous text/tool
 * snapshot without ever zero-filling unread byte gaps or trailing totalBytes.
 * Mirrors products/maka/ios-shell/app/streaming.ts.
 */
export class LivePreviewAccumulator {
  private identity: string | null = null;
  private revision = -1;
  private runId: string | null = null;
  private arrivalSeq = 0;
  private awaitingHistoryHandoff = false;
  private handoffFence: { identity: string | null; revision: number } | null = null;
  private readonly parts = new Map<string, PreviewPartState>();

  reset() {
    this.identity = null;
    this.revision = -1;
    this.handoffFence = null;
    this.clearPreview();
  }

  private clearPreview() {
    this.runId = null;
    this.parts.clear();
    this.awaitingHistoryHandoff = false;
  }

  apply(page: AgentPreviewPage): LivePreviewSnapshot {
    if (page.kind === 'empty') {
      return this.beginHandoff();
    }

    const identity = `${page.hostEpoch}/${page.runId}/${page.stepId}/${page.attemptId}`;
    const fence = this.handoffFence;
    if (fence?.identity === identity && page.revision <= fence.revision) {
      return this.snapshot();
    }
    if (identity !== this.identity) {
      this.identity = identity;
      this.revision = -1;
      this.clearPreview();
    } else if (page.revision < this.revision) {
      return this.snapshot();
    }

    this.revision = page.revision;
    this.runId = page.runId;
    this.awaitingHistoryHandoff = false;

    for (const part of page.parts ?? []) {
      const field = part.field;
      if (!field) continue;

      let key: string;
      let kind: PreviewPartState['kind'];
      let toolUseId: string | undefined;
      let toolName: string | undefined;

      if (field.kind === 'text') {
        kind = field.textKind === 'thinking' ? 'thinking' : 'body';
        key = `${page.stepId}/${page.attemptId}/${kind}/${part.ordinal ?? part.messageId}`;
      } else if (field.kind === 'tool_input') {
        kind = 'tool_input';
        toolUseId = field.toolUseId;
        toolName = field.name;
        key = `tool/${field.toolUseId}`;
      } else {
        continue;
      }

      const prev = this.parts.get(key);
      let startBytes = part.offset;
      let endBytes = startBytes + utf8ByteLength(part.text);
      let nextText = part.text;

      // Only merge contiguous/overlapping byte ranges; never zero-fill gaps or totalBytes.
      if (prev && startBytes <= prev.endBytes && endBytes >= prev.startBytes) {
        if (startBytes >= prev.startBytes && endBytes <= prev.endBytes) {
          continue;
        }
        if (startBytes > prev.startBytes) {
          const overlap = prev.endBytes - startBytes;
          nextText = prev.text + utf8SliceFrom(part.text, overlap);
          startBytes = prev.startBytes;
        } else if (endBytes < prev.endBytes) {
          const overlap = endBytes - prev.startBytes;
          nextText = part.text + utf8SliceFrom(prev.text, overlap);
          endBytes = prev.endBytes;
        }
      }

      this.parts.set(key, {
        key,
        kind,
        ordinal: prev ? prev.ordinal : (part.ordinal ?? Number.MAX_SAFE_INTEGER),
        arrival: prev?.arrival ?? ++this.arrivalSeq,
        toolUseId,
        toolName,
        text: nextText,
        startBytes,
        endBytes,
      });
    }

    return this.snapshot();
  }

  beginHandoff(): LivePreviewSnapshot {
    this.handoffFence = { identity: this.identity, revision: this.revision };
    this.awaitingHistoryHandoff = true;
    return this.snapshot();
  }

  /** Complete the handoff once canonical agent.history has refreshed. */
  clearHandoff(): LivePreviewSnapshot {
    if (this.awaitingHistoryHandoff) {
      // Retain handoffFence so stale cut replays cannot resurrect cleared preview.
      this.clearPreview();
    }
    return this.snapshot();
  }

  snapshot(): LivePreviewSnapshot {
    const ordered = [...this.parts.values()].sort(
      (a, b) => a.ordinal - b.ordinal || a.arrival - b.arrival,
    );
    const thinking: string[] = [];
    const body: string[] = [];
    const tools: LiveToolPreview[] = [];

    for (const part of ordered) {
      if (part.kind === 'thinking') {
        thinking.push(part.text);
      } else if (part.kind === 'body') {
        body.push(part.text);
      } else if (part.toolUseId && part.toolName) {
        tools.push({
          toolUseId: part.toolUseId,
          name: part.toolName,
          inputPreview: part.text,
        });
      }
    }

    return {
      runId: this.runId,
      thinking: thinking.join('\n\n'),
      body: body.join(''),
      tools,
      awaitingHistoryHandoff: this.awaitingHistoryHandoff,
    };
  }
}

export interface MergedToolStep {
  toolUseId: string;
  name: string;
  title: string | null;
  pending: boolean;
  isError: boolean;
  summary: string;
}

export interface MergedHistoryEntry {
  key: string;
  role: 'user' | 'assistant' | 'failure' | 'compaction';
  body: string;
  thinking: string;
  tools: MergedToolStep[];
  timestamp: number | null;
}

/**
 * Merges paginated AgentHistoryChunk rows into chronological display entries.
 * - Preserves mid-turn user steer boundaries (never merges assistant chunks across a user row).
 * - Separates distinct assistant messageId blocks within a turn with paragraph breaks.
 * - Merges multi-chunk failure messages by messageId/order rather than splitting by offset.
 */
function compareOrders(
  a: { path: number[]; itemIndex: number },
  b: { path: number[]; itemIndex: number },
): number {
  const len = Math.min(a.path.length, b.path.length);
  for (let i = 0; i < len; i += 1) {
    if (a.path[i]! !== b.path[i]!) return a.path[i]! - b.path[i]!;
  }
  if (a.path.length !== b.path.length) return a.path.length - b.path.length;
  return a.itemIndex - b.itemIndex;
}

/**
 * Combines older paginated chunks with newer tail snapshots, deduplicating by
 * stable (order, field, offset) identity and keeping chronological order so
 * advancing tail windows never drop middle chunks or duplicate overlaps.
 */
export interface RoomWindowItem {
  id: string;
  sequence?: number;
  deletedAt?: number | null;
}

export interface RoomTailSlice<T extends RoomWindowItem> {
  items: T[];
  before: string | null;
}

/**
 * Merges raw Room pages INCLUDING tombstones so the in-memory sequence window
 * matches the Host database's 48-row pages 1:1 (preventing tombstone shrinkage
 * from skipping visible messages when computing page anchors).
 */
export function mergeRawRoomWindow<T extends RoomWindowItem>(
  existing: T[],
  incoming: T[],
  preserveOlder: boolean,
): T[] {
  if (!preserveOlder) {
    return [...incoming];
  }
  const incomingById = new Map<string, T>();
  for (const item of incoming) {
    incomingById.set(item.id, item);
  }
  const seen = new Set<string>();
  const merged: T[] = [];
  for (const item of existing) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    merged.push(incomingById.get(item.id) ?? item);
  }
  for (const item of incoming) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    merged.push(item);
  }
  return merged;
}

export function visibleRoomItems<T extends RoomWindowItem>(raw: T[]): T[] {
  return raw.filter((item) => item.deletedAt == null);
}

export function mergeRoomWindow<T extends RoomWindowItem>(
  existing: T[],
  incoming: T[],
  preserveOlder: boolean,
): T[] {
  return visibleRoomItems(mergeRawRoomWindow(existing, incoming, preserveOlder));
}

/**
 * Computes 48-record page anchors over the RAW prefix (including tombstones)
 * outside `latestTail`, matching Host's 48-row DB page span 1:1 so messages
 * that slid off the tail edge (even after earlier tombstones) are always covered.
 */
export function computeRoomPrefixAnchors<T extends RoomWindowItem>(
  rawWindow: T[],
  latestTail: T[],
  pageSize = 48,
): string[] {
  const tailIds = new Set(latestTail.map((item) => item.id));
  const rawPrefix = rawWindow.filter((item) => !tailIds.has(item.id));
  const anchors: string[] = [];
  for (let i = 0; i < rawPrefix.length; i += pageSize) {
    anchors.push(rawPrefix[i]!.id);
  }
  return anchors;
}

/**
 * Reconciles a new Room tail into the raw (tombstone-preserving) loaded window.
 * When a burst creates a sequence gap, fetches up to `maxGapPages` missing pages
 * via `before_message`. If the gap still exceeds the budget (e.g., long suspended
 * tab jumping > 384 messages), resets cleanly to the authoritative `newTail`
 * (`resetToTail: true`) rather than presenting a discontinuous stitched history.
 */
export async function reconcileRoomTail<T extends RoomWindowItem>(
  existingRaw: T[],
  newTail: T[],
  preserveOlder: boolean,
  fetchBefore: (messageId: string) => Promise<RoomTailSlice<T>>,
  maxGapPages = 8,
): Promise<{ raw: T[]; resetToTail: boolean }> {
  if (!preserveOlder || existingRaw.length === 0 || newTail.length === 0) {
    return { raw: mergeRawRoomWindow(existingRaw, newTail, preserveOlder), resetToTail: false };
  }
  const prevLast = existingRaw[existingRaw.length - 1]!;
  const tailFirst = newTail[0]!;
  const prevSeq = prevLast.sequence;
  const tailFirstSeq = tailFirst.sequence;
  const tailHasPrevLast = newTail.some((item) => item.id === prevLast.id);

  if (
    tailHasPrevLast ||
    prevSeq === undefined ||
    tailFirstSeq === undefined ||
    tailFirstSeq <= prevSeq + 1
  ) {
    return { raw: mergeRawRoomWindow(existingRaw, newTail, true), resetToTail: false };
  }

  // Fill only the missing sequence gap between prevLast and tailFirst.
  const gapPages: T[][] = [];
  let cursor: string | null = tailFirst.id;
  let bridged = false;
  for (let i = 0; i < maxGapPages && cursor; i += 1) {
    const slice = await fetchBefore(cursor);
    if (slice.items.length === 0) break;
    gapPages.push(slice.items);
    const earliestSeq = slice.items[0]?.sequence;
    if (
      slice.items.some((item) => item.id === prevLast.id) ||
      (earliestSeq !== undefined && earliestSeq <= prevSeq + 1)
    ) {
      bridged = true;
      break;
    }
    cursor = slice.before;
  }

  if (!bridged) {
    // Gap exceeded bounded catch-up budget; reset cleanly to authoritative tail so we never
    // present a discontinuous history with silently missing middle messages.
    return { raw: mergeRawRoomWindow([], newTail, false), resetToTail: true };
  }

  let merged = existingRaw;
  for (let i = gapPages.length - 1; i >= 0; i -= 1) {
    merged = mergeRawRoomWindow(merged, gapPages[i]!, true);
  }
  return { raw: mergeRawRoomWindow(merged, newTail, true), resetToTail: false };
}

export interface RoomWindowState<T extends RoomWindowItem = RoomWindowItem> {
  raw: T[];
  beforeId: string | null;
  hasOlder: boolean;
  windowEpoch: number;
}

/**
 * Commits a reconciled Room tail onto the LATEST window state so concurrent
 * older-page loads never lose the first boundary message or get overwritten by
 * a stale pre-gap-fetch snapshot.
 */
export function commitRoomTail<T extends RoomWindowItem>(
  current: RoomWindowState<T>,
  reconciled: { raw: T[]; resetToTail: boolean },
  tailBeforeId: string | null,
  loadingOlder: boolean,
): RoomWindowState<T> {
  if (reconciled.resetToTail) {
    return {
      raw: reconciled.raw,
      beforeId: tailBeforeId,
      hasOlder: false,
      windowEpoch: current.windowEpoch + 1,
    };
  }
  const preserveOlder = current.hasOlder || loadingOlder;
  if (!preserveOlder) {
    return {
      raw: reconciled.raw,
      beforeId: tailBeforeId,
      hasOlder: false,
      windowEpoch: current.windowEpoch,
    };
  }
  return {
    raw: mergeRawRoomWindow(current.raw, reconciled.raw, true),
    beforeId: current.beforeId,
    hasOlder: current.hasOlder,
    windowEpoch: current.windowEpoch,
  };
}

/**
 * Commits a manually fetched older Room page onto the LATEST window state
 * within the same window epoch, discarding responses from a reset window.
 */
export function commitRoomOlderPage<T extends RoomWindowItem>(
  current: RoomWindowState<T>,
  capturedEpoch: number,
  olderItems: T[],
  olderBeforeId: string | null,
): { applied: boolean; next: RoomWindowState<T> } {
  if (current.windowEpoch !== capturedEpoch) {
    return { applied: false, next: current };
  }
  return {
    applied: true,
    next: {
      raw: mergeRawRoomWindow(olderItems, current.raw, true),
      beforeId: olderBeforeId,
      hasOlder: true,
      windowEpoch: current.windowEpoch,
    },
  };
}

export interface StaleAnchorJob {
  anchor: string;
  gen: number;
}

/**
 * Refreshes a bounded batch of generation-tagged stale prefix anchors with
 * strict concurrency (default 2, well below the Web Gateway's 8-stream offer
 * limit). Applies each succeeded page immediately and returns succeeded/failed
 * jobs with their original generation so stale completions never clear newer
 * invalidations.
 */
export async function refreshRoomStaleAnchors<T extends RoomWindowItem>(
  jobs: StaleAnchorJob[],
  fetchPageAtAnchor: (messageId: string) => Promise<T[]>,
  onPageLoaded: (page: T[], job: StaleAnchorJob) => void,
  concurrency = 2,
): Promise<{ succeeded: StaleAnchorJob[]; failed: StaleAnchorJob[] }> {
  if (jobs.length === 0) return { succeeded: [], failed: [] };
  const limit = Math.max(1, Math.min(concurrency, jobs.length));
  const succeeded: StaleAnchorJob[] = [];
  const failed: StaleAnchorJob[] = [];
  let cursor = 0;

  const worker = async () => {
    while (cursor < jobs.length) {
      const job = jobs[cursor]!;
      cursor += 1;
      try {
        const page = await fetchPageAtAnchor(job.anchor);
        onPageLoaded(page, job);
        succeeded.push(job);
      } catch {
        failed.push(job);
      }
    }
  };

  await Promise.all(Array.from({ length: limit }, () => worker()));
  return { succeeded, failed };
}

export function combineHistoryChunks(
  existing: AgentHistoryChunk[],
  incoming: AgentHistoryChunk[],
): AgentHistoryChunk[] {
  const byKey = new Map<string, AgentHistoryChunk>();
  for (const chunk of existing) {
    const key = `${chunk.order.path.join('.')}:${chunk.order.itemIndex}:${chunk.field}:${chunk.offset}`;
    byKey.set(key, chunk);
  }
  for (const chunk of incoming) {
    const key = `${chunk.order.path.join('.')}:${chunk.order.itemIndex}:${chunk.field}:${chunk.offset}`;
    byKey.set(key, chunk);
  }
  return [...byKey.values()].sort((a, b) => compareOrders(a.order, b.order) || a.offset - b.offset);
}

export function mergeHistoryChunks(chunks: AgentHistoryChunk[]): MergedHistoryEntry[] {
  const entries: MergedHistoryEntry[] = [];
  const byUserOrFailKey = new Map<string, MergedHistoryEntry>();
  const toolMap = new Map<string, MergedToolStep>();

  let activeAssistant: {
    turnKey: string;
    entry: MergedHistoryEntry;
    lastBodyMsgKey: string | null;
    lastThinkingMsgKey: string | null;
    segmentIndex: number;
  } | null = null;
  let assistantSeq = 0;

  for (const chunk of chunks) {
    if (chunk.sourceCitation) continue;

    if (chunk.role === 'user') {
      activeAssistant = null;
      const key = chunk.messageId
        ? `user:${chunk.messageId}`
        : `user:${chunk.order.path.join('.')}-${chunk.order.itemIndex}`;
      let entry = byUserOrFailKey.get(key);
      if (!entry) {
        entry = {
          key,
          role: 'user',
          body: '',
          thinking: '',
          tools: [],
          timestamp: chunk.timestamp ?? null,
        };
        byUserOrFailKey.set(key, entry);
        entries.push(entry);
      }
      entry.body += chunk.text;
      continue;
    }

    if (chunk.role === 'failure') {
      activeAssistant = null;
      const key = chunk.messageId
        ? `fail:${chunk.messageId}`
        : `fail:${chunk.order.path.join('.')}-${chunk.order.itemIndex}`;
      let entry = byUserOrFailKey.get(key);
      if (!entry) {
        entry = {
          key,
          role: 'failure',
          body: '',
          thinking: '',
          tools: [],
          timestamp: chunk.timestamp ?? null,
        };
        byUserOrFailKey.set(key, entry);
        entries.push(entry);
      }
      entry.body += chunk.text;
      continue;
    }

    if (chunk.role === 'compaction') {
      activeAssistant = null;
      continue;
    }

    if (
      chunk.role === 'assistant' ||
      chunk.role === 'tool_call' ||
      chunk.role === 'tool_result' ||
      chunk.role === 'tool'
    ) {
      const turnKey = chunk.turnId
        ? `asst:turn:${chunk.turnId}`
        : chunk.runId
          ? `asst:run:${chunk.runId}`
          : `asst:${chunk.order.path.join('.')}`;

      if (!activeAssistant || activeAssistant.turnKey !== turnKey) {
        assistantSeq += 1;
        const entry: MergedHistoryEntry = {
          key: `${turnKey}#${assistantSeq}`,
          role: 'assistant',
          body: '',
          thinking: '',
          tools: [],
          timestamp: chunk.timestamp ?? null,
        };
        entries.push(entry);
        activeAssistant = {
          turnKey,
          entry,
          lastBodyMsgKey: null,
          lastThinkingMsgKey: null,
          segmentIndex: assistantSeq,
        };
      }

      const entry = activeAssistant.entry;
      const msgKey = chunk.messageId ?? `${chunk.order.path.join('.')}-${chunk.order.itemIndex}`;

      if (chunk.tool) {
        const t = chunk.tool;
        let step = toolMap.get(t.toolUseId);
        if (!step) {
          step = {
            toolUseId: t.toolUseId,
            name: t.call?.name ?? 'tool',
            title: t.call?.title?.fallback ?? null,
            pending: Boolean(t.call?.pending && !t.result),
            isError: Boolean(t.result?.isError),
            summary: chunk.text,
          };
          toolMap.set(t.toolUseId, step);
          entry.tools.push(step);
        } else {
          if (t.call?.name) step.name = t.call.name;
          if (t.call?.title?.fallback) step.title = t.call.title.fallback;
          if (t.result) {
            step.pending = false;
            step.isError = t.result.isError;
          }
          if (chunk.text) {
            step.summary += chunk.text;
          }
        }
      } else if (chunk.field === 'thinking') {
        if (
          activeAssistant.lastThinkingMsgKey &&
          activeAssistant.lastThinkingMsgKey !== msgKey &&
          entry.thinking.trim().length > 0 &&
          chunk.text.trim().length > 0
        ) {
          entry.thinking += '\n\n';
        }
        entry.thinking += chunk.text;
        activeAssistant.lastThinkingMsgKey = msgKey;
      } else if (chunk.role === 'assistant') {
        if (
          activeAssistant.lastBodyMsgKey &&
          activeAssistant.lastBodyMsgKey !== msgKey &&
          entry.body.trim().length > 0 &&
          chunk.text.trim().length > 0
        ) {
          entry.body += '\n\n';
        }
        entry.body += chunk.text;
        activeAssistant.lastBodyMsgKey = msgKey;
      }
    }
  }

  for (const entry of entries) {
    for (const step of entry.tools) {
      step.summary = step.summary.trim();
    }
  }

  return entries.filter(
    (entry) =>
      entry.body.trim().length > 0 || entry.thinking.trim().length > 0 || entry.tools.length > 0,
  );
}
