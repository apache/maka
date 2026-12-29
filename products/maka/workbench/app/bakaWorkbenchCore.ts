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
type Member = WorkItem['members'][number];

const attentionLimit = 5;
type AttentionLink = { kind: 'more' | 'running'; count: number };

export type Attention = {
  items: (WorkItem | null)[];
  links: (AttentionLink | null)[];
  count: number;
};

export function attentionItems(items: readonly WorkItem[], held?: Attention): Attention {
  const visible: (WorkItem | null)[] = held ? held.items.map(() => null) : [];
  const review: WorkItem[] = [];
  let pending = 0;
  let running = 0;
  for (const item of items) {
    if (item.bucket === 'accepted') continue;
    if (item.bucket === 'in_progress') {
      running++;
      continue;
    }
    pending++;
    if (held) {
      const index = held.items.findIndex((row) => row?.id === item.id);
      if (index >= 0) visible[index] = item;
    } else {
      const group = item.bucket === 'needs_you' ? visible : review;
      if (group.length < attentionLimit) group.push(item);
    }
  }
  const count = pending || running;
  if (held) {
    const more = pending - visible.reduce((n, item) => n + Number(item !== null), 0);
    const links = held.links.map((link) => {
      if (!link) return null;
      const remaining = link.kind === 'more' ? more : running;
      return remaining ? { kind: link.kind, count: remaining } : null;
    });
    return { items: visible, links, count };
  }
  visible.push(...review.slice(0, attentionLimit - visible.length));
  const links: AttentionLink[] = [];
  if (pending > visible.length) links.push({ kind: 'more', count: pending - visible.length });
  if (running) links.push({ kind: 'running', count: running });
  return { items: visible, links, count };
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
