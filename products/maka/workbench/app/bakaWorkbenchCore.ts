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
import { sessionKey, type ScopedSessionRef } from './scopedRoots.ts';

export type WorkItem = Output<'agent', 'bakaWorkItems'>['items'][number];
export type WorkBucket = WorkItem['bucket'];
type Member = WorkItem['members'][number];

export const SIDEBAR_WORK_BUCKETS = [
  'needs_you',
  'to_review',
  'in_progress',
] as const satisfies readonly WorkBucket[];

export const BOARD_WORK_BUCKETS = [
  'needs_you',
  'to_review',
  'in_progress',
  'accepted',
] as const satisfies readonly WorkBucket[];

export type WorkBucketSlot =
  | { kind: 'item'; item: WorkItem }
  | { kind: 'placeholder'; previous: WorkItem };

export type WorkBucketGroups = {
  slots: Record<WorkBucket, readonly WorkBucketSlot[]>;
  counts: Record<WorkBucket, number>;
};

export function groupWorkItems(
  items: readonly WorkItem[],
  held?: WorkBucketGroups,
): WorkBucketGroups {
  const counts: Record<WorkBucket, number> = {
    needs_you: 0,
    to_review: 0,
    in_progress: 0,
    accepted: 0,
  };
  if (!held) {
    const slots: Record<WorkBucket, WorkBucketSlot[]> = {
      needs_you: [],
      to_review: [],
      in_progress: [],
      accepted: [],
    };
    for (const item of items) {
      slots[item.bucket].push({ kind: 'item', item });
      counts[item.bucket]++;
    }
    return { slots, counts };
  }
  const liveById = new Map<string, WorkItem>();
  for (const item of items) {
    counts[item.bucket]++;
    liveById.set(item.id, item);
  }
  const slots: Record<WorkBucket, WorkBucketSlot[]> = {
    needs_you: [],
    to_review: [],
    in_progress: [],
    accepted: [],
  };
  for (const bucket of BOARD_WORK_BUCKETS) {
    slots[bucket] = held.slots[bucket].map((slot) => {
      if (slot.kind === 'placeholder') return slot;
      const live = liveById.get(slot.item.id);
      return live && live.bucket === bucket
        ? { kind: 'item', item: live }
        : { kind: 'placeholder', previous: slot.item };
    });
  }
  return { slots, counts };
}

export function visibleBucketItems(groups: WorkBucketGroups, bucket: WorkBucket): WorkItem[] {
  const result: WorkItem[] = [];
  for (const slot of groups.slots[bucket]) {
    if (slot.kind === 'item') result.push(slot.item);
  }
  return result;
}

export function workItemReviewVersion(item: WorkItem): string {
  const members = item.members
    .map((member) =>
      JSON.stringify([member.rootId ?? '', member.sessionId ?? '', member.updatedAt]),
    )
    .sort()
    .join(',');
  return `${item.updatedAt}:${item.statusOverride ?? ''}:[${members}]`;
}

export function selectAcceptTargets(
  targets: readonly WorkItem[],
  pendingVersions: ReadonlyMap<string, string>,
): WorkItem[] {
  const seen = new Set<string>();
  const result: WorkItem[] = [];
  for (const item of targets) {
    if (item.bucket !== 'to_review') continue;
    if (seen.has(item.id)) continue;
    if (pendingVersions.get(item.id) === workItemReviewVersion(item)) continue;
    seen.add(item.id);
    result.push(item);
  }
  return result;
}

function liveReviewVersionMap(liveItems: readonly WorkItem[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const item of liveItems) {
    if (item.bucket === 'to_review') map.set(item.id, workItemReviewVersion(item));
  }
  return map;
}

export function prunePendingAccepted(
  pendingVersions: ReadonlyMap<string, string>,
  liveItems: readonly WorkItem[],
): ReadonlyMap<string, string> {
  if (pendingVersions.size === 0) return pendingVersions;
  const live = liveReviewVersionMap(liveItems);
  let changed = false;
  const next = new Map<string, string>();
  for (const [id, version] of pendingVersions) {
    if (live.get(id) === version) next.set(id, version);
    else changed = true;
  }
  return changed ? next : pendingVersions;
}

export function mergePendingAccepted(
  existing: ReadonlyMap<string, string>,
  acceptedInBatch: ReadonlyMap<string, string>,
  liveItems: readonly WorkItem[],
): ReadonlyMap<string, string> {
  if (existing.size === 0 && acceptedInBatch.size === 0) return existing;
  const live = liveReviewVersionMap(liveItems);
  const next = new Map<string, string>();
  for (const [id, version] of existing) {
    if (live.get(id) === version) next.set(id, version);
  }
  for (const [id, version] of acceptedInBatch) {
    if (live.get(id) === version) next.set(id, version);
  }
  if (next.size === existing.size) {
    let same = true;
    for (const [id, version] of next) {
      if (existing.get(id) !== version) {
        same = false;
        break;
      }
    }
    if (same) return existing;
  }
  return next;
}

export type AcceptAllBatchResult = {
  attempted: number;
  failedCount: number;
  firstError: unknown;
  accepted: Map<string, string>;
};

export async function executeAcceptAllBatch(options: {
  queue: readonly WorkItem[];
  concurrency: number;
  liveItem(id: string): WorkItem | undefined;
  accept(item: WorkItem): Promise<void>;
}): Promise<AcceptAllBatchResult> {
  const { queue, concurrency, liveItem, accept } = options;
  const accepted = new Map<string, string>();
  let cursor = 0;
  let attempted = 0;
  let failedCount = 0;
  let firstError: unknown;
  const workerCount = Math.min(Math.max(1, concurrency), queue.length);
  const runWorker = async () => {
    while (cursor < queue.length) {
      const item = queue[cursor++]!;
      const expectedVersion = workItemReviewVersion(item);
      const current = liveItem(item.id);
      if (
        !current ||
        current.bucket !== 'to_review' ||
        workItemReviewVersion(current) !== expectedVersion
      ) {
        continue;
      }
      attempted++;
      try {
        await accept(item);
        accepted.set(item.id, expectedVersion);
      } catch (error) {
        failedCount++;
        if (firstError === undefined) firstError = error;
      }
    }
  };
  await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
  return { attempted, failedCount, firstError, accepted };
}

export type WorkListRow =
  | {
      kind: 'header';
      key: `header:${WorkBucket}`;
      bucket: WorkBucket;
      count: number;
    }
  | {
      kind: 'item';
      key: string;
      bucket: WorkBucket;
      item: WorkItem;
    }
  | {
      kind: 'placeholder';
      key: string;
      bucket: WorkBucket;
      previous: WorkItem;
    };

export type WorkListModel = {
  rows: WorkListRow[];
  stickyHeaderIndices: number[];
};

export function buildWorkListModel(
  groups: WorkBucketGroups,
  buckets: readonly WorkBucket[],
  collapsed: ReadonlySet<WorkBucket>,
): WorkListModel {
  const rows: WorkListRow[] = [];
  const stickyHeaderIndices: number[] = [];
  for (const bucket of buckets) {
    const slots = groups.slots[bucket];
    if (slots.length === 0) continue;
    stickyHeaderIndices.push(rows.length);
    rows.push({
      kind: 'header',
      key: `header:${bucket}`,
      bucket,
      count: groups.counts[bucket],
    });
    if (collapsed.has(bucket)) continue;
    for (let index = 0; index < slots.length; index++) {
      const slot = slots[index]!;
      if (slot.kind === 'item') {
        rows.push({
          kind: 'item',
          key: `item:${bucket}:${slot.item.id}`,
          bucket,
          item: slot.item,
        });
      } else {
        rows.push({
          kind: 'placeholder',
          key: `blank:${bucket}:${index}`,
          bucket,
          previous: slot.previous,
        });
      }
    }
  }
  return { rows, stickyHeaderIndices };
}

export type SidebarSectionInput = {
  visible: boolean;
  expanded: boolean;
  headerHeight: number;
  contentHeight: number;
};

export type SidebarSectionHeights = {
  tasks: number;
  rooms: number;
  chats: number;
};

const SECTION_KEYS = ['tasks', 'rooms', 'chats'] as const;
const SECTION_WEIGHTS: Record<(typeof SECTION_KEYS)[number], number> = {
  tasks: 4,
  rooms: 2,
  chats: 5,
};
const MIN_CHAT_VIEWPORT = 120;

export function allocateSidebarSectionHeights(input: {
  availableHeight: number;
  sectionGap: number;
  tasks: SidebarSectionInput;
  rooms: SidebarSectionInput;
  chats: SidebarSectionInput;
}): SidebarSectionHeights {
  const visibleKeys = SECTION_KEYS.filter((key) => input[key].visible);
  const result: SidebarSectionHeights = { tasks: 0, rooms: 0, chats: 0 };
  if (visibleKeys.length === 0 || input.availableHeight <= 0) return result;

  const headers = visibleKeys.reduce((sum, key) => sum + input[key].headerHeight, 0);
  const gaps = Math.max(0, visibleKeys.length - 1) * input.sectionGap;
  let remaining = Math.max(0, Math.floor(input.availableHeight - headers - gaps));
  if (remaining === 0) return result;

  let active = visibleKeys.filter((key) => input[key].expanded && input[key].contentHeight > 0);
  if (active.length === 0) return result;

  while (remaining > 0 && active.length > 0) {
    const unmet = active.filter((key) => result[key] < Math.ceil(input[key].contentHeight));
    if (unmet.length === 0) break;
    if (unmet.length === 1) {
      const only = unmet[0]!;
      const need = Math.ceil(input[only].contentHeight) - result[only];
      const take = Math.min(need, remaining);
      result[only] += take;
      remaining -= take;
      break;
    }
    const totalWeight = unmet.reduce((sum, key) => sum + SECTION_WEIGHTS[key], 0);
    let distributed = 0;
    const shares = new Map<(typeof SECTION_KEYS)[number], number>();
    for (const key of unmet) {
      const need = Math.ceil(input[key].contentHeight) - result[key];
      const quota = Math.floor((remaining * SECTION_WEIGHTS[key]) / totalWeight);
      const take = Math.min(need, quota);
      shares.set(key, take);
      distributed += take;
    }
    if (distributed === 0) {
      let progressed = false;
      for (const key of ['chats', 'tasks', 'rooms'] as const) {
        if (remaining === 0) break;
        if (!unmet.includes(key)) continue;
        const need = Math.ceil(input[key].contentHeight) - result[key];
        if (need > 0) {
          result[key] += 1;
          remaining -= 1;
          progressed = true;
        }
      }
      if (!progressed) break;
      continue;
    }
    for (const [key, take] of shares) {
      if (take > 0) {
        result[key] += take;
        remaining -= take;
      }
    }
    active = unmet.filter((key) => result[key] < Math.ceil(input[key].contentHeight));
  }

  if (input.chats.visible && input.chats.expanded && input.chats.contentHeight > 0) {
    const pool = Math.max(0, Math.floor(input.availableHeight - headers - gaps));
    const chatFloor = Math.min(
      Math.ceil(input.chats.contentHeight),
      MIN_CHAT_VIEWPORT,
      Math.floor(pool * 0.5),
    );
    let deficit = Math.max(0, chatFloor - result.chats);
    if (deficit > 0) {
      const donors = (['tasks', 'rooms'] as const).filter((key) => result[key] > 0);
      const donorTotal = donors.reduce((sum, key) => sum + result[key], 0);
      const initialDeficit = deficit;
      if (donorTotal > 0) {
        for (let i = 0; i < donors.length && deficit > 0; i++) {
          const key = donors[i]!;
          const target =
            i === donors.length - 1
              ? deficit
              : Math.ceil((initialDeficit * result[key]) / donorTotal);
          const share = Math.min(result[key], deficit, target);
          result[key] -= share;
          result.chats += share;
          deficit -= share;
        }
      }
    }
  }

  return result;
}

export function shouldOpenBaka(
  desktop: boolean,
  restored: object | undefined,
  session: string | null,
  wsl: string | null,
) {
  return desktop && !restored && !session && !wsl;
}

export function canHandOff(item: WorkItem, online: (root: string) => boolean): boolean {
  let active = false;
  for (const member of item.members) {
    if (member.archived) continue;
    if (!online(member.rootId)) return false;
    active = true;
  }
  return active;
}

export function workRef({ rootId, sessionId }: Member): ScopedSessionRef {
  return { rootId, sessionId, kind: 'agent' };
}

export function selectedBakaRoot(
  selection: ScopedSessionRef | null,
  sessionOn: (rootId: string) => string | null,
): string | null {
  return selection?.kind === 'agent' && selection.sessionId === sessionOn(selection.rootId)
    ? selection.rootId
    : null;
}

export function sameSession(a: ScopedSessionRef | null, b: ScopedSessionRef | null): boolean {
  return (
    a !== null &&
    b !== null &&
    a.rootId === b.rootId &&
    a.sessionId === b.sessionId &&
    a.kind === b.kind
  );
}

export function workItemsOn(items: readonly WorkItem[], filter: string | null, manager: string) {
  if (filter === null) return items;
  return items.filter(({ members }) =>
    members.length ? members.some((member) => member.rootId === filter) : manager === filter,
  );
}

export function workMember(
  item: WorkItem,
  remembered?: ScopedSessionRef,
  available?: (member: Member) => boolean,
): ScopedSessionRef | null {
  const priority = (member: Member) =>
    member.waiting || member.failed ? 2 : member.working ? 1 : 0;
  let best: Member | undefined;
  for (const member of item.members) {
    if (available && !available(member)) continue;
    if (remembered && sameSession(workRef(member), remembered)) return remembered;
    if (
      !best ||
      priority(member) > priority(best) ||
      (priority(member) === priority(best) && member.updatedAt > best.updatedAt)
    )
      best = member;
  }
  return best ? workRef(best) : null;
}

export function workItemPreview(item: Pick<WorkItem, 'members'>): string | undefined {
  const priority = (member: Member) =>
    member.failed ? 3 : member.waiting ? 2 : member.working ? 1 : 0;
  let best: Member | undefined;
  let bestText = '';
  for (const member of item.members) {
    const text = member.preview?.replace(/\s+/g, ' ').trim() ?? '';
    if (!text) continue;
    if (
      !best ||
      priority(member) > priority(best) ||
      (priority(member) === priority(best) && member.updatedAt > best.updatedAt)
    ) {
      best = member;
      bestText = text;
    }
  }
  return best ? bestText : undefined;
}

export function distinctWorkItemPreview(title: string, preview?: string): string | undefined {
  const trimmed = preview?.trim();
  if (!trimmed || trimmed === title.trim()) return undefined;
  return trimmed;
}

export function workItemTooltip(input: {
  title: string;
  rowTitle: string;
  clipped: boolean;
  hasComputers: boolean;
  preview?: string;
}): string | undefined {
  const titleText = input.clipped || input.hasComputers ? input.rowTitle : undefined;
  const preview = distinctWorkItemPreview(input.title, input.preview);
  if (!preview || preview === input.rowTitle.trim()) {
    return titleText;
  }
  return titleText ? `${titleText}\n${preview}` : preview;
}

type Snapshot = Output<'agent', 'bakaWorkItems'>;
type BakaStream<T> = { next(): Promise<T | null>; close(): Promise<void> };

export function observeBakaStream<T>(
  open: () => Promise<BakaStream<T> | null>,
  publish: (snapshot: T | null) => void,
  report: (error: unknown) => void,
) {
  let disposed = false;
  let stream: BakaStream<T> | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let delay = 250;
  const connect = async () => {
    let reconnect = true;
    let openedAt: number | undefined;
    try {
      const subscription = await open();
      if (!subscription) {
        reconnect = false;
        return;
      }
      if (disposed) return await subscription.close();
      stream = subscription;
      openedAt = Date.now();
      while (!disposed) {
        const value = await subscription.next();
        if (disposed || value === null) break;
        publish(value);
      }
    } catch (error) {
      if (!disposed) report(error);
    } finally {
      const active = stream;
      stream = undefined;
      if (!disposed && reconnect) {
        publish(null);
        if (openedAt !== undefined && Date.now() - openedAt >= 5000) delay = 250;
        timer = setTimeout(connect, delay);
        delay = Math.min(delay * 2, 10000);
      }
      if (active) await active.close().catch(report);
    }
  };
  void connect();
  return () => {
    disposed = true;
    clearTimeout(timer);
    const active = stream;
    stream = undefined;
    if (active) void active.close().catch(report);
  };
}

export function defaultCollapsedSidebarWorkBuckets(): ReadonlySet<WorkBucket> {
  return new Set<WorkBucket>();
}

export function defaultCollapsedBoardWorkBuckets(): ReadonlySet<WorkBucket> {
  return new Set<WorkBucket>(['accepted']);
}

export function toggleWorkBucket(
  collapsed: ReadonlySet<WorkBucket>,
  bucket: WorkBucket,
): ReadonlySet<WorkBucket> {
  const next = new Set(collapsed);
  if (next.has(bucket)) next.delete(bucket);
  else next.add(bucket);
  return next;
}

export function indexWorkMembers(snapshot: Snapshot) {
  const managed = new Map<string, WorkItem>();
  const native = new Map<string, Set<string>>();
  for (const item of snapshot.items)
    for (const member of item.members) {
      managed.set(sessionKey(member), item);
      if (member.adopted) continue;
      let ids = native.get(member.rootId);
      if (!ids) {
        ids = new Set();
        native.set(member.rootId, ids);
      }
      ids.add(member.sessionId);
    }
  return { managed, native };
}
