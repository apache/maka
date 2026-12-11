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

import type {
  ConnectionVersionBasis,
  ServiceMethods,
  SettingsConnectionDetail,
} from '../../../../packages/plugin-sdk/src/index.js';

export type UsageResult = ServiceMethods['settings']['connectionUsageLimits']['output'];
type UsageReading = { result: UsageResult; refreshFailed: boolean };

export type UsageTarget =
  | {
      kind: 'connection';
      connectionId: string;
      basis?: ConnectionVersionBasis;
      sourceName?: string;
    }
  | { kind: 'external'; runtime: string; sourceName?: string };

export type UsageObservation = { reading: UsageReading; sourceName: string };

export interface UsageLimitsHost {
  query(
    endpoint: 'settings',
    method: 'connection',
    input: { connectionId: string; includeEditingFacts?: boolean },
  ): Promise<SettingsConnectionDetail>;
  query(
    endpoint: 'settings',
    method: 'connectionUsageLimits',
    input: ConnectionVersionBasis,
  ): Promise<UsageResult>;
  query(
    endpoint: 'agent',
    method: 'externalUsageLimits',
    input: { runtime: string; refresh?: boolean },
  ): Promise<UsageResult>;
}

const EXTERNAL_USAGE_RUNTIME_NAMES: Record<string, string> = {
  antigravity: 'Antigravity',
  codex: 'Codex',
  claude: 'Claude Code',
};

export function isExternalUsageRuntime(runtime: string | null | undefined): runtime is string {
  return typeof runtime === 'string' && runtime.trim().length > 0;
}

export function usageTargetKey(target: UsageTarget): string {
  return target.kind === 'external'
    ? `external:${target.runtime}`
    : `connection:${target.connectionId}`;
}

const STORE_KEY = Symbol.for('maka.usageLimitsStore');
const HOST_IDENTITY = Symbol.for('maka.hostIdentity');
const REFRESH_INTERVAL = 60_000;
const EXTERNAL_SWR_FOLLOWUP_INTERVAL = 8_000;

type SharedEntry = {
  host: UsageLimitsHost;
  target:
    | { kind: 'connection'; connectionId: string }
    | { kind: 'external'; runtime: string; sourceName?: string };
  subscribers: Set<(observation: UsageObservation | null) => void>;
  observation: UsageObservation | null;
  observationRevision: number | null;
  cachedConnection: { basis: ConnectionVersionBasis; name: string } | null;
  lastKnownRevision: number | null;
  freshUntil: number;
  inFlight: boolean;
  forceRefresh: boolean;
  coldRevalidatePending: boolean;
  generation: number;
  timer: ReturnType<typeof setTimeout> | undefined;
};

function clearTimer(entry: SharedEntry) {
  if (entry.timer === undefined) return;
  clearTimeout(entry.timer);
  entry.timer = undefined;
}

function scheduleRefresh(entry: SharedEntry, delayMs: number) {
  clearTimer(entry);
  if (entry.subscribers.size === 0) return;
  entry.timer = setTimeout(() => {
    entry.timer = undefined;
    if (entry.subscribers.size > 0 && !entry.inFlight) void fetchEntry(entry);
  }, delayMs);
}

async function resolveBasis(entry: SharedEntry, connectionId: string, generation: number) {
  const detail = await entry.host.query('settings', 'connection', {
    connectionId,
    includeEditingFacts: false,
  });
  if (entry.generation !== generation) return { kind: 'stale' as const };
  if (detail.kind !== 'ready') {
    return detail.actual === null ? { kind: 'missing' as const } : { kind: 'stale' as const };
  }
  if (!detail.enabled) {
    entry.cachedConnection = null;
    return { kind: 'disabled' as const };
  }
  entry.cachedConnection = {
    basis: { connectionId: detail.target.connectionId, revision: detail.target.revision },
    name: detail.name,
  };
  entry.lastKnownRevision = detail.target.revision;
  return { kind: 'ready' as const, ...entry.cachedConnection };
}

async function queryEntry(
  entry: SharedEntry,
  generation: number,
): Promise<{ result: UsageResult; sourceName?: string; revision?: number }> {
  if (entry.target.kind === 'external') {
    const refresh = entry.forceRefresh;
    entry.forceRefresh = false;
    return {
      result: await entry.host.query(
        'agent',
        'externalUsageLimits',
        refresh
          ? { runtime: entry.target.runtime, refresh: true }
          : { runtime: entry.target.runtime },
      ),
      sourceName:
        entry.target.sourceName ??
        EXTERNAL_USAGE_RUNTIME_NAMES[entry.target.runtime] ??
        entry.target.runtime,
    };
  }

  let connection = entry.cachedConnection;
  if (!connection) {
    const resolved = await resolveBasis(entry, entry.target.connectionId, generation);
    if (entry.generation !== generation) return { result: { kind: 'unavailable' } };
    if (resolved.kind === 'missing') return { result: { kind: 'unsupported' } };
    if (resolved.kind !== 'ready') return { result: { kind: 'superseded' } };
    connection = resolved;
  }

  const first = await entry.host.query('settings', 'connectionUsageLimits', connection.basis);
  if (entry.generation !== generation) return { result: { kind: 'unavailable' } };
  if (first.kind !== 'superseded') {
    return { result: first, sourceName: connection.name, revision: connection.basis.revision };
  }

  entry.cachedConnection = null;
  let resolved: Awaited<ReturnType<typeof resolveBasis>>;
  try {
    resolved = await resolveBasis(entry, entry.target.connectionId, generation);
  } catch {
    return { result: { kind: 'superseded' } };
  }
  if (entry.generation !== generation) return { result: { kind: 'unavailable' } };
  if (resolved.kind === 'missing') return { result: { kind: 'unsupported' } };
  if (resolved.kind !== 'ready') return { result: { kind: 'superseded' } };

  let retried: UsageResult;
  try {
    retried = await entry.host.query('settings', 'connectionUsageLimits', resolved.basis);
  } catch {
    return { result: { kind: 'superseded' } };
  }
  if (entry.generation !== generation) return { result: { kind: 'unavailable' } };
  if (retried.kind === 'unavailable') return { result: { kind: 'superseded' } };
  return { result: retried, sourceName: resolved.name, revision: resolved.basis.revision };
}

async function fetchEntry(entry: SharedEntry) {
  const generation = entry.generation;
  const wasForceRefresh = entry.forceRefresh;
  entry.inFlight = true;
  clearTimer(entry);

  let result: UsageResult;
  let sourceName: string | undefined;
  let revision: number | undefined;
  try {
    ({ result, sourceName, revision } = await queryEntry(entry, generation));
  } catch {
    result = { kind: 'unavailable' };
  }
  if (entry.generation !== generation) return;
  entry.inFlight = false;

  const previous = entry.observation;
  const keptPrevious = result.kind === 'unavailable' && previous?.reading.result.kind === 'ready';
  const observation: UsageObservation = keptPrevious
    ? {
        reading: { result: previous.reading.result, refreshFailed: true },
        sourceName: previous.sourceName,
      }
    : {
        reading: { result, refreshFailed: false },
        sourceName:
          sourceName ??
          (entry.target.kind === 'external'
            ? (entry.target.sourceName ??
              EXTERNAL_USAGE_RUNTIME_NAMES[entry.target.runtime] ??
              entry.target.runtime)
            : (previous?.sourceName ?? '')),
      };
  entry.observation = observation;
  if (!keptPrevious) entry.observationRevision = revision ?? null;
  // The first non-forced external read may return a persisted stale SWR snapshot while
  // the Host refreshes in the background; follow up once soon to surface fresh limits.
  const scheduleColdFollowup =
    entry.target.kind === 'external' &&
    entry.coldRevalidatePending &&
    !wasForceRefresh &&
    result.kind === 'ready';
  entry.coldRevalidatePending = false;
  const nextInterval = scheduleColdFollowup ? EXTERNAL_SWR_FOLLOWUP_INTERVAL : REFRESH_INTERVAL;
  entry.freshUntil = Date.now() + nextInterval;
  for (const subscriber of [...entry.subscribers]) subscriber(observation);

  if (entry.subscribers.size > 0 && result.kind !== 'unsupported') {
    scheduleRefresh(entry, nextInterval);
  }
}

type HostStore = {
  entries: Map<string, SharedEntry>;
  invalidationEpochs: Map<string, number>;
};

function hostStore(host: object, create: boolean): HostStore | undefined {
  const scope = globalThis as Record<PropertyKey, unknown>;
  let store = scope[STORE_KEY] as WeakMap<object, HostStore> | undefined;
  if (!store) {
    if (!create) return undefined;
    store = new WeakMap();
    scope[STORE_KEY] = store;
  }
  const identity = (host as Record<PropertyKey, unknown>)[HOST_IDENTITY];
  const hostKey = identity !== null && typeof identity === 'object' ? identity : host;
  let state = store.get(hostKey);
  if (!state && create) {
    state = { entries: new Map(), invalidationEpochs: new Map() };
    store.set(hostKey, state);
  }
  return state;
}

function invalidationEpoch(host: object, key: string): number {
  return hostStore(host, false)?.invalidationEpochs.get(key) ?? 0;
}

export function peekUsageLimits(host: object, target: UsageTarget): UsageObservation | null {
  const entry = hostStore(host, false)?.entries.get(usageTargetKey(target));
  if (!entry) return null;
  if (
    target.kind === 'connection' &&
    target.basis &&
    entry.observationRevision !== target.basis.revision
  ) {
    return null;
  }
  return entry.observation;
}

export function invalidateUsageLimits(host: object, target: UsageTarget) {
  const key = usageTargetKey(target);
  const state = hostStore(host, true)!;
  state.invalidationEpochs.set(key, (state.invalidationEpochs.get(key) ?? 0) + 1);
  const entry = state.entries.get(key);
  if (!entry) return;
  entry.generation++;
  entry.inFlight = false;
  entry.forceRefresh = true;
  entry.coldRevalidatePending = false;
  clearTimer(entry);
  entry.observation = null;
  entry.observationRevision = null;
  entry.freshUntil = 0;
  if (entry.subscribers.size === 0) {
    state.entries.delete(key);
    return;
  }
  for (const subscriber of [...entry.subscribers]) subscriber(null);
  void fetchEntry(entry);
}

export function invalidateExternalUsageLimits(host: object) {
  const runtimes = new Set(Object.keys(EXTERNAL_USAGE_RUNTIME_NAMES));
  const store = hostStore(host, false);
  if (store) {
    for (const entry of store.entries.values()) {
      if (entry.target.kind === 'external') runtimes.add(entry.target.runtime);
    }
  }
  for (const runtime of runtimes) {
    invalidateUsageLimits(host, { kind: 'external', runtime });
  }
}

export function watchUsageLimits(
  host: UsageLimitsHost,
  target: UsageTarget,
  publish: (observation: UsageObservation | null) => void,
): () => void {
  const entries = hostStore(host, true)!.entries;
  const now = Date.now();
  const key = usageTargetKey(target);
  for (const [existingKey, existing] of entries) {
    if (
      existingKey !== key &&
      existing.subscribers.size === 0 &&
      !existing.inFlight &&
      existing.freshUntil <= now
    ) {
      entries.delete(existingKey);
    }
  }
  let entry = entries.get(key);
  if (!entry) {
    entry = {
      host,
      target:
        target.kind === 'external'
          ? { kind: 'external', runtime: target.runtime, sourceName: target.sourceName }
          : { kind: 'connection', connectionId: target.connectionId },
      subscribers: new Set(),
      observation: null,
      observationRevision: null,
      cachedConnection: null,
      lastKnownRevision: null,
      freshUntil: 0,
      inFlight: false,
      forceRefresh: false,
      coldRevalidatePending: target.kind === 'external',
      generation: 0,
      timer: undefined,
    };
    entries.set(key, entry);
  } else {
    entry.host = host;
    if (target.kind === 'external' && entry.target.kind === 'external' && target.sourceName) {
      entry.target.sourceName = target.sourceName;
    }
  }

  if (target.kind === 'connection' && target.basis) {
    const incomingRevision = target.basis.revision;
    const supersedes =
      entry.lastKnownRevision === null
        ? entry.observation !== null || entry.inFlight
        : incomingRevision > entry.lastKnownRevision;
    if (supersedes) {
      entry.generation++;
      entry.inFlight = false;
      clearTimer(entry);
      entry.observation = null;
      entry.observationRevision = null;
      entry.freshUntil = 0;
      entry.cachedConnection = { basis: target.basis, name: target.sourceName ?? '' };
      entry.lastKnownRevision = incomingRevision;
      for (const subscriber of [...entry.subscribers]) subscriber(null);
    } else if (entry.cachedConnection === null && entry.lastKnownRevision === null) {
      entry.cachedConnection = { basis: target.basis, name: target.sourceName ?? '' };
      entry.lastKnownRevision = incomingRevision;
    }
  }

  let active = true;
  const listener = (observation: UsageObservation | null) => {
    if (active) publish(observation);
  };
  entry.subscribers.add(listener);
  if (entry.observation !== null) listener(entry.observation);

  if (!entry.inFlight) {
    const remaining = entry.freshUntil - Date.now();
    if (entry.observation !== null && remaining > 0) {
      if (entry.observation.reading.result.kind !== 'unsupported' && entry.timer === undefined) {
        scheduleRefresh(entry, remaining);
      }
    } else {
      void fetchEntry(entry);
    }
  }

  const currentEntry = entry;
  return () => {
    if (!active) return;
    active = false;
    currentEntry.subscribers.delete(listener);
    if (currentEntry.subscribers.size === 0) clearTimer(currentEntry);
  };
}

interface UsageLimitsSubscription {
  sync(target: UsageTarget | null, active: boolean): void;
  dispose(): void;
}

export function createUsageLimitsSubscription(
  host: UsageLimitsHost,
  publish: (observation: UsageObservation | null) => void,
): UsageLimitsSubscription {
  let activeKey: string | null = null;
  let activeRevision: number | undefined;
  let activeEpoch = 0;
  let stop: (() => void) | undefined;
  const detach = () => {
    stop?.();
    stop = undefined;
  };
  return {
    sync(current, active) {
      if (!current) {
        detach();
        activeKey = null;
        activeRevision = undefined;
        activeEpoch = 0;
        publish(null);
        return;
      }
      const key = usageTargetKey(current);
      const revision = current.kind === 'connection' ? current.basis?.revision : undefined;
      const epoch = invalidationEpoch(host, key);
      const sameTarget = key === activeKey && revision === activeRevision && epoch === activeEpoch;
      if (!active) {
        detach();
        if (!sameTarget) {
          activeKey = key;
          activeRevision = revision;
          activeEpoch = epoch;
          publish(peekUsageLimits(host, current));
        }
        return;
      }
      if (sameTarget && stop !== undefined) return;
      detach();
      activeKey = key;
      activeRevision = revision;
      activeEpoch = epoch;
      if (!sameTarget) publish(null);
      stop = watchUsageLimits(host, current, (next) => {
        activeEpoch = invalidationEpoch(host, key);
        publish(next);
      });
    },
    dispose() {
      detach();
      activeKey = null;
      activeRevision = undefined;
      activeEpoch = 0;
    },
  };
}
