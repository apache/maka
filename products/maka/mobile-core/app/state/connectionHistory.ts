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

const sources = [
  'scan',
  'pair',
  'server',
  'serverManual',
  'saved',
  'automatic',
  'catalog',
  'host',
  'websocket',
  'background',
] as const;
const phases = [
  'webSocket',
  'ticket',
  'endpoint',
  'route',
  'pairInfo',
  'redeem',
  'channel',
  'sendConnect',
  'waitConnected',
  'validate',
] as const;
const stages = [
  ...phases,
  'camera',
  'qr',
  'save',
  'install',
  'directory',
  'enroll',
  'mirror',
  'firstWatchDelivery',
  'probe',
  'path',
  'lost',
  'disconnect',
  'retired',
  'unpair',
] as const;
const outcomes = [
  'observed',
  'ok',
  'closed',
  'failed',
  'accessDenied',
  'localAccessBlocked',
  'serverRevoked',
  'serverNotAuthorized',
  'timedOut',
  'unknown',
  'transport',
  'pairing',
  'protocol',
  'io',
  'tls',
  'storage',
  'invalid',
] as const;
const routes = ['direct', 'relay', 'websocket'] as const;

export type ConnectionStep = {
  source: (typeof sources)[number];
  stage: (typeof stages)[number];
  outcome: (typeof outcomes)[number];
  ms: number;
  root?: string;
  name?: string;
  address?: string;
  code?: number;
  attempt?: number;
  route?: (typeof routes)[number];
  timings?: [(typeof phases)[number], number][];
};
export type ConnectionEntry = ConnectionStep & { sequence: number; at: number };
export type ConnectionFilter = {
  minutes: 0 | 5 | 60;
  status: 'all' | 'ok' | 'failed' | 'closed';
  kind:
    | 'all'
    | 'scan'
    | 'server'
    | 'reconnect'
    | 'catalog'
    | 'background'
    | 'quic'
    | (typeof routes)[number];
};

export class DiagnosticTimers {
  private pending?: WeakMap<object, number>;

  reset(enabled: boolean) {
    this.pending = enabled ? new WeakMap() : undefined;
  }

  start(watch: object) {
    this.pending?.set(watch, Date.now());
  }

  startProbe() {
    if (!this.pending) return;
    const probe = {};
    this.start(probe);
    return probe;
  }

  take(watch: object): number | undefined {
    const started = this.pending?.get(watch);
    if (started === undefined) return;
    this.pending?.delete(watch);
    return Math.max(0, Date.now() - started);
  }

  firstCatalogDelivery(watch: object, outcome: 'ok' | 'failed'): ConnectionStep | undefined {
    const ms = this.take(watch);
    if (ms !== undefined) return { source: 'catalog', stage: 'firstWatchDelivery', outcome, ms };
  }
}

function duration(ms: number) {
  return Number.isSafeInteger(ms) && ms >= 0;
}

export function appendStep(
  history: ConnectionEntry[],
  input: unknown,
  at = Date.now(),
): ConnectionEntry[] {
  if (!input || typeof input !== 'object') return history;
  const {
    source,
    stage,
    outcome,
    ms,
    root,
    name,
    address,
    code,
    attempt,
    route,
    timings,
    at: completedAt = at,
  } = input as ConnectionStep & { at?: number };
  if (!duration(completedAt) || completedAt > 8_640_000_000_000_000) return history;
  if (
    !sources.includes(source) ||
    !stages.includes(stage) ||
    !outcomes.includes(outcome) ||
    !duration(ms) ||
    (root != null && (typeof root !== 'string' || !/^[a-zA-Z0-9_-]+$/.test(root))) ||
    (name != null && typeof name !== 'string') ||
    (address != null && (typeof address !== 'string' || /[/?#@]/.test(address))) ||
    (code != null && !Number.isSafeInteger(code)) ||
    (attempt != null && !duration(attempt)) ||
    (route != null && !routes.includes(route))
  )
    return history;

  // Rebuild the record at the bridge boundary. Never retain the payload or
  // its nested arrays, even if a producer adds extra diagnostic fields.
  const entry: ConnectionEntry = {
    sequence: (history[0]?.sequence ?? 0) + 1,
    at: completedAt,
    source,
    stage,
    outcome,
    ms,
  };
  if (root != null) entry.root = root;
  if (name != null) entry.name = name;
  if (address != null) entry.address = address;
  if (code != null) entry.code = code;
  if (attempt != null) entry.attempt = attempt;
  if (route != null) entry.route = route;
  if (timings !== undefined) {
    if (!Array.isArray(timings) || !timings.length || timings.length > phases.length)
      return history;
    entry.timings = [];
    for (const pair of timings) {
      if (
        !Array.isArray(pair) ||
        pair.length !== 2 ||
        !phases.includes(pair[0]) ||
        !duration(pair[1]) ||
        pair[1] > ms
      )
        return history;
      entry.timings.push([pair[0], pair[1]]);
    }
    if (entry.timings.at(-1)?.[0] !== stage) return history;
  }
  return [entry, ...history.slice(0, 99)];
}

export function closed(step: ConnectionStep) {
  return (
    step.stage === 'lost' ||
    step.stage === 'disconnect' ||
    step.stage === 'unpair' ||
    step.stage === 'retired'
  );
}

export function failed(step: ConnectionStep) {
  return step.outcome !== 'observed' && step.outcome !== 'ok' && step.outcome !== 'closed';
}

export function matchesStep(step: ConnectionEntry, filter: ConnectionFilter, now: number) {
  if (filter.minutes && now - step.at >= filter.minutes * 60000) return false;
  if (filter.status === 'closed' && !closed(step)) return false;
  if (filter.status === 'failed' && !failed(step)) return false;
  if (filter.status === 'ok' && (closed(step) || step.outcome !== 'ok')) return false;
  switch (filter.kind) {
    case 'all':
      return true;
    case 'scan':
      return step.source === 'scan' || step.source === 'pair';
    case 'server':
      return step.source === 'server' || step.source === 'serverManual';
    case 'reconnect':
      return (
        step.source === 'saved' || step.source === 'automatic' || step.source === 'serverManual'
      );
    case 'quic':
      return (
        step.route === 'direct' ||
        step.route === 'relay' ||
        step.source === 'saved' ||
        step.source === 'automatic' ||
        step.source === 'background' ||
        step.source === 'pair' ||
        ((step.source === 'server' || step.source === 'serverManual') &&
          !['directory', 'mirror', 'enroll'].includes(step.stage))
      );
    case 'catalog':
    case 'background':
      return step.source === filter.kind;
    default:
      return step.route === filter.kind;
  }
}

export function timeLabel(at: number) {
  const d = new Date(at);
  return (
    [d.getHours(), d.getMinutes(), d.getSeconds()]
      .map((n) => String(n).padStart(2, '0'))
      .join(':') +
    '.' +
    String(d.getMilliseconds()).padStart(3, '0')
  );
}

export function copyLog(entries: ConnectionEntry[]) {
  return entries
    .map((step) =>
      [
        new Date(step.at).toISOString(),
        step.name,
        step.root,
        step.address,
        step.code == null ? undefined : String(step.code),
        step.attempt == null ? undefined : '#' + step.attempt,
        step.source,
        step.route,
        step.stage,
        step.outcome,
        step.ms + 'ms',
        step.timings?.map(([phase, ms]) => phase + ':' + ms + 'ms').join(' / '),
      ]
        .filter(Boolean)
        .join(' · '),
    )
    .join('\n');
}

export function diagnosticFile(entries: ConnectionEntry[], filter: ConnectionFilter) {
  const { minutes, status, kind } = filter;
  return [
    'Maka Diagnostics',
    'Time: ' +
      (minutes ? minutes + ' min' : 'all') +
      ' | Status: ' +
      status +
      ' | Connection: ' +
      kind +
      ' | Records: ' +
      entries.length,
    '',
    copyLog(entries),
    '',
  ].join('\n');
}
