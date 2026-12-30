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

import { cleanup, effect, signal } from 'nsh';
import type {
  AgentScheduleChange,
  AgentScheduledDetail,
  AgentScheduledInput,
  AgentScheduleRead,
  AgentSchedules,
  AgentScheduleResult,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import {
  hostMutate,
  hostQuery,
  MutationNotSubmitted,
  onWatchAvailability,
  watchHost,
} from '../bridge';
import { tr } from '../locale';

export class AutomationUnconfirmed extends Error {}

export async function changeAutomation(
  rootId: string,
  generation: number,
  change: Exclude<AgentScheduleChange, { kind: 'clear_finished' }>,
) {
  let result: AgentScheduleResult;
  try {
    result = await hostMutate<AgentScheduleResult>('agent', 'schedule', change, {
      rootId,
      generation,
    });
  } catch (cause) {
    if (cause instanceof MutationNotSubmitted) throw cause;
    throw new AutomationUnconfirmed(
      tr('Could not confirm the change. Check the automation before trying again.'),
      { cause },
    );
  }
  switch (result.kind) {
    case 'committed':
      return result;
    case 'conflict':
      throw new Error(tr('Automation changed. Reopen it to edit the latest version.'));
    case 'rejected':
      throw new Error(tr('Could not save the automation: {reason}', { reason: result.reason }));
    case 'cleared':
      throw new Error('Unexpected clear receipt for ' + change.kind);
  }
}
export async function saveAutomation(
  rootId: string,
  generation: number,
  detail: AgentScheduledDetail | null,
  input: AgentScheduledInput,
) {
  const result = await changeAutomation(
    rootId,
    generation,
    detail
      ? { kind: 'update', taskId: detail.task.id, revision: detail.revision, input }
      : { kind: 'create', input },
  );
  return result.taskId;
}

type ListRead = Extract<AgentScheduleRead, { kind: 'list' }>;
type Page = Extract<AgentSchedules, { kind: 'page' }>;
export const automationError = (cause: unknown) =>
  cause instanceof Error ? cause.message : String(cause);

export function automationPages(
  rootId: string,
  generation: () => number | undefined,
  filter: () => ListRead,
) {
  const page = signal<Page>();
  const failure = signal<string>();
  const loadingMore = signal(false);
  const refresh = signal(0);
  let epoch = 0;
  effect(() => {
    const connection = generation(),
      query = filter();
    refresh();
    page.set(undefined);
    loadingMore.set(false);
    failure.set(undefined);
    if (connection === undefined) return;
    const watch = watchHost<AgentSchedules>(
      rootId,
      connection,
      crypto.randomUUID(),
      'watchSchedules',
      query,
      (head) => {
        if (head.kind !== 'page') throw new Error('Unexpected schedule list: ' + head.kind);
        ++epoch;
        loadingMore.set(false);
        failure.set(undefined);
        page.set(head);
      },
      (cause) => {
        ++epoch;
        loadingMore.set(false);
        failure.set(automationError(cause));
      },
    );
    onWatchAvailability(watch.setAvailable);
    cleanup(() => {
      ++epoch;
      watch();
    });
  });
  const loadMore = async () => {
    const current = page(),
      connection = generation();
    if (loadingMore() || !current?.nextCursor || connection === undefined) return;
    const token = epoch;
    loadingMore.set(true);
    try {
      const next = await hostQuery<AgentSchedules>(
        'agent',
        'schedules',
        { ...filter(), cursor: current.nextCursor, expectedRevision: current.revision },
        rootId,
        connection,
      );
      // A watch update replaces the entire cursor chain, including requests already in flight.
      if (token !== epoch || generation() !== connection) return;
      if (next.kind === 'changed') {
        refresh.update((v) => v + 1);
        return;
      }
      if (next.kind !== 'page' || next.revision !== current.revision)
        throw new Error('Inconsistent schedule page');
      page.set({ ...next, tasks: [...current.tasks, ...next.tasks] });
    } catch (cause) {
      if (token === epoch) failure.set(automationError(cause));
    } finally {
      if (token === epoch) loadingMore.set(false);
    }
  };
  return { page, failure, loadingMore, loadMore, retry: () => refresh.update((v) => v + 1) };
}
