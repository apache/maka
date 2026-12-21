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

import type { Output } from './host';
import type { MessageKey } from './locale';
import type { RootInfo } from './scopedRoots';
import type { UiTextValues } from './text-value.ts';

export type SessionGroup = Output<'agent', 'sessionGroups'>['groups'][number];

export type SessionGroupBacking = {
  readonly rootId: string;
  readonly groupId: string;
  readonly name: string;
};

export type LogicalSessionGroup = {
  readonly key: string;
  readonly name: string;
  readonly backing: readonly SessionGroupBacking[];
  readonly primary: SessionGroupBacking;
};

export type GroupHostTarget = Pick<RootInfo, 'rootId' | 'name' | 'connected' | 'endpoints'>;

export type MultiHostGroupMutationSummary = {
  readonly updatedRootIds: readonly string[];
  readonly offlineRootNames: readonly string[];
  readonly failed: readonly {
    readonly rootId: string;
    readonly rootName: string;
    readonly reason: unknown;
  }[];
};

export type SessionGroupOps<H> = {
  create(host: H, rawName: string): Promise<SessionGroup>;
  rename(host: H, groupId: string, rawName: string): Promise<SessionGroup>;
  remove(host: H, groupId: string): Promise<void>;
  assign(host: H, sessionId: string, groupId: string | null): Promise<void>;
  uiError(key: MessageKey, values?: UiTextValues): Error;
};

export function normalizeSessionGroupName(name: string): string {
  return name.trim().toLocaleLowerCase();
}

export function hasDuplicateGroupName(
  groups: readonly Pick<SessionGroup, 'id' | 'name'>[],
  rawName: string,
  excludeGroupIds?: string | ReadonlySet<string>,
): boolean {
  const normalized = normalizeSessionGroupName(rawName);
  if (!normalized) return false;
  return groups.some((group) => {
    if (typeof excludeGroupIds === 'string' && group.id === excludeGroupIds) return false;
    if (excludeGroupIds instanceof Set && excludeGroupIds.has(group.id)) return false;
    return normalizeSessionGroupName(group.name) === normalized;
  });
}

/**
 * Picks the deterministic primary group for a normalized name on a single Host.
 * Host responses are ordered by (position, created_at, id), so the first match has the lowest position.
 */
export function pickPrimaryGroupForName(
  groups: readonly SessionGroup[],
  rawName: string,
): SessionGroup | null {
  const normalized = normalizeSessionGroupName(rawName);
  if (!normalized) return null;
  return groups.find((group) => normalizeSessionGroupName(group.name) === normalized) ?? null;
}

export function validateUniqueGroupName(
  groups: readonly Pick<SessionGroup, 'id' | 'name'>[],
  rawName: string,
  uiError: (key: MessageKey, values?: UiTextValues) => Error,
  excludeGroupIds?: string | ReadonlySet<string>,
): string {
  const trimmed = rawName.trim();
  if (!trimmed) throw uiError('Enter a group name.');
  if (hasDuplicateGroupName(groups, trimmed, excludeGroupIds)) {
    throw uiError('A group named {name} already exists.', { name: trimmed });
  }
  return trimmed;
}

function isRootOnlineForGroups(root: GroupHostTarget | undefined): boolean {
  return Boolean(root && root.connected && root.endpoints.includes('agent'));
}

function groupBackingsByRoot(
  backing: readonly SessionGroupBacking[],
): Map<string, SessionGroupBacking[]> {
  const byRoot = new Map<string, SessionGroupBacking[]>();
  for (const entry of backing) {
    const list = byRoot.get(entry.rootId);
    if (list) list.push(entry);
    else byRoot.set(entry.rootId, [entry]);
  }
  return byRoot;
}

export type SessionGroupCreationCache = {
  getOrCreate(
    rootId: string,
    name: string,
    createFn: () => Promise<SessionGroup>,
  ): Promise<{ group: SessionGroup; created: boolean }>;
  invalidateRoot(rootId: string): void;
  clear(): void;
};

export function createSessionGroupCreationCache(
  ttlMs = 30_000,
  now: () => number = Date.now,
): SessionGroupCreationCache {
  const inFlight = new Map<string, Promise<SessionGroup>>();
  const recent = new Map<string, { group: SessionGroup; expiresAt: number }>();
  const cacheKey = (rootId: string, name: string) =>
    `${rootId}\0${normalizeSessionGroupName(name)}`;

  return {
    async getOrCreate(rootId, name, createFn) {
      const key = cacheKey(rootId, name);
      const cached = recent.get(key);
      if (cached) {
        if (cached.expiresAt > now()) {
          return { group: cached.group, created: false };
        }
        recent.delete(key);
      }
      const pending = inFlight.get(key);
      if (pending) {
        const group = await pending;
        return { group, created: false };
      }
      const promise = createFn();
      inFlight.set(key, promise);
      try {
        const group = await promise;
        recent.set(key, { group, expiresAt: now() + ttlMs });
        return { group, created: true };
      } finally {
        if (inFlight.get(key) === promise) inFlight.delete(key);
      }
    },
    invalidateRoot(rootId) {
      const prefix = `${rootId}\0`;
      for (const key of recent.keys()) {
        if (key.startsWith(prefix)) recent.delete(key);
      }
    },
    clear() {
      inFlight.clear();
      recent.clear();
    },
  };
}

export async function executeAssignSessionToLogicalGroup<H>(
  options: {
    targetRootId: string;
    sessionId: string;
    targetGroup: { readonly name: string; readonly backing: readonly SessionGroupBacking[] } | null;
    existingRootGroups: readonly SessionGroup[];
    hostForRoot(rootId: string): Promise<H> | H;
    creationCache?: SessionGroupCreationCache;
  },
  ops: Pick<SessionGroupOps<H>, 'create' | 'assign'>,
): Promise<{ groupId: string | null; created: boolean }> {
  const host = await options.hostForRoot(options.targetRootId);
  if (options.targetGroup === null) {
    await ops.assign(host, options.sessionId, null);
    return { groupId: null, created: false };
  }
  const direct = options.targetGroup.backing.find((entry) => entry.rootId === options.targetRootId);
  const existing = direct
    ? direct.groupId
    : (pickPrimaryGroupForName(options.existingRootGroups, options.targetGroup.name)?.id ?? null);
  if (existing !== null) {
    await ops.assign(host, options.sessionId, existing);
    return { groupId: existing, created: false };
  }
  const { group, created } = options.creationCache
    ? await options.creationCache.getOrCreate(options.targetRootId, options.targetGroup.name, () =>
        ops.create(host, options.targetGroup!.name),
      )
    : { group: await ops.create(host, options.targetGroup.name), created: true };
  await ops.assign(host, options.sessionId, group.id);
  return { groupId: group.id, created };
}

export async function executeRenameLogicalSessionGroup<H>(
  options: {
    group: LogicalSessionGroup;
    rawName: string;
    roots: readonly GroupHostTarget[];
    groupsByRoot: ReadonlyMap<string, readonly SessionGroup[]>;
    hostForRoot(rootId: string): Promise<H> | H;
  },
  ops: Pick<SessionGroupOps<H>, 'rename' | 'uiError'>,
): Promise<MultiHostGroupMutationSummary> {
  const trimmed = options.rawName.trim();
  if (!trimmed) throw ops.uiError('Enter a group name.');

  const rootById = new Map(options.roots.map((root) => [root.rootId, root] as const));
  const onlineEntries: Array<{ rootId: string; backings: SessionGroupBacking[] }> = [];
  const offlineRootNames: string[] = [];

  for (const [rootId, backings] of groupBackingsByRoot(options.group.backing)) {
    const root = rootById.get(rootId);
    if (isRootOnlineForGroups(root)) {
      onlineEntries.push({ rootId, backings });
    } else {
      offlineRootNames.push(root?.name ?? rootId);
    }
  }

  if (onlineEntries.length === 0) {
    throw ops.uiError('This computer is offline.');
  }

  for (const { rootId, backings } of onlineEntries) {
    const existing = options.groupsByRoot.get(rootId) ?? [];
    const excluded = new Set(backings.map((entry) => entry.groupId));
    validateUniqueGroupName(existing, trimmed, ops.uiError, excluded);
  }

  const updatedRootIds: string[] = [];
  const failed: { rootId: string; rootName: string; reason: unknown }[] = [];

  const settled = await Promise.allSettled(
    onlineEntries.map(async ({ rootId, backings }) => {
      const host = await options.hostForRoot(rootId);
      for (const entry of backings) {
        await ops.rename(host, entry.groupId, trimmed);
      }
      return rootId;
    }),
  );

  for (let i = 0; i < settled.length; i += 1) {
    const outcome = settled[i]!;
    const entry = onlineEntries[i]!;
    if (outcome.status === 'fulfilled') {
      updatedRootIds.push(outcome.value);
    } else {
      failed.push({
        rootId: entry.rootId,
        rootName: rootById.get(entry.rootId)?.name ?? entry.rootId,
        reason: outcome.reason,
      });
    }
  }

  if (updatedRootIds.length === 0 && failed.length > 0) {
    throw failed[0]!.reason;
  }

  return { updatedRootIds, offlineRootNames, failed };
}

export async function executeDeleteLogicalSessionGroup<H>(
  options: {
    group: LogicalSessionGroup;
    roots: readonly GroupHostTarget[];
    hostForRoot(rootId: string): Promise<H> | H;
  },
  ops: Pick<SessionGroupOps<H>, 'remove' | 'uiError'>,
): Promise<MultiHostGroupMutationSummary> {
  const rootById = new Map(options.roots.map((root) => [root.rootId, root] as const));
  const onlineEntries: Array<{ rootId: string; backings: SessionGroupBacking[] }> = [];
  const offlineRootNames: string[] = [];

  for (const [rootId, backings] of groupBackingsByRoot(options.group.backing)) {
    const root = rootById.get(rootId);
    if (isRootOnlineForGroups(root)) {
      onlineEntries.push({ rootId, backings });
    } else {
      offlineRootNames.push(root?.name ?? rootId);
    }
  }

  if (onlineEntries.length === 0) {
    throw ops.uiError('This computer is offline.');
  }

  const updatedRootIds: string[] = [];
  const failed: { rootId: string; rootName: string; reason: unknown }[] = [];

  const settled = await Promise.allSettled(
    onlineEntries.map(async ({ rootId, backings }) => {
      const host = await options.hostForRoot(rootId);
      for (const entry of backings) {
        await ops.remove(host, entry.groupId);
      }
      return rootId;
    }),
  );

  for (let i = 0; i < settled.length; i += 1) {
    const outcome = settled[i]!;
    const entry = onlineEntries[i]!;
    if (outcome.status === 'fulfilled') {
      updatedRootIds.push(outcome.value);
    } else {
      failed.push({
        rootId: entry.rootId,
        rootName: rootById.get(entry.rootId)?.name ?? entry.rootId,
        reason: outcome.reason,
      });
    }
  }

  if (updatedRootIds.length === 0 && failed.length > 0) {
    throw failed[0]!.reason;
  }

  return { updatedRootIds, offlineRootNames, failed };
}

/**
 * Resolves which Host rootId should own a newly created group from the '+' button.
 * - Single-computer filter: target that exact computer.
 * - All-computers mode: prefer local computer on desktop; on web prefer active online computer, then any online computer.
 */
export function resolveCreateGroupTargetRoot(options: {
  computerFilter: string | null;
  localRootId: string | null;
  activeRootId: string | null;
  roots: readonly GroupHostTarget[];
}): string | null {
  if (options.computerFilter !== null) return options.computerFilter;
  if (options.localRootId !== null) return options.localRootId;
  const activeRoot = options.activeRootId
    ? options.roots.find((root) => root.rootId === options.activeRootId)
    : undefined;
  if (isRootOnlineForGroups(activeRoot)) return activeRoot!.rootId;
  return options.roots.find((root) => isRootOnlineForGroups(root))?.rootId ?? null;
}
