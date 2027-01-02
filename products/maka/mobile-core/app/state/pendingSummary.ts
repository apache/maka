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

import type { HostStateSnapshot, SavedHostItem } from '../bridge';

export type PendingHost =
  | { kind: 'unknown' }
  | { kind: 'failed' | 'refreshing'; cached: number }
  | { kind: 'ready'; count: number };

export function summarizePending(hosts: readonly PendingHost[], directoryReady: boolean) {
  let count = 0;
  let cached = 0;
  let ready = 0;
  let failed = false;
  for (const host of hosts) {
    if (host.kind === 'ready') {
      count += host.count;
      ready++;
    } else if (host.kind !== 'unknown') {
      cached += host.cached;
      failed ||= host.kind === 'failed';
    }
  }
  if (directoryReady && ready === hosts.length) return { kind: 'ready', count } as const;
  const unsynced = hosts.length - ready;
  if (failed) return { kind: 'failed', count, cached, ready, unsynced } as const;
  if (ready) return { kind: 'partial', count, cached, ready, unsynced } as const;
  return { kind: 'unknown', count, cached, ready, unsynced } as const;
}

type PendingSource = Pick<SavedHostItem, 'rootId' | 'paired' | 'mirrored'>;

export function pendingDirectoryNotice(
  sync: NonNullable<HostStateSnapshot['server']>['sync'] | undefined,
  hosts: readonly PendingSource[],
  unsynced: readonly PendingSource[],
) {
  if (sync !== 'unavailable' && sync !== 'accessDenied') return;
  if (hosts.length === unsynced.length) return 'blocking';
  if (sync === 'accessDenied' || unsynced.some((host) => host.mirrored && !host.paired))
    return 'source';
  const missing = new Set(unsynced.map((host) => host.rootId));
  if (!hosts.some((host) => (host.paired || !host.mirrored) && !missing.has(host.rootId)))
    return 'source';
}

export function pendingBadgeText(
  summary: ReturnType<typeof summarizePending>,
  format: (value: number) => string,
) {
  if (summary.count > 99) return format(99) + '+';
  if (summary.count) return format(summary.count) + (summary.kind === 'ready' ? '' : '+');
}

export function pendingRows<T extends { rootId: string }>(
  items: T[],
  unsynced: readonly { rootId: string }[],
) {
  const cached: T[] = [];
  if (!unsynced.length || !items.length) return { live: items, cached };
  const unavailable = new Set(unsynced.map(({ rootId }) => rootId));
  const live: T[] = [];
  for (const item of items) {
    if (unavailable.has(item.rootId)) cached.push(item);
    else live.push(item);
  }
  return { live, cached };
}
