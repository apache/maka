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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';

type RoomMember = Partial<Pick<AgentSession, 'homeRoom' | 'pinned'>>;

export function hiddenInConversations(
  session: { id: string } & RoomMember & ChatLineage,
  nativeWorkers?: ReadonlySet<string>,
  baka?: string | null,
): boolean {
  return (
    (!session.pinned && session.homeRoom != null) ||
    hiddenBakaWorker(session, baka, nativeWorkers?.has(session.id))
  );
}

/**
 * Resolve the nearest ancestor of `id` that is present in `visible`. Uses the
 * backend's explicit `ancestorIds` chain when present (covering unpinned intermediate
 * ancestors), falling back to walking `parents` for partial/local fixtures.
 */
export function visibleAncestor(
  id: string,
  visible: ReadonlySet<string>,
  parents: ReadonlyMap<string, string | null>,
  ancestorIds?: readonly string[],
): string | null {
  if (ancestorIds?.length) {
    return ancestorIds.find((ancestor) => visible.has(ancestor)) ?? null;
  }
  const seen = new Set<string>([id]);
  let at = parents.get(id) ?? null;
  while (at !== null) {
    if (visible.has(at)) return at;
    if (seen.has(at)) return null;
    seen.add(at);
    at = parents.get(at) ?? null;
  }
  return null;
}

/** Whether `id` descends from `ancestor`, preferring explicit `ancestorIds` when present. */
export function descendsFrom(
  id: string,
  ancestor: string | null,
  parents: ReadonlyMap<string, string | null>,
  ancestorIds?: readonly string[],
): boolean {
  if (ancestor === null) return false;
  if (ancestorIds?.length) return ancestorIds.includes(ancestor);
  const seen = new Set<string>([id]);
  let at = parents.get(id) ?? null;
  while (at !== null) {
    if (at === ancestor) return true;
    if (seen.has(at)) return false;
    seen.add(at);
    at = parents.get(at) ?? null;
  }
  return false;
}

export type ChatLineage = {
  parentSessionId?: string | null;
  ancestorIds?: readonly string[];
  bakaChat?: boolean | null;
};

export function hiddenBakaWorker(
  session: ChatLineage,
  baka: string | null | undefined,
  native = false,
): boolean {
  if (native) return true;
  if (session.bakaChat != null) return !session.bakaChat;
  return Boolean(baka && (session.parentSessionId === baka || session.ancestorIds?.includes(baka)));
}

export function workspaceSessions<T extends ChatLineage & RoomMember & { id: string }>(
  sessions: readonly T[],
  baka: string | null,
  filter: 'all' | 'archived' | 'needs_you',
  desktop: boolean,
  nativeWorkers?: ReadonlySet<string>,
): T[] {
  const hidden = desktop ? nativeWorkers : undefined;
  return sessions.filter(
    (session) =>
      session.id !== baka &&
      (filter !== 'all' || !hiddenInConversations(session, hidden, desktop ? baka : null)),
  );
}
