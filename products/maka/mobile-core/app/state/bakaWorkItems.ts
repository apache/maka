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

import { sessionInvocation } from '../../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';
import type {
  AgentSession,
  AgentWorkBucket,
  AgentWorkItem,
  AgentWorkMember,
  AgentWorkMode,
  ServiceMethods,
} from '../bridge';

export type BakaWorkItemsSnapshot = ServiceMethods['agent']['bakaWorkItems']['output'];
export type BakaWorkChangeInput = ServiceMethods['agent']['changeBakaWorkItem']['input'];

export const BAKA_WORK_BUCKETS = [
  'needs_you',
  'in_progress',
  'to_review',
  'accepted',
] as const satisfies readonly AgentWorkBucket[];

export interface BakaWorkBucketGroup {
  readonly bucket: AgentWorkBucket;
  readonly items: readonly AgentWorkItem[];
}

export interface BakaWorkGroups {
  readonly buckets: readonly BakaWorkBucketGroup[];
  readonly needsYou: number;
  readonly inProgress: number;
  readonly toReview: number;
  readonly accepted: number;
  readonly activeCount: number;
  readonly total: number;
  readonly leadItem?: AgentWorkItem;
}

export interface BakaWorkItemAvailability {
  readonly hasActiveMember: boolean;
  readonly canHandOff: boolean;
  readonly hasWorkingMember: boolean;
}

export interface BakaWorkSessionMatch {
  readonly managerRootId: string;
  readonly item: AgentWorkItem;
  readonly member: AgentWorkMember;
  readonly availability: BakaWorkItemAvailability;
}

export interface BakaWorkMemberTarget {
  readonly rootId: string;
  readonly sessionId: string;
}

export type BakaWorkAction =
  | { readonly kind: 'set_mode'; readonly id: string; readonly mode: AgentWorkMode }
  | { readonly kind: 'mute_needs_you'; readonly id: string; readonly muted: boolean }
  | { readonly kind: 'accept'; readonly id: string; readonly disabled: boolean }
  | { readonly kind: 'detach_item'; readonly id: string }
  | { readonly kind: 'detach'; readonly rootId: string; readonly sessionId: string };

const compareIds = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

export function workMemberKey(rootId: string, sessionId: string): string {
  return `${rootId}\0${sessionId}`;
}

export function workMemberMenuId(rootId: string, sessionId: string): string {
  return `work-member:${encodeURIComponent(rootId)}:${encodeURIComponent(sessionId)}`;
}

function memberPriority(member: Pick<AgentWorkMember, 'waiting' | 'failed' | 'working'>): number {
  if (member.waiting || member.failed) return 0;
  if (member.working) return 1;
  return 2;
}

export function sortWorkMembers<
  T extends Pick<
    AgentWorkMember,
    'rootId' | 'sessionId' | 'waiting' | 'failed' | 'working' | 'updatedAt'
  >,
>(members: readonly T[]): T[] {
  return [...members].sort(
    (a, b) =>
      memberPriority(a) - memberPriority(b) ||
      b.updatedAt - a.updatedAt ||
      compareIds(a.rootId, b.rootId) ||
      compareIds(a.sessionId, b.sessionId),
  );
}

export function pickPrimaryWorkMember<
  T extends Pick<
    AgentWorkMember,
    'rootId' | 'sessionId' | 'waiting' | 'failed' | 'working' | 'updatedAt'
  >,
>(item: { readonly members: readonly T[] }, isAvailable?: (member: T) => boolean): T | undefined {
  const sorted = sortWorkMembers(item.members);
  return isAvailable ? sorted.find(isAvailable) : sorted[0];
}

export function groupBakaWorkItems(items: readonly AgentWorkItem[]): BakaWorkGroups {
  const byBucket: Record<AgentWorkBucket, AgentWorkItem[]> = {
    needs_you: [],
    in_progress: [],
    to_review: [],
    accepted: [],
  };
  for (const item of items) {
    byBucket[item.bucket].push(item);
  }
  const buckets: BakaWorkBucketGroup[] = [];
  for (const bucket of BAKA_WORK_BUCKETS) {
    const list = byBucket[bucket];
    if (!list.length) continue;
    list.sort((a, b) => b.updatedAt - a.updatedAt || compareIds(a.id, b.id));
    buckets.push({ bucket, items: list });
  }
  const needsYou = byBucket.needs_you.length;
  const inProgress = byBucket.in_progress.length;
  const toReview = byBucket.to_review.length;
  const accepted = byBucket.accepted.length;
  return {
    buckets,
    needsYou,
    inProgress,
    toReview,
    accepted,
    activeCount: needsYou + inProgress + toReview,
    total: items.length,
    leadItem: byBucket.needs_you[0] ?? byBucket.in_progress[0] ?? byBucket.to_review[0],
  };
}

export function computeWorkItemAvailability(
  item: {
    readonly members: readonly Pick<AgentWorkMember, 'rootId' | 'archived' | 'working'>[];
  },
  isOnline?: (rootId: string) => boolean,
): BakaWorkItemAvailability {
  let hasActiveMember = false;
  let allActiveOnline = true;
  let hasWorkingMember = false;
  for (const member of item.members) {
    if (member.working) hasWorkingMember = true;
    if (member.archived) continue;
    hasActiveMember = true;
    if (isOnline && !isOnline(member.rootId)) allActiveOnline = false;
  }
  return {
    hasActiveMember,
    canHandOff: hasActiveMember && allActiveOnline,
    hasWorkingMember,
  };
}

export function indexManagedWorkItems(
  snapshots: readonly {
    readonly managerRootId: string;
    readonly items: readonly AgentWorkItem[];
  }[],
  isOnline?: (rootId: string) => boolean,
): ReadonlyMap<string, BakaWorkSessionMatch> {
  const index = new Map<string, BakaWorkSessionMatch>();
  for (const entry of snapshots) {
    for (const item of entry.items) {
      const availability = computeWorkItemAvailability(item, isOnline);
      for (const member of item.members) {
        const key = workMemberKey(member.rootId, member.sessionId);
        const existing = index.get(key);
        if (existing && existing.managerRootId === member.rootId) continue;
        if (!existing || entry.managerRootId === member.rootId) {
          index.set(key, { managerRootId: entry.managerRootId, item, member, availability });
        }
      }
    }
  }
  return index;
}

export function hasActiveWorkMember(item: {
  readonly members: readonly Pick<AgentWorkMember, 'archived'>[];
}): boolean {
  return item.members.some((member) => !member.archived);
}

export function showManualBadge(
  item: Pick<AgentWorkItem, 'mode'> & {
    readonly members: readonly Pick<AgentWorkMember, 'archived'>[];
  },
  hasActiveMember?: boolean,
): boolean {
  return item.mode === 'direct' && (hasActiveMember ?? hasActiveWorkMember(item));
}

export function canAdoptSession(input: {
  readonly session: Pick<AgentSession, 'kind' | 'archived'>;
  readonly isBaka: boolean;
  readonly hasBaka: boolean;
  readonly managed: boolean;
  readonly online: boolean;
}): boolean {
  return (
    input.online &&
    input.hasBaka &&
    !input.isBaka &&
    !input.managed &&
    input.session.kind !== 'room' &&
    !input.session.archived
  );
}

export function workItemActions(
  item: Pick<AgentWorkItem, 'id' | 'mode' | 'bucket' | 'mutedNeedsYou' | 'members'>,
  options?: {
    readonly target?: BakaWorkMemberTarget;
    readonly isOnline?: (rootId: string) => boolean;
    readonly availability?: BakaWorkItemAvailability;
  },
): BakaWorkAction[] {
  const actions: BakaWorkAction[] = [];
  const availability =
    options?.availability ?? computeWorkItemAvailability(item, options?.isOnline);
  if (availability.canHandOff) {
    actions.push({
      kind: 'set_mode',
      id: item.id,
      mode: item.mode === 'direct' ? 'delegated' : 'direct',
    });
  }
  if (item.mutedNeedsYou) {
    actions.push({ kind: 'mute_needs_you', id: item.id, muted: false });
  } else if (item.bucket === 'needs_you') {
    actions.push({ kind: 'mute_needs_you', id: item.id, muted: true });
  }
  if (item.bucket === 'to_review') {
    actions.push({
      kind: 'accept',
      id: item.id,
      disabled: availability.hasWorkingMember,
    });
  }
  if (availability.hasActiveMember) {
    if (options?.target) {
      actions.push({
        kind: 'detach',
        rootId: options.target.rootId,
        sessionId: options.target.sessionId,
      });
    } else {
      actions.push({ kind: 'detach_item', id: item.id });
    }
  }
  return actions;
}

export function isWorkActionDisabled(action: BakaWorkAction): boolean {
  return action.kind === 'accept' && action.disabled;
}

export function enabledAccessibilityActions(
  items: readonly { readonly id: string; readonly label: string; readonly disabled?: boolean }[],
): { name: string; label: string }[] {
  return items.filter((item) => !item.disabled).map(({ id, label }) => ({ name: id, label }));
}

export function workMemberStatusKey(
  member: Pick<AgentWorkMember, 'waiting' | 'failed' | 'working'>,
): 'Needs you' | 'In progress' | undefined {
  if (member.waiting || member.failed) return 'Needs you';
  if (member.working) return 'In progress';
  return undefined;
}

export function insertWorkMemberReferenceDraft(
  draft: string,
  target: {
    readonly id: string;
    readonly title: string;
    readonly rootId?: string;
    readonly rootName?: string;
  },
  managerRootId: string,
): { next: string; inserted: boolean } {
  const crossHost = !!target.rootId && target.rootId !== managerRootId;
  const qualifiedTarget = crossHost
    ? `maka://root/${target.rootId}/session/${target.id}`
    : `maka://session/${target.id}`;
  const hasReference = crossHost
    ? draft.includes(`](${qualifiedTarget})`)
    : draft.includes(`](maka://session/${target.id})`) ||
      draft.includes(`](maka://root/${managerRootId}/session/${target.id})`);
  if (hasReference) {
    return { next: draft, inserted: false };
  }
  const token = sessionInvocation({
    id: target.id,
    title: target.title,
    kind: 'agent',
    ...(crossHost ? { rootId: target.rootId, rootName: target.rootName } : {}),
  });
  const next =
    draft === '' ? `${token} ` : /\s$/.test(draft) ? `${draft}${token} ` : `${draft} ${token} `;
  return { next, inserted: true };
}

export interface BakaWorkHostState {
  readonly generation: number;
  readonly snapshot?: BakaWorkItemsSnapshot;
  readonly queryError?: string | null;
  readonly watchError?: string | null;
}

export function applyBakaWorkSnapshot(
  existing: BakaWorkHostState | undefined,
  generation: number,
  snapshot: BakaWorkItemsSnapshot,
  source: 'query' | 'watch',
): BakaWorkHostState {
  const same = existing?.generation === generation ? existing : undefined;
  return {
    generation,
    snapshot,
    queryError: null,
    watchError: source === 'watch' ? null : (same?.watchError ?? null),
  };
}

export function applyBakaWorkError(
  existing: BakaWorkHostState | undefined,
  generation: number,
  message: string,
  source: 'query' | 'watch',
): BakaWorkHostState {
  const same = existing?.generation === generation ? existing : undefined;
  return {
    generation,
    snapshot: same?.snapshot,
    queryError: source === 'query' ? message : (same?.queryError ?? null),
    watchError: source === 'watch' ? message : (same?.watchError ?? null),
  };
}

export function activeBakaWorkError(state: BakaWorkHostState | undefined): string | null {
  return state?.watchError ?? state?.queryError ?? null;
}

interface ChatRouteLike<TItem extends { readonly key: string }> {
  readonly name: 'chat';
  readonly item: TItem;
  readonly main?: TItem;
  readonly syntheticMain?: boolean;
}

function isChatRoute<TItem extends { readonly key: string }>(
  route: { readonly name: string } | undefined,
): route is ChatRouteLike<TItem> {
  return route?.name === 'chat';
}

export function replaceMemberRoutes<
  TRoute extends { readonly name: string },
  TItem extends { readonly key: string },
>(
  routes: readonly TRoute[],
  next: TItem,
  main: TItem | undefined,
  makeRoute: (item: TItem, opts?: { main?: TItem; syntheticMain?: boolean }) => TRoute,
): TRoute[] {
  const base = routes.slice(0, -1);
  const replaced = routes.at(-1);
  const prev = base.at(-1);
  if (
    isChatRoute<TItem>(replaced) &&
    replaced.main &&
    isChatRoute<TItem>(prev) &&
    prev.syntheticMain &&
    prev.item.key === replaced.main.key
  ) {
    base.pop();
  }
  const tail = base.at(-1);
  const needsMain = main !== undefined && !(isChatRoute<TItem>(tail) && tail.item.key === main.key);
  return [
    ...base,
    ...(needsMain ? [makeRoute(main, { syntheticMain: true })] : []),
    makeRoute(next, main ? { main } : undefined),
  ];
}
