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
import { catalogInput, readCatalog } from './sessionCatalog';

type Snapshot = { running: number; waiting: number; observedAt: number; revision: string };
type Host = {
  rootId: string;
  generation: number;
  sequence: number;
  snapshot?: Snapshot;
  stop?: HostWatch;
};

const hosts = new Map<string, Host>();
let started = false;
let watchId = 0;
let saved: Map<string, boolean> | undefined;
let send = Promise.resolve();
let lastPublished: string | undefined;

function submit(input: LiveActivityInput) {
  send = send
    .then(() => liveActivity(input))
    .catch((cause) => {
      console.warn('Could not update Live Activity', cause);
    });
}

function publish() {
  const connected = connectedHosts().filter(({ connection }) => hasAgentEndpoint(connection));
  if (!connected.length) return;
  const snapshots = connected.map(({ host, connection }) => {
    const entry = hosts.get(host.rootId);
    return entry?.generation === connection.generation ? entry.snapshot : undefined;
  });
  if (snapshots.some((snapshot) => !snapshot)) return;
  const complete = snapshots as Snapshot[];
  const directory = hostSnapshot()?.server;
  const partial =
    (directory != null && directory.sync !== 'ready') ||
    [...(saved?.keys() ?? [])].some(
      (rootId) => !connected.some(({ host }) => host.rootId === rootId),
    );
  const running = complete.reduce((sum, item) => sum + item.running, 0);
  const waiting = complete.reduce((sum, item) => sum + item.waiting, 0);
  const observedAt = Math.min(...complete.map((item) => item.observedAt));
  if (partial && running + waiting === 0) return;
  if (Date.now() / 1000 - observedAt >= 300) return;
  const key = `${running}:${waiting}:${observedAt}:${partial}`;
  if (lastPublished === key) return;
  lastPublished = key;
  submit({ kind: 'update', running, waiting, observedAt, partial });
}

function receive(host: Host, page: AgentSessionPage) {
  if (hosts.get(host.rootId) !== host) return;
  if (host.snapshot?.revision === page.revision) return;
  const sequence = ++host.sequence;
  host.snapshot = undefined;
  const current = () => hosts.get(host.rootId) === host && host.sequence === sequence;
  void readCatalog(host.rootId, 'active', current, { kind: 'head', page }).then(
    (catalog) => {
      if (!catalog || !current() || catalog.after !== null) return;
      let running = 0;
      let waiting = 0;
      for (const session of catalog.sessions) {
        if (session.incognito || session.archived) continue;
        if (session.activity === 'waiting') waiting++;
        else if (session.activity === 'working') running++;
      }
      host.snapshot = {
        running,
        waiting,
        observedAt: Date.now() / 1000,
        revision: catalog.revision,
      };
      publish();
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
    for (const host of hosts.values()) host.stop?.setAvailable(available);
  });
  effect(() => {
    if (!liveActivityAvailable() || !isBootstrapped()) return;
    const all = savedHosts();
    const connected = connectedHosts().filter(({ connection }) => hasAgentEndpoint(connection));
    const directory = hostSnapshot()?.server;
    const authoritativeDirectory = directory == null || directory.sync === 'ready';
    const nextSaved = new Map(
      all.map((host) => [host.rootId, !!(host.mirrored || host.ephemeral)]),
    );
    const removed =
      saved &&
      [...saved].some(
        ([rootId, mirrored]) => !nextSaved.has(rootId) && (!mirrored || authoritativeDirectory),
      );
    if (saved && !authoritativeDirectory) {
      for (const [rootId, mirrored] of saved) {
        if (mirrored && !nextSaved.has(rootId)) nextSaved.set(rootId, mirrored);
      }
    }
    saved = nextSaved;
    const revoked =
      directory?.sync === 'accessDenied' ||
      all.some(({ rootId }) => {
        const state = hostConnectionState(rootId);
        return (
          state.status === 'error' &&
          ['accessDenied', 'serverRevoked', 'serverNotAuthorized', 'localAccessBlocked'].includes(
            state.serverConnectFailure ?? '',
          )
        );
      });
    if (removed || revoked || (all.length === 0 && authoritativeDirectory)) {
      lastPublished = undefined;
      submit({ kind: 'clear' });
    }
    const generations = new Map(
      connected.map(({ host, connection }) => [host.rootId, connection.generation]),
    );
    for (const [rootId, host] of hosts) {
      if (generations.get(rootId) === host.generation && !removed && !revoked) continue;
      hosts.delete(rootId);
      host.stop?.();
    }
    if (revoked) return;
    for (const {
      host: { rootId },
      connection: { generation },
    } of connected) {
      if (hosts.has(rootId)) continue;
      const entry: Host = { rootId, generation, sequence: 0 };
      hosts.set(rootId, entry);
      entry.stop = untracked(() =>
        watchHost<AgentSessionPage>(
          rootId,
          generation,
          'live-activity:' + rootId + ':' + ++watchId,
          'catalog',
          catalogInput('active'),
          (page) => receive(entry, page),
          (cause) => {
            if (hosts.get(rootId) !== entry) return;
            entry.sequence++;
            entry.snapshot = undefined;
            console.warn('Live Activity catalog subscription failed', cause);
          },
        ),
      );
    }
    untracked(publish);
  });
}
