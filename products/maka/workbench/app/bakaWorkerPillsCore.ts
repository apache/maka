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

import type { BakaWorkerPillsMode } from './bakaAppearance.ts';
import type { ActiveWorker } from './bakaTranscriptCore.ts';
import {
  distinctWorkItemPreview,
  workItemPreview,
  workMember,
  type WorkItem,
} from './bakaWorkbenchCore.ts';
import type { ScopedSessionRef } from './scopedRoots.ts';

export const DEFAULT_VISIBLE_WORKER_PILLS = 6;
export const RECENT_DONE_WINDOW_MS = 30 * 60 * 1000;
export const MAX_RECENT_IDLE_PILLS = 3;

export type BakaWorkerPillState = 'waiting' | 'failed' | 'working' | 'completed' | 'idle';

export type WorkerPillTitle = {
  readonly shortLabel: string;
  readonly detail: string;
  readonly hasPrefix: boolean;
};

export type BakaWorkerPillItem = {
  readonly id: string;
  readonly title: string;
  readonly shortLabel: string;
  readonly detailTitle: string;
  readonly state: BakaWorkerPillState;
  readonly statusDetail?: string;
  readonly target: ScopedSessionRef | null;
  readonly workItem?: WorkItem;
  readonly updatedAt: number;
};

export function shouldShowBakaWorkerPills(input: {
  mode: BakaWorkerPillsMode;
  sidebarShown: boolean;
  pillCount: number;
}): boolean {
  if (input.pillCount <= 0) return false;
  switch (input.mode) {
    case 'off':
      return false;
    case 'when_sidebar_closed':
      return !input.sidebarShown;
    case 'always':
      return true;
  }
}

function findTitleSeparator(text: string): number {
  for (let i = 1; i < text.length - 1; i++) {
    const ch = text[i];
    if (ch !== ':' && ch !== '：') continue;
    if (ch === ':' && (text[i - 1] === ':' || !/\s/.test(text[i + 1]))) continue;
    const prefix = text.slice(0, i).trim();
    if (
      prefix.length === 0 ||
      prefix.includes('://') ||
      /^\d+$/.test(prefix) ||
      /^[A-Za-z]$/.test(prefix)
    ) {
      continue;
    }
    return i;
  }
  return -1;
}

export function stripWorkerPillMarkdown(text: string): string {
  const codeSpans: string[] = [];
  const protectedText = text.replace(/`+([^`\n]*)`*/g, (_, code: string) => {
    const index = codeSpans.push(code) - 1;
    return `\uE000${index}\uE001`;
  });
  const cleaned = protectedText
    .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/^\s*(?:#{1,6}\s+|>\s+|[-*+]\s+)/gm, '')
    .replace(/(?<!\w)\*\*(?=\S)((?:(?!\*\*).)*?)(?<=\S)\*\*(?!\w)/g, '$1')
    .replace(/(?<![\w.])__(?=\S)((?:(?!__).)*?)(?<=\S)__(?![\w.])/g, '$1')
    .replace(/(?<!\w)~~(?=\S)((?:(?!~~).)*?)(?<=\S)~~(?!\w)/g, '$1')
    .replace(/(?<!\w)\*(?=\S)([^*\n]*?)(?<=\S)\*(?!\w)/g, '$1')
    .replace(/(?<![\w.])_(?=\S)([^_\n]*?)(?<=\S)_(?![\w.])/g, '$1');
  return cleaned
    .replace(/\uE000(\d+)\uE001/g, (_, idx: string) => codeSpans[Number(idx)] ?? '')
    .replace(/\s+/g, ' ')
    .trim();
}

export function parseWorkerPillTitle(title: string): WorkerPillTitle {
  const normalized = stripWorkerPillMarkdown(title);
  if (!normalized) return { shortLabel: '', detail: '', hasPrefix: false };
  const separator = findTitleSeparator(normalized);
  if (separator > 0) {
    const prefix = normalized.slice(0, separator).trim();
    if (prefix.length > 0) {
      return {
        shortLabel: prefix,
        detail: normalized,
        hasPrefix: true,
      };
    }
  }
  return {
    shortLabel: normalized,
    detail: normalized,
    hasPrefix: false,
  };
}

function localWorkerState(activity: ActiveWorker['activity']): {
  state: BakaWorkerPillState;
  priority: number;
} {
  switch (activity) {
    case 'failed':
    case 'blocked':
      return { state: 'failed', priority: 0 };
    case 'waiting':
    case 'retrying':
    case 'awaitingAccess':
      return { state: 'waiting', priority: 0 };
    case 'working':
      return { state: 'working', priority: 1 };
    case 'completed':
      return { state: 'completed', priority: 2 };
    case 'cancelled':
      return { state: 'idle', priority: 2 };
  }
}

export function deriveBakaWorkerPills(input: {
  workItems?: readonly WorkItem[];
  localWorkers?: readonly ActiveWorker[];
  localRootId?: string;
  now?: number;
}): BakaWorkerPillItem[] {
  const now = input.now ?? Date.now();
  const localBySessionId = new Map<string, ActiveWorker>();
  for (const worker of input.localWorkers ?? []) {
    localBySessionId.set(worker.id, worker);
  }

  if (input.workItems !== undefined) {
    const active: Array<{ priority: number; pill: BakaWorkerPillItem }> = [];
    const recentDone: Array<{ priority: number; pill: BakaWorkerPillItem }> = [];

    for (const item of input.workItems) {
      const target = workMember(item);
      const localMatch =
        (target && (!input.localRootId || target.rootId === input.localRootId)
          ? localBySessionId.get(target.sessionId)
          : undefined) ??
        item.members
          .map((member) =>
            !input.localRootId || member.rootId === input.localRootId
              ? localBySessionId.get(member.sessionId)
              : undefined,
          )
          .find((found): found is ActiveWorker => found !== undefined);

      let state: BakaWorkerPillState;
      let priority: number;
      if (item.bucket === 'needs_you') {
        state = item.members.some((member) => member.failed) ? 'failed' : 'waiting';
        priority = 0;
      } else if (item.bucket === 'in_progress') {
        state = 'working';
        priority = 1;
      } else {
        const hasLiveMember = item.members.some((member) => !member.archived);
        const withinWindow = item.updatedAt > 0 && now - item.updatedAt <= RECENT_DONE_WINDOW_MS;
        if (!localMatch && (!hasLiveMember || !withinWindow)) continue;
        state =
          localMatch?.activity === 'failed'
            ? 'failed'
            : localMatch?.activity === 'completed'
              ? 'completed'
              : 'idle';
        priority = 2;
      }

      const parsed = parseWorkerPillTitle(item.title);
      const preview = distinctWorkItemPreview(item.title, workItemPreview(item));
      const detail = localMatch?.progress?.detail?.trim() || preview;
      const entry = {
        priority,
        pill: {
          id: item.id,
          title: item.title,
          shortLabel: parsed.shortLabel,
          detailTitle: parsed.detail,
          state,
          ...(detail ? { statusDetail: detail } : {}),
          target,
          workItem: item,
          updatedAt: item.updatedAt,
        } satisfies BakaWorkerPillItem,
      };
      if (priority === 2) recentDone.push(entry);
      else active.push(entry);
    }

    recentDone.sort(
      (a, b) => b.pill.updatedAt - a.pill.updatedAt || a.pill.id.localeCompare(b.pill.id),
    );
    const combined = [...active, ...recentDone.slice(0, MAX_RECENT_IDLE_PILLS)];
    combined.sort(
      (a, b) =>
        a.priority - b.priority ||
        b.pill.updatedAt - a.pill.updatedAt ||
        a.pill.id.localeCompare(b.pill.id),
    );
    return combined.map((entry) => entry.pill);
  }

  const fallback = (input.localWorkers ?? []).map((worker, index) => {
    const { state, priority } = localWorkerState(worker.activity);
    const parsed = parseWorkerPillTitle(worker.title);
    const detail = worker.progress?.detail?.trim();
    return {
      priority,
      order: index,
      pill: {
        id: worker.id,
        title: worker.title,
        shortLabel: parsed.shortLabel,
        detailTitle: parsed.detail,
        state,
        ...(detail ? { statusDetail: detail } : {}),
        target: input.localRootId
          ? { rootId: input.localRootId, sessionId: worker.id, kind: 'agent' as const }
          : null,
        updatedAt: 0,
      } satisfies BakaWorkerPillItem,
    };
  });
  fallback.sort((a, b) => a.priority - b.priority || a.order - b.order);
  return fallback.map((entry) => entry.pill);
}

export function visibleWorkerPills<T>(
  pills: readonly T[],
  expanded: boolean,
  limit = DEFAULT_VISIBLE_WORKER_PILLS,
): {
  shown: readonly T[];
  hiddenCount: number;
  canToggle: boolean;
} {
  if (pills.length <= limit) {
    return { shown: pills, hiddenCount: 0, canToggle: false };
  }
  if (expanded) {
    return { shown: pills, hiddenCount: 0, canToggle: true };
  }
  return {
    shown: pills.slice(0, limit),
    hiddenCount: pills.length - limit,
    canToggle: true,
  };
}
