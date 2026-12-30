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

import type { AgentDelivery } from '../../../../../packages/plugin-sdk/src/generated/runtime';
import type { InboxItem } from './inbox';
import type { AgentInteractionRecord, SavedHostItem, AgentInteractionSummary } from '../bridge';

export const categories = ['approvals', 'questions', 'completed', 'failed'] as const;
export type Category = (typeof categories)[number];
export type AlertSource = {
  sessionId: string;
  generation: number;
  sessionTitle: string;
  incognito?: boolean;
};
type Pending = AlertSource & { summary: AgentInteractionSummary };

export function requestCategory({ summary }: Pending) {
  return summary.kind === 'question' || summary.kind === 'form' ? 'questions' : 'approvals';
}

function pendingGroups(rows: Pending[]) {
  const groups = new Map<string, Set<string>>();
  for (const row of rows) {
    const key = requestCategory(row) + ':' + row.sessionId;
    const group = groups.get(key);
    if (group) group.add(row.summary.requestId);
    else groups.set(key, new Set([row.summary.requestId]));
  }
  return groups;
}

// One banner per conversation and category, bound to an actual new request.
export function newRequests(previous: Pending[], items: Pending[]) {
  const before = pendingGroups(previous);
  const changes = new Map<string, Pending>();
  for (const row of items) {
    const key = requestCategory(row) + ':' + row.sessionId;
    if (!changes.has(key) && !before.get(key)?.has(row.summary.requestId)) changes.set(key, row);
  }
  return changes.values();
}

// History may already include the end of the run seen by the parallel
// observation. Replay from the observation updates lifecycle, not alerts.
export function trackTurns(through: number | undefined, runId?: string, observedThrough = 0) {
  return {
    pending: () => through !== undefined && runId !== undefined,
    end(events: readonly AgentDelivery[], finishing = false) {
      if (through === undefined) return [];
      const candidates: AgentDelivery[] = [];
      let completed: AgentDelivery | undefined;
      for (const event of events) {
        if (event.sequence <= observedThrough) continue;
        observedThrough = event.sequence;
        if (finishing && event.runId !== runId) continue;
        if (event.fact.kind === 'opened') runId = event.runId;
        if (event.fact.kind !== 'ended') continue;
        if (event.runId === runId) runId = undefined;
        if (event.sequence > through) {
          if (event.fact.failed) candidates.push(event);
          else completed = event;
        }
        if (finishing) break;
      }
      if (completed) candidates.push(completed);
      return candidates;
    },
  };
}

export function notificationBinding(host: SavedHostItem | undefined) {
  if (!host || host.ephemeral) return;
  return host.mirrored ? (host.serverBinding ?? undefined) : host.pairingId;
}

function notificationTarget(id: string, hosts: SavedHostItem[]) {
  const match =
    /^maka:(approvals|questions|completed|failed):(server-[a-f0-9]{64}|[a-f0-9-]+):([a-zA-Z0-9_-]+)(?::[^:]+(?::later)?)?$/.exec(
      id,
    );
  if (!match) return;
  const binding = match[2]!;
  const matches = hosts.filter((h) => notificationBinding(h) === binding);
  const host = matches.length === 1 ? matches[0] : undefined;
  if (host) return { rootId: host.rootId, binding, sessionId: match[3]! };
}

export function pendingNotices(items: Pending[]) {
  const pending = pendingGroups(items);
  return (item: { category: Category; sessionId: string; requestId?: string }) =>
    !item.requestId || !!pending.get(item.category + ':' + item.sessionId)?.has(item.requestId);
}

export function notificationSlot(
  group: string,
  requestId?: string,
  later = false,
  bannerRequest?: string,
) {
  const id = requestId
    ? group + ':' + encodeURIComponent(requestId) + (later ? ':later' : '')
    : group;
  return {
    id,
    dismissOnView: !later,
    key: later ? id : group,
    retire: later && bannerRequest === requestId ? group : undefined,
  };
}

export function notificationPress(
  id: string,
  hosts: SavedHostItem[],
  inbox: Record<string, InboxItem[]>,
) {
  const match = /:action:(view|remind)$/.exec(id);
  const notice = match ? id.slice(0, match.index) : id;
  const target = notificationTarget(notice, hosts);
  if (!target) return { kind: 'ignore' } as const;
  if (!match) return { kind: 'open', target } as const;
  const [, category, , , request] = notice.split(':');
  if (!request || (category !== 'approvals' && category !== 'questions'))
    return { kind: 'ignore' } as const;
  const { rootId, sessionId, binding } = target;
  const items = inbox[rootId];
  if (!items) return { kind: 'wait' } as const;
  const item = items.find(
    (row) => row.sessionId === sessionId && encodeURIComponent(row.summary.requestId) === request,
  );
  if (!item || category !== requestCategory(item)) return { kind: 'unavailable' } as const;
  return {
    kind: 'read',
    action: match[1] === 'view' ? 'view' : 'remind',
    category,
    binding,
    item,
    rootId,
    generation: item.generation,
    input: { sessionId, requestId: item.summary.requestId },
  } as const;
}

export type RequestRead = Extract<ReturnType<typeof notificationPress>, { kind: 'read' }>;

export function finishRequest(
  read: RequestRead,
  record: AgentInteractionRecord | null,
  host: SavedHostItem | undefined,
  generation: number | undefined,
  items: InboxItem[] | undefined,
) {
  const {
    item,
    input: { sessionId, requestId },
    binding,
    category,
  } = read;
  if (
    !record ||
    record.outcome != null ||
    record.execution.sessionId !== sessionId ||
    record.requestId !== requestId ||
    record.request.kind !== item.summary.kind ||
    generation !== read.generation ||
    notificationBinding(host) !== binding ||
    !items?.some(
      (row) =>
        row.sessionId === sessionId &&
        row.summary.requestId === requestId &&
        row.generation === generation &&
        row.summary.kind === item.summary.kind,
    )
  )
    return;
  if (read.action === 'view')
    return { kind: 'view', review: { item: { ...item, record }, binding } } as const;
  return { kind: 'remind', item, category, notice: { requestId, later: true } } as const;
}

export function notificationSessionTitle(
  sessionTitle: string,
  options?: {
    readonly isBaka?: boolean;
    readonly bakaDisplayName?: string | null;
    readonly defaultBakaName?: string;
  },
): string {
  if (options?.isBaka) {
    const custom = options.bakaDisplayName?.trim();
    if (custom) return custom;
    return sessionTitle.trim() || options.defaultBakaName?.trim() || 'Baka';
  }
  return sessionTitle.trim();
}
