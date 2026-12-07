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
const DROP_HIT_SLOP = 8;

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

function truncatePillLabel(text: string, maxChars: number): string {
  const chars = Array.from(text);
  if (chars.length <= maxChars) return text;
  return `${chars
    .slice(0, Math.max(1, maxChars - 1))
    .join('')
    .trimEnd()}…`;
}

export function parseWorkerPillTitle(
  title: string,
  maxChars = DEFAULT_PILL_LABEL_MAX_CHARS,
): WorkerPillTitle {
  const normalized = title.replace(/\s+/g, ' ').trim();
  if (!normalized) return { shortLabel: '', detail: '', hasPrefix: false };
  const separator = normalized.search(/[:：](?!\/\/)/);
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

export function insertWorkerReferenceDraft(
  draft: string,
  worker: Pick<ActiveWorker, 'id' | 'title'>,
): { next: string; inserted: boolean } {
  if (draft.includes(`](maka://session/${worker.id})`)) {
    return { next: draft, inserted: false };
  }
  const parsed = parseWorkerPillTitle(worker.title);
  const token = sessionInvocation({
    id: worker.id,
    title: parsed.shortLabel || worker.title,
    kind: 'agent',
  });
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
  let active: {
    id: number;
    worker: ActiveWorker;
    shortLabel: string;
    latestPoint: WorkerDragPoint;
    released: boolean;
    target: ComposerDropBounds | null;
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

  const commitIfReady = () => {
    if (!active || !active.released || !active.target) return;
    const { worker, latestPoint, target } = active;
    active = null;
    callbacks.onState(null);
    if (isPointInComposerDropBounds(latestPoint, target)) {
      callbacks.onDrop(worker);
    }
  };

  return {
    start(
      worker: ActiveWorker,
      shortLabel: string,
      point: WorkerDragPoint,
      measure: Promise<ComposerDropBounds | null>,
    ) {
      const id = ++generation;
      active = { id, worker, shortLabel, latestPoint: point, released: false, target: null };
      callbacks.onState(project(worker, shortLabel, point, null));
      void measure
        .then((bounds) => {
          if (!active || active.id !== id) return;
          if (!bounds) {
            active = null;
            callbacks.onState(null);
            return;
          }
          active.target = bounds;
          if (active.released) commitIfReady();
          else
            callbacks.onState(
              project(active.worker, active.shortLabel, active.latestPoint, bounds),
            );
        })
        .catch(() => {
          if (active && active.id === id) {
            active = null;
            callbacks.onState(null);
          }
        });
    },
    move(point: WorkerDragPoint) {
      if (!active || active.released) return;
      active.latestPoint = point;
      callbacks.onState(project(active.worker, active.shortLabel, point, active.target));
    },
    release(point?: WorkerDragPoint) {
      if (!active) return;
      if (point) active.latestPoint = point;
      active.released = true;
      if (active.target) commitIfReady();
      else callbacks.onState(null);
    },
    cancel() {
      generation++;
      active = null;
      callbacks.onState(null);
    },
  };
}
