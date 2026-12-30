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

import type { ActiveWorker } from './bakaTranscriptCore.ts';
import { distinctWorkItemPreview, workMember, type WorkItem } from './bakaWorkbenchCore.ts';
import type { BakaWorkerPillsMode } from './composerToolbar.ts';
import type { ScopedSessionRef } from './scopedRoots.ts';

export const DEFAULT_VISIBLE_WORKER_PILLS = 6;

export type BakaWorkerPillState = 'waiting' | 'failed' | 'working';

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
  readonly canOpen: boolean;
  readonly target: ScopedSessionRef | null;
  readonly workItem?: WorkItem;
};

export function shouldShowBakaWorkerPillsForMode(
  mode: BakaWorkerPillsMode,
  sidebarShown: boolean,
): boolean {
  switch (mode) {
    case 'off':
      return false;
    case 'when_sidebar_closed':
      return !sidebarShown;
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

function activeLocalWorkerState(activity: ActiveWorker['activity']): BakaWorkerPillState | null {
  switch (activity) {
    case 'failed':
    case 'blocked':
      return 'failed';
    case 'waiting':
    case 'retrying':
    case 'awaitingAccess':
      return 'waiting';
    case 'working':
      return 'working';
    case 'completed':
    case 'cancelled':
      return null;
  }
}

export function deriveBakaWorkerPills(input: {
  workItems?: readonly WorkItem[];
  isOnline?: (rootId: string) => boolean;
  resolveTarget?: (item: WorkItem) => ScopedSessionRef | null;
  managerEnabled?: boolean;
  localWorkers?: readonly ActiveWorker[];
  localRootId?: string;
}): BakaWorkerPillItem[] {
  const localBySessionId = new Map<string, ActiveWorker>();
  for (const worker of input.localWorkers ?? []) {
    localBySessionId.set(worker.id, worker);
  }

  if (input.workItems !== undefined) {
    const isOnline = input.isOnline ?? (() => true);
    const managerEnabled = input.managerEnabled ?? true;
    const needsYou: BakaWorkerPillItem[] = [];
    const inProgress: BakaWorkerPillItem[] = [];

    for (const item of input.workItems) {
      if (item.bucket !== 'needs_you' && item.bucket !== 'in_progress') continue;
      const onlineTarget = input.resolveTarget
        ? input.resolveTarget(item)
        : workMember(item, undefined, (member) => isOnline(member.rootId));
      const canOpen = item.members.length ? onlineTarget !== null : managerEnabled;
      const targetMember = onlineTarget
        ? item.members.find(
            (member) =>
              member.rootId === onlineTarget.rootId && member.sessionId === onlineTarget.sessionId,
          )
        : undefined;
      const localMatch =
        onlineTarget && (!input.localRootId || onlineTarget.rootId === input.localRootId)
          ? localBySessionId.get(onlineTarget.sessionId)
          : undefined;
      const state: BakaWorkerPillState =
        item.bucket === 'needs_you'
          ? item.members.some((member) => member.failed)
            ? 'failed'
            : 'waiting'
          : 'working';
      const parsed = parseWorkerPillTitle(item.title);
      const targetPreview = targetMember?.preview?.replace(/\s+/g, ' ').trim();
      const preview = distinctWorkItemPreview(item.title, targetPreview);
      const detail = localMatch?.progress?.detail?.trim() || preview;
      const pill: BakaWorkerPillItem = {
        id: item.id,
        title: item.title,
        shortLabel: parsed.shortLabel,
        detailTitle: parsed.detail,
        state,
        ...(detail ? { statusDetail: detail } : {}),
        canOpen,
        target: onlineTarget,
        workItem: item,
      };
      if (item.bucket === 'needs_you') needsYou.push(pill);
      else inProgress.push(pill);
    }

    return [...needsYou, ...inProgress];
  }

  const attention: BakaWorkerPillItem[] = [];
  const running: BakaWorkerPillItem[] = [];
  for (const worker of input.localWorkers ?? []) {
    const state = activeLocalWorkerState(worker.activity);
    if (!state) continue;
    const parsed = parseWorkerPillTitle(worker.title);
    const detail = worker.progress?.detail?.trim();
    const pill: BakaWorkerPillItem = {
      id: worker.id,
      title: worker.title,
      shortLabel: parsed.shortLabel,
      detailTitle: parsed.detail,
      state,
      ...(detail ? { statusDetail: detail } : {}),
      canOpen: Boolean(input.localRootId),
      target: input.localRootId
        ? { rootId: input.localRootId, sessionId: worker.id, kind: 'agent' as const }
        : null,
    };
    if (state === 'working') running.push(pill);
    else attention.push(pill);
  }
  return [...attention, ...running];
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
