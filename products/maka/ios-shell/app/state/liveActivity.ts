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

import { effect, untracked } from 'nsh';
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
import { readCatalog } from './sessionCatalog';
import { liveActivityModel, type ActivityHost } from './liveActivityModel';

const model = liveActivityModel();
const watches = new Map<ActivityHost, HostWatch>();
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
  return connectedHosts()
    .filter(({ connection }) => hasAgentEndpoint(connection))
    .map(({ host, connection }) => ({ rootId: host.rootId, generation: connection.generation }));
}

function publish() {
  const output = model.publish(connected(), hostSnapshot()?.server?.sync, Date.now() / 1000);
  if (output) submit(output);
}

function receive(host: ActivityHost, page: AgentSessionPage) {
  const request = model.receive(host, page.revision);
  if (!request) return;
  const current = () => model.current(request);
  void readCatalog(host.rootId, 'active', current, { kind: 'head', page }).then(
    (catalog) => {
      if (model.complete(request, catalog, Date.now() / 1000)) publish();
    },
    (cause) => {
      if (current()) console.warn('Could not read active conversations for Live Activity', cause);
    },
  );
}

export function startLiveActivityStore() {
  if (started) return;
  started = true;
  onWatchAvailability((available) => {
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
      watches.get(host)?.();
      watches.delete(host);
    }
    if (plan.revoked) return;
    for (const { host, input } of plan.start) {
      const watch = untracked(() =>
        watchHost<AgentSessionPage>(
          host.rootId,
          host.generation,
          'live-activity:' + host.rootId + ':' + ++watchId,
          'catalog',
          input,
          (page) => receive(host, page),
          (cause) => {
            if (model.fail(host)) console.warn('Live Activity catalog subscription failed', cause);
          },
        ),
      );
      watches.set(host, watch);
    }
    untracked(publish);
  });
}
