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

import { Buffer } from 'buffer';
import type { BakaWorkSessionMatch } from './bakaWorkItems';
import type { HostStateSnapshot, IslandTask, LiveActivityInput } from '../bridge';
import { isHiddenWorker, catalogInput, type CatalogWindow } from './sessionCatalogCore.ts';

type Snapshot = {
  running: number;
  waiting: number;
  observedAt: number;
  publicSessions: Map<string, boolean>;
};
export type ActivityHost = {
  rootId: string;
  generation: number;
  sequence: number;
  retryDelay: number;
  snapshot?: Snapshot | 'failed';
};
type Connected = { rootId: string; generation: number };
type Portrait = number | number[];
export type ActivityAvatar = ((Connected & { kind: 'preset' | 'custom' }) | { kind: 'device' }) & {
  thumbnail(state: 'working' | 'waiting'): Portrait | undefined;
};
type Saved = { rootId: string; mirrored?: boolean; ephemeral?: boolean };
type Directory = NonNullable<HostStateSnapshot['server']>['sync'] | undefined;
type Environment = {
  saved: readonly Saved[];
  connected: readonly Connected[];
  directory: Directory;
  revoked: boolean;
};
type Request = { host: ActivityHost; sequence: number };

type Lookup = (rootId: string, sessionId: string) => BakaWorkSessionMatch | undefined;

function label(value: string, limit: number) {
  const text = value.trim();
  if (
    !text ||
    !/^[\p{L}\p{M}\p{N}\p{Extended_Pictographic}\p{Emoji_Modifier}\u200d ._()（）·，、：:+#-]+$/u.test(
      text,
    ) ||
    /(?:^| )--|^(?:git|sh|bash|zsh|npm|npx|pnpm|yarn|bun|cargo|node|python\d*|sudo|curl|cd|rm|ls|make|docker|ssh|kubectl|gh|xcrun|xcodebuild)\s/i.test(
      text,
    )
  )
    return;
  if (Buffer.byteLength(text) <= limit) return text;
  let prefix = '';
  for (const c of text) {
    if (Buffer.byteLength(prefix + c) > limit - 3) break;
    prefix += c;
  }
  return prefix + '…';
}

function islandTasks(
  hosts: Map<string, ActivityHost>,
  connected: readonly (Connected & { hostName?: string })[],
  lookup: Lookup,
) {
  const live = new Map<string, Map<string, boolean>>();
  for (const { rootId } of connected) {
    const snapshot = hosts.get(rootId)?.snapshot;
    if (!snapshot || snapshot === 'failed') return;
    live.set(rootId, snapshot.publicSessions);
  }
  const seen = new Set<string>();
  const result: { key: string; updated: number; task: IslandTask }[] = [];
  for (const waiting of [true, false]) {
    for (const { rootId, hostName } of connected) {
      if (!hostName) continue;
      for (const [id, pending] of live.get(rootId)!) {
        if (pending !== waiting) continue;
        const match = lookup(rootId, id);
        if (!match || !isHiddenWorker(match) || !live.has(match.managerRootId)) continue;
        const { item, member } = match;
        if (
          item.bucket === 'done' ||
          (waiting ? !member.waiting : !member.working || member.waiting)
        )
          continue;
        const key = JSON.stringify([match.managerRootId, item.id]);
        if (seen.has(key)) continue;
        seen.add(key);
        if (
          item.members.some((m) => m.archived || m.adopted || !live.get(m.rootId)?.has(m.sessionId))
        )
          continue;
        const title = label(item.title, 48);
        const computer = label(hostName, 28);
        if (!title || !computer) continue;
        result.push({
          key,
          updated: item.updatedAt,
          task: { title, computer, waiting: waiting || item.bucket === 'needs_you' },
        });
        result.sort(
          (a, b) =>
            Number(b.task.waiting) - Number(a.task.waiting) ||
            b.updated - a.updated ||
            a.key.localeCompare(b.key),
        );
        if (result.length > 2) result.pop();
      }
    }
  }
  return result.length ? result.map((row) => row.task) : undefined;
}

export function liveActivityModel() {
  const hosts = new Map<string, ActivityHost>();
  const waitingObservedAt = new Map<string, number>();
  let saved: Map<string, boolean> | undefined;
  let selected: Connected[] = [];
  let lastPublished: { key: string; portrait?: Portrait; sensitive?: boolean } | undefined;

  function current({ host, sequence }: Request) {
    return hosts.get(host.rootId) === host && host.sequence === sequence;
  }

  return {
    current,
    owner: () => (selected.length === 1 ? selected[0] : undefined),
    selected: () => selected,
    reconcile(environment: Environment | undefined) {
      if (!environment) {
        lastPublished = undefined;
        return;
      }
      const { connected, directory, revoked } = environment;
      const authoritative = directory == null || directory === 'ready';
      const nextSaved = new Map(
        environment.saved.map((host) => [host.rootId, !!(host.mirrored || host.ephemeral)]),
      );
      const removed =
        !!saved &&
        [...saved].some(
          ([rootId, mirrored]) => !nextSaved.has(rootId) && (!mirrored || authoritative),
        );
      if (saved && !authoritative) {
        for (const [rootId, mirrored] of saved) {
          if (mirrored && !nextSaved.has(rootId)) nextSaved.set(rootId, mirrored);
        }
      }
      saved = nextSaved;
      for (const rootId of waitingObservedAt.keys()) {
        if (revoked || !saved.has(rootId)) waitingObservedAt.delete(rootId);
      }
      const clear =
        removed ||
        revoked ||
        (hosts.size > 0 && !connected.length) ||
        (environment.saved.length === 0 && authoritative);
      if (clear) {
        lastPublished = undefined;

        selected = [];
      }
      const generations = new Map(connected.map(({ rootId, generation }) => [rootId, generation]));
      const stop: ActivityHost[] = [];
      for (const [rootId, host] of hosts) {
        if (generations.get(rootId) === host.generation && !removed && !revoked) continue;
        hosts.delete(rootId);
        stop.push(host);
      }
      const start: { host: ActivityHost; input: ReturnType<typeof catalogInput> }[] = [];
      if (!revoked)
        for (const { rootId, generation } of connected) {
          if (hosts.has(rootId)) continue;
          const host: ActivityHost = { rootId, generation, sequence: 0, retryDelay: 1000 };
          hosts.set(rootId, host);
          start.push({ host, input: catalogInput('active') });
        }
      return { clear, stop, start, revoked };
    },
    receive(host: ActivityHost): Request | undefined {
      if (hosts.get(host.rootId) !== host) return;
      return { host, sequence: ++host.sequence };
    },
    fail(host: ActivityHost, source: 'watch' | 'catalog') {
      if (hosts.get(host.rootId) !== host) return;
      const delay = host.retryDelay;
      host.retryDelay = Math.min(60_000, delay * 2);
      host.sequence++;
      host.snapshot = 'failed';
      return { action: source === 'watch' ? 'retry' : 'read', delay } as const;
    },
    complete(request: Request, catalog: CatalogWindow | undefined, observedAt: number) {
      if (!catalog || !current(request) || catalog.after !== null) return false;
      const { host } = request;
      let running = 0;
      let waiting = 0;
      const publicSessions = new Map<string, boolean>();
      for (const session of catalog.sessions) {
        if (session.incognito || session.archived) continue;
        if (
          session.incognito === false &&
          (session.activity === 'working' || session.activity === 'waiting')
        )
          publicSessions.set(session.id, session.activity === 'waiting');
        if (session.activity === 'waiting') waiting++;
        else if (session.activity === 'working') running++;
      }
      host.retryDelay = 1000;
      host.snapshot = { running, waiting, observedAt, publicSessions };
      if (!waiting) waitingObservedAt.delete(host.rootId);
      return true;
    },
    publish(
      connected: readonly (Connected & { pendingReady: boolean; hostName?: string })[],
      directory: Directory,
      now: number,
      avatar?: ActivityAvatar,
      publicDefault?: ActivityAvatar['thumbnail'],
      groupPreset?: (host: Connected) => number,
      lookup?: Lookup,
    ): LiveActivityInput | undefined {
      selected = [];
      if (!connected.length) return;
      let contributors = 0;
      let trustedWork = false;
      const pending: Connected[] = [];
      const working: Connected[] = [];
      const seen = new Set<string>();
      const missing = new Set(saved?.keys());
      let initializing = false;
      let running = 0;
      let waiting = 0;
      let oldestActive = Infinity;
      let latest = -Infinity;
      const directoryReady = directory == null || directory === 'ready';
      let partial = !directoryReady;
      for (const { rootId, generation, pendingReady } of connected) {
        if (seen.has(rootId)) continue;
        seen.add(rootId);
        const entry = hosts.get(rootId);
        const snapshot = entry?.generation === generation ? entry.snapshot : 'failed';
        if (!snapshot || snapshot === 'failed' || now - snapshot.observedAt >= 300) {
          initializing ||= snapshot === undefined;
          partial = true;
          continue;
        }
        if (!pendingReady && snapshot.waiting) {
          partial = true;
        } else if (!missing.delete(rootId)) {
          partial = true;
        } else if (snapshot.running || snapshot.waiting) {
          trustedWork ||=
            directoryReady || (directory !== 'accessDenied' && saved?.get(rootId) === false);
        }
        running += snapshot.running;
        if (pendingReady && snapshot.waiting) {
          waiting += snapshot.waiting;
          waitingObservedAt.set(rootId, snapshot.observedAt);
        }
        latest = Math.max(latest, snapshot.observedAt);
        if (snapshot.running || (pendingReady && snapshot.waiting)) {
          contributors++;
          const bucket = snapshot.waiting ? pending : working;
          if (bucket.length < 3) bucket.push({ rootId, generation });
          oldestActive = Math.min(oldestActive, snapshot.observedAt);
        }
      }
      if (initializing && !running && !waiting && lastPublished) {
        if (!lastPublished.portrait && !lastPublished.sensitive) return;
        lastPublished = { key: 'hidden' };
        return { kind: 'hidePortrait' };
      }
      if (!Number.isFinite(latest)) {
        if (lastPublished) {
          lastPublished = undefined;
          return { kind: 'clear' };
        }
        return;
      }
      partial ||= missing.size > 0;
      let historical = -Infinity;
      for (const rootId of missing) {
        const observed = waitingObservedAt.get(rootId);
        if (observed === undefined) continue;
        if (now - observed >= 300) waitingObservedAt.delete(rootId);
        else historical = Math.max(historical, observed);
      }
      const active = running > 0 || waiting > 0;
      const offlineWaiting = !active && Number.isFinite(historical);
      const observedAt = active ? oldestActive : offlineWaiting ? historical : latest;
      if (!partial) selected = pending.concat(working).slice(0, 3);
      const owner = selected.length === 1 ? selected[0] : undefined;
      const device = avatar?.kind === 'device';
      const hostGroup =
        !device && groupPreset && selected.length > 1
          ? { count: contributors, waiting: pending.length, presets: selected.map(groupPreset) }
          : undefined;
      const eligible =
        device ||
        (owner &&
          avatar &&
          owner.rootId === avatar.rootId &&
          owner.generation === avatar.generation &&
          (connected.length === 1 || avatar.kind === 'preset'));
      const thumbnail = eligible ? avatar?.thumbnail : publicDefault;
      const portrait =
        !hostGroup && trustedWork && (device || !partial)
          ? thumbnail?.(waiting ? 'waiting' : 'working')
          : undefined;
      const source = portrait === undefined ? undefined : device ? 'device' : 'automatic';
      const tasks =
        lookup && active && !partial && connected.every((h) => h.pendingReady)
          ? islandTasks(hosts, connected, lookup)
          : undefined;
      const key = `${JSON.stringify(tasks)}:${JSON.stringify(hostGroup)}:${running}:${waiting}:${observedAt}:${partial}:${offlineWaiting}:${source}`;
      if (lastPublished?.key === key && lastPublished.portrait === portrait) return;
      lastPublished = { key, portrait, sensitive: !!hostGroup || !!tasks };
      return {
        kind: 'update',
        running,
        waiting,
        observedAt,
        partial,
        offlineWaiting,
        ...(hostGroup && { hostGroup }),
        ...(tasks && { tasks }),
        ...(source && { avatarSource: source }),
        ...(typeof portrait === 'number'
          ? { avatarPreset: portrait }
          : portrait && { avatarPng: portrait }),
      };
    },
  };
}
