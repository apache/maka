/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import { effect, network, untracked } from 'nsh';
import {
  hasAgentEndpoint,
  hostSnapshot,
  liveActivity,
  liveActivityAvailable,
  onWatchAvailability,
  watchHost,
  type AgentSessionPage,
  type HostWatch,
  type LiveActivityInput,
} from '../bridge';
import { connectedHosts, hostConnectionState, isBootstrapped, savedHosts } from './hostPool';
import { pendingForHost } from './inbox';
import { readCatalog } from './sessionCatalog';
import { liveActivityModel, type ActivityHost } from './liveActivityModel';

const model = liveActivityModel();
const watches = new Map<ActivityHost, ReturnType<typeof subscribe>>();
let available = false;
let started = false;
let watchId = 0;
let send = Promise.resolve();

function submit(input: LiveActivityInput) {
  send = send
    .then(() => liveActivity(input))
    .catch((cause) => {
      console.warn('Could not update Live Activity', cause);
    });
}

function connected() {
  if (!network().online) return [];
  return connectedHosts()
    .filter(({ connection }) => hasAgentEndpoint(connection))
    .map(({ host, connection }) => ({
      rootId: host.rootId,
      generation: connection.generation,
      pendingReady: pendingForHost(host.rootId).kind === 'ready',
    }));
}

function publish(sources = connected()) {
  const output = model.publish(sources, hostSnapshot()?.server?.sync, Date.now() / 1000);
  if (output) submit(output);
}

function subscribe(host: ActivityHost, input: Record<string, unknown>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let action: 'retry' | 'read' = 'read';
  function schedule(delay: number) {
    clearTimeout(timer);
    if (available) timer = setTimeout(refresh, delay);
  }
  function refresh() {
    clearTimeout(timer);
    if (action === 'retry') watch.retry();
    else receive();
  }
  function fail(cause: unknown, source: 'watch' | 'catalog') {
    const plan = model.fail(host, source);
    if (!plan) return;
    action = plan.action;
    console.warn('Live Activity catalog failed', cause);
    publish();
    schedule(plan.delay);
  }
  function receive(page?: AgentSessionPage) {
    const request = model.receive(host);
    if (!request) return;
    action = 'read';
    clearTimeout(timer);
    const current = () => model.current(request);
    const observedAt = Date.now() / 1000;
    void readCatalog(host.rootId, 'active', current, { kind: 'head', page }).then(
      (catalog) => {
        if (!model.complete(request, catalog, observedAt)) return;
        publish();
        schedule(Math.max(1000, observedAt * 1000 + 180_000 - Date.now()));
      },
      (cause) => {
        if (current()) fail(cause, 'catalog');
      },
    );
  }
  const watch: HostWatch = watchHost<AgentSessionPage>(
    host.rootId,
    host.generation,
    'live-activity:' + host.rootId + ':' + ++watchId,
    'catalog',
    input,
    receive,
    (cause) => fail(cause, 'watch'),
  );
  return {
    stop() {
      clearTimeout(timer);
      watch();
    },
    setAvailable(active: boolean) {
      watch.setAvailable(active);
      if (active) refresh();
      else clearTimeout(timer);
    },
  };
}

export function startLiveActivityStore() {
  if (started) return;
  started = true;
  onWatchAvailability((active) => {
    available = active;
    for (const watch of watches.values()) watch.setAvailable(available);
  });
  effect(() => {
    const enabled = liveActivityAvailable() && isBootstrapped();
    const all = enabled ? savedHosts() : undefined;
    const active = enabled ? connected() : undefined;
    const directory = enabled ? hostSnapshot()?.server : undefined;
    const revoked =
      !!all &&
      (directory?.sync === 'accessDenied' ||
        all.some(({ rootId }) => {
          const state = hostConnectionState(rootId);
          return (
            state.status === 'error' &&
            ['accessDenied', 'serverRevoked', 'serverNotAuthorized', 'localAccessBlocked'].includes(
              state.serverConnectFailure ?? '',
            )
          );
        }));
    const plan = model.reconcile(
      all && active
        ? { saved: all, connected: active, directory: directory?.sync, revoked }
        : undefined,
    );
    if (!plan) return;
    if (plan.clear) submit({ kind: 'clear' });
    for (const host of plan.stop) {
      watches.get(host)?.stop();
      watches.delete(host);
    }
    if (plan.revoked) return;
    for (const { host, input } of plan.start) {
      watches.set(
        host,
        untracked(() => subscribe(host, input)),
      );
    }
    publish(active);
  });
}
