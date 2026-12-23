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
import type { SavedHostItem, AgentInteractionSummary } from '../bridge';

export const categories = ['approvals', 'questions', 'completed', 'failed'] as const;
export type Category = (typeof categories)[number];
export type AlertSource = {
  sessionId: string;
  generation: number;
  sessionTitle: string;
  incognito?: boolean;
};
type Pending = AlertSource & { summary: AgentInteractionSummary };

export function pendingGroups(rows: Pending[]) {
  const groups = new Map<string, { source: Pending; category: Category; requests: Set<string> }>();
  for (const source of rows) {
    const { sessionId, summary } = source;
    const category =
      summary.kind === 'question' || summary.kind === 'form' ? 'questions' : 'approvals';
    const key = category + ':' + sessionId;
    const group = groups.get(key);
    if (group) group.requests.add(summary.requestId);
    else
      groups.set(key, {
        source,
        category,
        requests: new Set([summary.requestId]),
      });
  }
  return groups;
}

export function pendingChanges(previous: Pending[], items: Pending[]) {
  const before = pendingGroups(previous);
  const next = pendingGroups(items);
  const changes: { source: AlertSource; category: Category; show: boolean }[] = [];
  for (const [key, { source, category, requests }] of next) {
    const old = before.get(key);
    if ([...requests].some((id) => !old?.requests.has(id)))
      changes.push({ source, category, show: true });
  }
  for (const [key, { source, category }] of before) {
    if (!next.has(key)) changes.push({ source, category, show: false });
  }
  return changes;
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

export function notificationTarget(id: string, hosts: SavedHostItem[]) {
  const match =
    /^maka:(approvals|questions|completed|failed):(server-[a-f0-9]{64}|[a-f0-9-]+):([a-zA-Z0-9_-]+)$/.exec(
      id,
    );
  if (!match) return;
  const binding = match[2]!;
  const host = hosts.find((h) => notificationBinding(h) === binding);
  if (host) return { rootId: host.rootId, binding, sessionId: match[3]! };
}
