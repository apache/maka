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

import type { ComposerDropBounds } from '../../../../packages/plugin-sdk/src/composer-view.js';
import { sessionInvocation } from '../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import type { tr as translate } from './locale';
import type { ActiveWorker } from './botTranscriptCore';

export const DEFAULT_VISIBLE_WORKER_PILLS = 6;
const DEFAULT_PILL_LABEL_MAX_CHARS = 24;
export const DEFAULT_PILL_STATUS_MAX_CHARS = 22;
const DROP_HIT_SLOP = 8;

const graphemeSegmenter =
  typeof Intl !== 'undefined' && typeof Intl.Segmenter === 'function'
    ? new Intl.Segmenter(undefined, { granularity: 'grapheme' })
    : null;

export type WorkerPillTitle = {
  readonly shortLabel: string;
  readonly detail: string;
  readonly hasPrefix: boolean;
};

export type WorkerDragPoint = {
  readonly pageX: number;
  readonly pageY: number;
};

export type WorkerPillDragState = {
  readonly worker: ActiveWorker;
  readonly shortLabel: string;
  readonly pageX: number;
  readonly pageY: number;
  readonly overComposer: boolean;
};

function splitGraphemes(text: string): string[] {
  if (!graphemeSegmenter) return Array.from(text);
  return Array.from(graphemeSegmenter.segment(text), (part) => part.segment);
}

function truncatePillLabel(text: string, maxChars: number): string {
  const graphemes = splitGraphemes(text);
  if (graphemes.length <= maxChars) return text;
  return `${graphemes
    .slice(0, Math.max(1, maxChars - 1))
    .join('')
    .trimEnd()}…`;
}

function findTitleSeparator(text: string): number {
  for (let i = 1; i < text.length; i++) {
    const ch = text[i];
    if (ch !== ':' && ch !== '：') continue;
    const prefix = text.slice(0, i).trim();
    if (prefix.length === 0) continue;
    if (ch === '：') return i;
    if (
      i + 1 < text.length &&
      /\s/.test(text[i + 1]) &&
      !prefix.includes('://') &&
      !/^\d+$/.test(prefix) &&
      !/^[A-Za-z]$/.test(prefix)
    ) {
      return i;
    }
  }
  return -1;
}

export function parseWorkerPillTitle(
  title: string,
  maxChars = DEFAULT_PILL_LABEL_MAX_CHARS,
): WorkerPillTitle {
  const normalized = title.replace(/\s+/g, ' ').trim();
  if (!normalized) return { shortLabel: '', detail: '', hasPrefix: false };
  const separator = findTitleSeparator(normalized);
  if (separator > 0) {
    const prefix = normalized.slice(0, separator).trim();
    if (prefix.length > 0) {
      return {
        shortLabel: truncatePillLabel(prefix, maxChars),
        detail: normalized,
        hasPrefix: true,
      };
    }
  }
  return {
    shortLabel: truncatePillLabel(normalized, maxChars),
    detail: normalized,
    hasPrefix: false,
  };
}

export function formatWorkerPillStatus(
  status: string,
  maxChars = DEFAULT_PILL_STATUS_MAX_CHARS,
): string {
  const normalized = status.replace(/\s+/g, ' ').trim();
  if (!normalized) return '';
  return truncatePillLabel(normalized, maxChars);
}

export function workerStatus(worker: ActiveWorker, tr: typeof translate) {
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
    case 'summary':
      if (detail) return detail;
      break;
  }
  return tr('Worker running');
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

export function isPointInComposerDropBounds(
  point: WorkerDragPoint,
  bounds: ComposerDropBounds,
  slop = DROP_HIT_SLOP,
): boolean {
  return (
    point.pageX >= bounds.x - slop &&
    point.pageX <= bounds.x + bounds.width + slop &&
    point.pageY >= bounds.y - slop &&
    point.pageY <= bounds.y + bounds.height + slop
  );
}

export function createWorkerPillDragController(callbacks: {
  onState(state: WorkerPillDragState | null): void;
  onDrop(worker: ActiveWorker): void;
}) {
  let generation = 0;
  let measureSerial = 0;
  let active: {
    id: number;
    worker: ActiveWorker;
    shortLabel: string;
    latestPoint: WorkerDragPoint;
    released: boolean;
    target: ComposerDropBounds | null;
    measure: () => Promise<ComposerDropBounds | null>;
  } | null = null;

  const project = (
    worker: ActiveWorker,
    shortLabel: string,
    point: WorkerDragPoint,
    target: ComposerDropBounds | null,
  ): WorkerPillDragState => ({
    worker,
    shortLabel,
    pageX: point.pageX,
    pageY: point.pageY,
    overComposer: target !== null && isPointInComposerDropBounds(point, target),
  });

  const refreshTarget = () => {
    if (!active || active.released) return;
    const { id, measure } = active;
    const seq = ++measureSerial;
    void measure()
      .then((bounds) => {
        if (!active || active.id !== id || active.released || seq !== measureSerial) return;
        active.target = bounds;
        callbacks.onState(project(active.worker, active.shortLabel, active.latestPoint, bounds));
      })
      .catch(() => {
        if (active && active.id === id && !active.released && seq === measureSerial) {
          active.target = null;
          callbacks.onState(project(active.worker, active.shortLabel, active.latestPoint, null));
        }
      });
  };

  return {
    start(
      worker: ActiveWorker,
      shortLabel: string,
      point: WorkerDragPoint,
      measure: () => Promise<ComposerDropBounds | null>,
    ) {
      const id = ++generation;
      active = {
        id,
        worker,
        shortLabel,
        latestPoint: point,
        released: false,
        target: null,
        measure,
      };
      callbacks.onState(project(worker, shortLabel, point, null));
      refreshTarget();
    },
    refresh() {
      refreshTarget();
    },
    move(point: WorkerDragPoint) {
      if (!active || active.released) return;
      active.latestPoint = point;
      callbacks.onState(project(active.worker, active.shortLabel, point, active.target));
    },
    release(point?: WorkerDragPoint) {
      if (!active || active.released) return;
      if (point) active.latestPoint = point;
      active.released = true;
      const { id, worker, latestPoint, target: cachedTarget, measure } = active;
      active = null;
      callbacks.onState(null);
      void measure()
        .then(
          (freshBounds) => freshBounds ?? cachedTarget,
          () => cachedTarget,
        )
        .then((bounds) => {
          if (generation !== id || !bounds) return;
          if (isPointInComposerDropBounds(latestPoint, bounds)) {
            callbacks.onDrop(worker);
          }
        });
    },
    cancel() {
      generation++;
      measureSerial++;
      active = null;
      callbacks.onState(null);
    },
  };
}
