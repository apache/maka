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

import { sessionInvocation } from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';
import type { tr as translate } from './locale';
import type { ActiveWorker } from './bakaTranscriptCore';

export const DEFAULT_VISIBLE_WORKER_PILLS = 6;

export type WorkerPillTitle = {
  readonly shortLabel: string;
  readonly detail: string;
  readonly hasPrefix: boolean;
};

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

export function parseWorkerPillTitle(title: string): WorkerPillTitle {
  const normalized = title.replace(/\s+/g, ' ').trim();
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

/** Strip inline Markdown markers so single-line worker pills never leak raw backticks or formatting tokens. */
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

type WorkerMessage =
  | 'Completed'
  | 'Failed'
  | 'Run cancelled'
  | 'Waiting to retry'
  | 'Waiting for access to be restored'
  | 'Worker blocked'
  | 'Waiting for approval'
  | 'Awaiting form'
  | 'Awaiting permission'
  | 'Awaiting reply'
  | 'Waiting'
  | 'Worker thinking'
  | 'Generating answer…'
  | 'Running tests'
  | 'Building'
  | 'Inspecting repository'
  | 'Running a command'
  | 'Running {detail}'
  | 'Editing {detail}'
  | 'Reading {detail}'
  | 'Worker running';

export function workerStatus(
  worker: ActiveWorker,
  tr: (key: WorkerMessage, values?: { detail: string }) => string,
) {
  const { activity, progress } = worker;
  const detail = progress?.detail;
  switch (activity) {
    case 'completed':
      return tr('Completed');
    case 'failed':
      return tr('Failed');
    case 'cancelled':
      return tr('Run cancelled');
    case 'retrying':
      return tr('Waiting to retry');
    case 'awaitingAccess':
      return tr('Waiting for access to be restored');
    case 'blocked':
      return tr('Worker blocked');
    case 'waiting':
      switch (progress?.kind) {
        case 'approval':
          return tr('Waiting for approval');
        case 'form':
          return tr('Awaiting form');
        case 'permission':
          return tr('Awaiting permission');
        case 'question':
          return tr('Awaiting reply');
        default:
          return tr('Waiting');
      }
  }
  switch (progress?.kind) {
    case 'thinking':
      return tr('Worker thinking');
    case 'generating':
      return tr('Generating answer…');
    case 'command':
      switch (detail) {
        case 'test':
          return tr('Running tests');
        case 'build':
          return tr('Building');
        case 'inspect':
          return tr('Inspecting repository');
        default:
          return tr('Running a command');
      }
    case 'tool':
      if (detail) return tr('Running {detail}', { detail });
      break;
    case 'edit':
      if (detail) return tr('Editing {detail}', { detail });
      break;
    case 'read':
      if (detail) return tr('Reading {detail}', { detail });
      break;
    case 'summary': {
      const cleaned = detail ? stripWorkerPillMarkdown(detail) : '';
      if (cleaned) return cleaned;
      break;
    }
  }
  return tr('Worker running');
}

export function workerPillStatus(
  worker: ActiveWorker,
  tr: (key: WorkerMessage, values?: { detail: string }) => string,
) {
  switch (worker.activity) {
    case 'completed':
      return tr('Completed');
    case 'failed':
      return tr('Failed');
    case 'cancelled':
      return tr('Run cancelled');
    case 'blocked':
      return tr('Worker blocked');
    case 'retrying':
    case 'awaitingAccess':
    case 'waiting':
      return tr('Waiting');
    default:
      return worker.progress?.kind === 'thinking' ? tr('Worker thinking') : tr('Worker running');
  }
}

export function workerLabel(worker: ActiveWorker, tr: typeof translate) {
  const status = workerStatus(worker, tr);
  return worker.title.trim() && worker.title.trim() !== status
    ? [worker.title.trim(), status].join(' · ')
    : status;
}

export function shownWorkers(
  workers: readonly ActiveWorker[],
  expanded: boolean,
  cap = DEFAULT_VISIBLE_WORKER_PILLS,
) {
  return expanded ? workers : workers.slice(0, cap);
}

export function hasWorkerReferenceInDraft(draft: string, workerId: string): boolean {
  return draft.includes(`](maka://session/${workerId})`);
}

export function workerReferenceToken(worker: Pick<ActiveWorker, 'id' | 'title'>): string {
  const parsed = parseWorkerPillTitle(worker.title);
  return sessionInvocation({
    id: worker.id,
    title: parsed.shortLabel || worker.title,
    kind: 'agent',
  });
}

export function insertWorkerReferenceDraft(
  draft: string,
  worker: Pick<ActiveWorker, 'id' | 'title'>,
): { next: string; inserted: boolean } {
  if (hasWorkerReferenceInDraft(draft, worker.id)) {
    return { next: draft, inserted: false };
  }
  const token = workerReferenceToken(worker);
  const next =
    draft === '' ? `${token} ` : /\s$/.test(draft) ? `${draft}${token} ` : `${draft} ${token} `;
  return { next, inserted: true };
}

export type WorkerGridSlot =
  | { readonly kind: 'worker'; readonly key: string; readonly worker: ActiveWorker }
  | { readonly kind: 'toggle'; readonly key: '__toggle__' }
  | { readonly kind: 'spacer'; readonly key: string };

export type WorkerGridRow = {
  readonly index: number;
  readonly slots: readonly WorkerGridSlot[];
};

export function workerGridColumns(containerWidth: number, idiom: string): 1 | 2 | 3 {
  if (idiom === 'phone') {
    return containerWidth > 0 && containerWidth < 300 ? 1 : 2;
  }
  if (containerWidth <= 0) return 3;
  if (containerWidth >= 560) return 3;
  if (containerWidth >= 320) return 2;
  return 1;
}

export function buildWorkerGridRows(
  workers: readonly ActiveWorker[],
  columns: number,
  showToggle: boolean,
): WorkerGridRow[] {
  const cols = Math.max(1, Math.floor(columns));
  const items: WorkerGridSlot[] = workers.map((worker) => ({
    kind: 'worker' as const,
    key: worker.id,
    worker,
  }));
  if (showToggle) {
    items.push({ kind: 'toggle', key: '__toggle__' });
  }
  const rows: WorkerGridRow[] = [];
  for (let i = 0; i < items.length; i += cols) {
    const rowIndex = rows.length;
    const slots = items.slice(i, i + cols);
    while (slots.length < cols) {
      slots.push({ kind: 'spacer', key: 'spacer-' + rowIndex + '-' + slots.length });
    }
    rows.push({ index: rowIndex, slots });
  }
  return rows;
}
