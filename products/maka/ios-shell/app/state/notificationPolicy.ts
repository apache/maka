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
type Pending = { sessionId: string; summary: AgentInteractionSummary };

function pendingGroups(rows: Pending[]) {
  const groups = new Map<
    string,
    { sessionId: string; category: Category; requests: Set<string> }
  >();
  for (const { sessionId, summary } of rows) {
    const category =
      summary.kind === 'question' || summary.kind === 'form' ? 'questions' : 'approvals';
    const key = category + ':' + sessionId;
    const group = groups.get(key);
    if (group) group.requests.add(summary.requestId);
    else groups.set(key, { sessionId, category, requests: new Set([summary.requestId]) });
  }
  return groups;
}

export function pendingChanges(previous: Pending[] | undefined, items: Pending[]) {
  if (!previous) return [];
  const before = pendingGroups(previous);
  const next = pendingGroups(items);
  const changes: { sessionId: string; category: Category; show: boolean }[] = [];
  for (const [key, { sessionId, category, requests }] of next) {
    const old = before.get(key);
    if ([...requests].some((id) => !old?.requests.has(id)))
      changes.push({ sessionId, category, show: true });
  }
  for (const [key, { sessionId, category }] of before) {
    if (!next.has(key)) changes.push({ sessionId, category, show: false });
  }
  return changes;
}

// The watch replays history for transcript reconstruction. Only events past
// the initial read fence and the last delivered sequence can be alerts.
export function watchEnd(through: number | undefined) {
  return (events: readonly AgentDelivery[]) => {
    let latest: AgentDelivery | undefined;
    if (through === undefined) return;
    for (const event of events) {
      if (event.sequence <= through) continue;
      through = event.sequence;
      if (event.fact.kind === 'ended') latest = event;
    }
    return latest;
  };
}

export function notificationTarget(id: string, hosts: SavedHostItem[]) {
  const match = /^maka:(approvals|questions|completed|failed):([a-f0-9-]+):([a-zA-Z0-9_-]+)$/.exec(
    id,
  );
  if (!match) return;
  const pairingId = match[2]!;
  const host = hosts.find((h) => h.pairingId === pairingId && !h.mirrored && !h.ephemeral);
  if (host) return { rootId: host.rootId, pairingId, sessionId: match[3]! };
}
