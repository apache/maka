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

import type { tr as translate } from './locale';
import type { ActiveWorker } from './botTranscriptCore';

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

export function shownWorkers(workers: readonly ActiveWorker[], expanded: boolean) {
  return expanded ? workers : workers.slice(0, 2);
}
