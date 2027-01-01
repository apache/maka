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

import { approvalOutcome, approvalRejectionError } from '../approval';
import type { AgentInteractionResult } from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { computed, effect, network, signal, untracked } from 'nsh';
import {
  hasAgentEndpoint,
  hostMutate,
  hostQuery,
  watchHost,
  onWatchAvailability,
  type HostWatch,
  type AgentInteractionRecord,
  type AgentInteractionSummary,
  type AgentSessionPage,
  type AgentSession,
} from '../bridge';
import {
  activeHostInfo,
  connectedHosts,
  isBootstrapped,
  joinedServer,
  retryDisconnectedHosts,
  savedHosts,
  showToast,
} from './hostPool';
import { summarizePending, type PendingHost } from './pendingSummary';
import { workspaceLeaf } from './filePath';
import { hapticNotification } from './preferences';
import { refreshAllSessions } from './sessions';
import { catalogInput, readCatalog } from './sessionCatalog';

export interface InboxItem {
  key: string;
  rootId: string;
  hostName: string;
  sessionId: string;
  sessionTitle: string;
  homeRoomTitle?: string | null;
  incognito?: boolean;
  generation: number;
  workspaceName: string;
  requestId: string;
  summary: AgentInteractionSummary;
  record: AgentInteractionRecord | null;
}

const itemsByHost = signal<Record<string, InboxItem[]>>({});
type SyncState = { kind: 'loading' } | { kind: 'ready' } | { kind: 'failed'; error: string };
interface InboxStatus {
  sync: SyncState;
  watchError?: string;
  roomAgents?: AgentSession[];
}
const statusByHost = signal<Record<string, InboxStatus>>({});
type InboxResponse = Promise<AgentInteractionRecord | null>;
const responses = signal<Partial<Record<string, InboxResponse>>>({});
let initialized = false;

export function hostInboxSync(rootId: string) {
  if (!hasAgentEndpoint(activeHostInfo(rootId))) return { kind: 'idle' } as const;
  const status = statusByHost()[rootId];
  if (status?.sync.kind === 'failed') return status.sync;
  if (status?.watchError !== undefined)
    return { kind: 'failed', error: status.watchError } as const;
  return status?.sync.kind === 'ready'
    ? ({ kind: 'idle' } as const)
    : ({ kind: 'syncing' } as const);
}

export function waitingRoomAgents(rootId: string) {
  return statusByHost()[rootId]?.roomAgents ?? [];
}

export const allInboxItems = computed<InboxItem[]>(() => {
  const map = itemsByHost();
  const out: InboxItem[] = [];
  for (const { rootId, hostName } of savedHosts()) {
    for (const item of map[rootId] ?? []) {
      out.push(item.hostName === hostName ? item : { ...item, hostName });
    }
  }
  out.sort((a, b) => (b.record?.createdAt ?? 0) - (a.record?.createdAt ?? 0));
  return out;
});

export const inboxSnapshot = () => itemsByHost();

export function pendingForHost(rootId: string): PendingHost {
  const connection = activeHostInfo(rootId);
  const host = inboxHosts.get(rootId);
  const sync = hostInboxSync(rootId);
  if (
    !network().online ||
    !hasAgentEndpoint(connection) ||
    !host ||
    host.connectionGeneration !== connection?.generation
  )
    return { kind: 'unknown' };
  const items = itemsByHost()[rootId];
  if (sync.kind === 'failed') return { kind: 'failed', cached: items?.length ?? 0 };
  if (!items) return { kind: 'unknown' };
  return host.syncedRevision !== undefined
    ? { kind: 'ready', count: items.length }
    : { kind: 'refreshing', cached: items.length };
}

export const pendingSummary = computed(() => {
  const directory = joinedServer()?.sync;
  return summarizePending(
    savedHosts().map(({ rootId }) => pendingForHost(rootId)),
    isBootstrapped() && (directory == null || directory === 'ready'),
  );
});

export function reliablePendingCount() {
  const summary = pendingSummary();
  return summary.kind === 'ready' ? summary.count : undefined;
}

export const inboxRequestKey = (rootId: string, sessionId: string, requestId: string) =>
  rootId + '::' + sessionId + '::' + requestId;

export function pendingInboxResponse(key: string) {
  return responses()[key];
}

export function isInboxItemBusy(key: string): boolean {
  return !!responses()[key];
}

interface InboxHost {
  rootId: string;
  hostName: string;
  connectionGeneration: number;
  stopWatch?: HostWatch;
  queued?: string | null;
  flight?: { hint: string | null; revision?: string; obsolete?: boolean; dismissed: Set<string> };
  drain?: Promise<void>;
  syncedRevision?: string;
}
const inboxHosts = new Map<string, InboxHost>();
let inboxSequence = 0;

const current = (host: InboxHost) =>
  network().online &&
  inboxHosts.get(host.rootId) === host &&
  activeHostInfo(host.rootId)?.generation === host.connectionGeneration;
const message = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

function setStatus(host: InboxHost, patch: Partial<InboxStatus>) {
  statusByHost.update((prev) => ({
    ...prev,
    [host.rootId]: { ...prev[host.rootId], ...patch },
  }));
}

function startWatch(host: InboxHost) {
  host.stopWatch = watchHost<AgentSessionPage>(
    host.rootId,
    host.connectionGeneration,
    'pending:' + host.rootId + ':' + ++inboxSequence,
    'catalog',
    catalogInput('needs_you'),
    ({ revision }) => enqueueInbox(host, revision),
    (cause) => setStatus(host, { watchError: message(cause) }),
    () => {
      if (statusByHost()[host.rootId]?.watchError === undefined) return;
      if (host.flight) host.flight.obsolete = true;
      host.syncedRevision = undefined;
      setStatus(host, { sync: { kind: 'loading' }, watchError: undefined });
      void enqueueInbox(host, null);
    },
  );
}

function enqueueInbox(host: InboxHost, hint: string | null): Promise<void> | undefined {
  if (!current(host)) return undefined;
  if (hint !== null) {
    if (hint === host.flight?.revision) {
      // The ordered stream has caught up to the revision we're reading.
      if (host.queued !== null) host.queued = undefined;
      return host.drain;
    }
    if (
      host.queued === null ||
      hint === host.flight?.hint ||
      (!host.flight && hint === host.syncedRevision)
    )
      return host.drain;
  }
  host.queued = hint;
  if (!host.flight) {
    const run = drainInbox(host).finally(() => {
      if (host.drain === run) host.drain = undefined;
    });
    host.drain = run;
  }
  return host.drain;
}

export function refreshHostInbox(rootId: string, retry = false) {
  const host = inboxHosts.get(rootId);
  if (!host) return;
  if (retry) host.stopWatch?.retry();
  void enqueueInbox(host, null);
}

export async function refreshAllInboxes() {
  retryDisconnectedHosts();
  const tasks: Promise<void>[] = [];
  for (const host of inboxHosts.values()) {
    host.stopWatch?.retry();
    const task = enqueueInbox(host, null);
    if (task) tasks.push(task);
  }
  await Promise.all(tasks);
}

async function drainInbox(host: InboxHost) {
  const { rootId, hostName } = host;
  // Revisions are opaque digests. A list retry can overtake the stream,
  // so re-read the head instead of publishing a delayed push's page.
  while (current(host) && host.queued !== undefined) {
    const hint = host.queued;
    host.queued = undefined;
    if (hint !== null && hint === host.syncedRevision) continue;
    const flight: NonNullable<InboxHost['flight']> = { hint, dismissed: new Set() };
    host.flight = flight;
    setStatus(host, { sync: { kind: 'loading' } });
    try {
      const catalog = await readCatalog(rootId, 'needs_you', () => current(host), {
        kind: 'head',
      });
      if (!catalog || !current(host)) return;
      if (flight.obsolete) continue;
      flight.revision = catalog.revision;
      if (hint !== null && catalog.revision === host.syncedRevision) {
        setStatus(host, { sync: { kind: 'ready' } });
        continue;
      }
      setStatus(host, { roomAgents: catalog.sessions.filter((session) => session.homeRoom) });
      const results = await readInboxItems(host, catalog.sessions);
      if (!current(host)) return;
      if (flight.obsolete) continue;
      itemsByHost.update((prev) => ({
        ...prev,
        [rootId]: results.filter(({ key }) => !flight.dismissed.has(key)),
      }));
      host.syncedRevision = catalog.revision;
      setStatus(host, { sync: { kind: 'ready' } });
    } catch (cause) {
      if (!current(host)) return;
      if (flight.obsolete) continue;
      host.syncedRevision = undefined;
      setStatus(host, { sync: { kind: 'failed', error: message(cause) } });
    } finally {
      host.flight = undefined;
    }
  }
}

async function readInboxItems(host: InboxHost, sessions: AgentSession[]) {
  const { rootId, hostName } = host;
  const results: InboxItem[] = [];
  // Bound RPC fan-out, but don't pay two sequential network round trips per
  // session across the entire inbox before we can publish a badge.
  const batchSize = 8;
  for (let offset = 0; offset < sessions.length; offset += batchSize) {
    const batch = await Promise.allSettled(
      sessions.slice(offset, offset + batchSize).map(async (session) => {
        const pending = await hostQuery<{
          revision: number;
          entries: AgentInteractionSummary[];
        }>('agent', 'pendingInteractions', { sessionId: session.id }, rootId);
        if (!current(host)) return;
        if (!pending.entries.length) return;
        const items: InboxItem[] = [];
        const workspaceName = workspaceLeaf(session.workspace?.path) || '';
        for (const summary of pending.entries) {
          const record = await hostQuery<AgentInteractionRecord | null>(
            'agent',
            'interaction',
            { sessionId: session.id, requestId: summary.requestId },
            rootId,
          );
          if (!current(host)) return;
          if (!record) continue;
          if (record.outcome !== null && record.outcome !== undefined) {
            continue;
          }
          items.push({
            key: inboxRequestKey(rootId, session.id, summary.requestId),
            rootId,
            hostName,
            sessionId: session.id,
            sessionTitle: session.title,
            homeRoomTitle: session.homeRoomTitle,
            incognito: session.incognito,
            generation: host.connectionGeneration,
            workspaceName,
            requestId: summary.requestId,
            summary,
            record,
          });
        }
        return items;
      }),
    );
    if (!current(host)) break;
    for (const result of batch) {
      if (result.status === 'rejected') throw result.reason;
      if (result.value) results.push(...result.value);
    }
  }
  return results;
}

export function dismissInboxRequest(rootId: string, sessionId: string, requestId: string) {
  const key = inboxRequestKey(rootId, sessionId, requestId);
  inboxHosts.get(rootId)?.flight?.dismissed.add(key);
  itemsByHost.update((prev) => {
    const items = prev[rootId];
    return items ? { ...prev, [rootId]: items.filter((item) => item.key !== key) } : prev;
  });
}

export async function withInboxResponse(
  key: string,
  send: () => Promise<AgentInteractionRecord | null>,
) {
  if (isInboxItemBusy(key)) return null;
  const response = send();
  responses.update((prev) => ({ ...prev, [key]: response }));
  try {
    return await response;
  } finally {
    responses.update((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
  }
}

export function respondInboxItem(
  item: InboxItem,
  answer: Record<string, unknown>,
  active: () => boolean,
) {
  if (!active()) return Promise.resolve(null);
  return withInboxResponse(item.key, () => sendInboxResponse(item, answer, active));
}

async function sendInboxResponse(
  item: InboxItem,
  answer: Record<string, unknown>,
  active: () => boolean,
) {
  const generation = activeHostInfo(item.rootId)?.generation;
  const current = () =>
    generation !== undefined && activeHostInfo(item.rootId)?.generation === generation;
  try {
    const result = await hostMutate<AgentInteractionResult>(
      'agent',
      'respond',
      {
        sessionId: item.sessionId,
        requestId: item.requestId,
        answer,
      },
      { rootId: item.rootId, generation },
    );
    if (!current()) return null;
    if (result.kind === 'recorded' || result.reason === 'closed') {
      dismissInboxRequest(item.rootId, item.sessionId, item.requestId);
    }
    refreshHostInbox(item.rootId);
    if (result.kind === 'rejected') {
      throw approvalRejectionError(result.reason);
    }
    if (active())
      hapticNotification(approvalOutcome(result.record.outcome) === false ? 'warning' : 'success');
    void refreshAllSessions();
    return result.record;
  } catch (cause) {
    if (active() && current()) hapticNotification('error');
    showToast(cause instanceof Error ? cause.message : String(cause));
    return null;
  }
}

export function startInboxStore() {
  if (initialized) return;
  initialized = true;

  onWatchAvailability((available) => {
    for (const host of inboxHosts.values()) host.stopWatch?.setAvailable(available);
  });

  effect(() => {
    const online = network().online;
    const hosts = connectedHosts().filter((entry) => hasAgentEndpoint(entry.connection));
    const roots = new Map(
      hosts.map(({ host, connection }) => [host.rootId, connection.generation]),
    );
    for (const [rootId, host] of inboxHosts) {
      const sameConnection = roots.get(rootId) === host.connectionGeneration;
      if (sameConnection && !!host.stopWatch === online) continue;
      inboxHosts.delete(rootId);
      host.stopWatch?.();
      if (sameConnection) continue;
      itemsByHost.update((prev) => {
        const next = { ...prev };
        delete next[rootId];
        return next;
      });
      statusByHost.update((prev) => {
        const next = { ...prev };
        delete next[rootId];
        return next;
      });
    }
    for (const {
      host: { rootId, hostName },
      connection: { generation },
    } of hosts) {
      if (inboxHosts.has(rootId)) continue;
      const host: InboxHost = { rootId, hostName, connectionGeneration: generation };
      inboxHosts.set(rootId, host);
      setStatus(host, { sync: { kind: 'loading' } });
      if (!online) continue;
      startWatch(host);
      untracked(() => enqueueInbox(host, null));
    }
  });
}
