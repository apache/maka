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

import { host, signal, untracked, lifecycle, effect, platform } from 'nsh';
import type { HostStateSnapshot, SavedHostItem } from '../bridge';
import type { CachedMessage, Order, Projection } from './offlineHistory';

export interface CachedChat {
  sessionId: string;
  draft: string;
  preview: string;
  baka: boolean;
  savedAt: number;
}
export interface LocalHost {
  id: string;
  direct: string | null;
  server: string | null;
  enrollment: string | null;
  owner: { rootId: string; peer: string };
  name: string;
  chats: CachedChat[];
}
export type LocalRef = { id: string; sessionId: string };
export const localHosts = signal<LocalHost[]>([]);
export const offlineFailure = signal<LocalRef | 'index'>();
export const retryIndex = () => enqueue(loadIndex, 'index');
async function loadIndex() {
  const current = revision;
  const result = (await host.call('ios.offline', { kind: 'index' })) as LocalHost[];
  if (current === revision) {
    localHosts.set(result);
    if (offlineFailure() === 'index') offlineFailure.set(undefined);
  }
}
export const offlineHost = (h?: SavedHostItem) =>
  h && !h.ephemeral
    ? localHosts().find(({ owner }) => h.rootId === owner.rootId && h.peerId === owner.peer)
    : undefined;
export const localChat = (ref: LocalRef) =>
  localHosts()
    .find((h) => h.id === ref.id)
    ?.chats.find((c) => c.sessionId === ref.sessionId);

let chain = Promise.resolve();
function enqueue(run: () => Promise<void>, ref: LocalRef | 'index') {
  const next = chain.then(run);
  chain = next.catch(() => {
    offlineFailure.set(ref);
    console.error('Local chat storage failed');
  });
  return chain;
}

let revision: number | undefined;
let device: string | undefined;
export function refreshLocal(next: HostStateSnapshot) {
  if (
    platform.os !== 'ios' ||
    next.offlineRevision === undefined ||
    (device === next.devicePeerId && revision === next.offlineRevision)
  )
    return chain;
  const old = device;
  revision = next.offlineRevision;
  device = next.devicePeerId;
  offlineFailure.set(undefined);
  const bindings = new Set(next.offlineAccess?.bindings);
  localHosts.update((hosts) =>
    hosts.filter(
      ({ direct, server, enrollment }) =>
        old === device &&
        ((direct && bindings.has(direct)) ||
          (server &&
            (bindings.has(server) || (enrollment && enrollment === next.offlineAccess?.pending)))),
    ),
  );
  return retryIndex();
}

function write(ref: LocalRef, action: object | (() => object | undefined), accepted?: () => void) {
  return enqueue(async () => {
    if (!localHosts().some((h) => h.id === ref.id)) return;
    const data = typeof action === 'function' ? action() : action;
    if (!data) return;
    const value = (await host.call('ios.offline', {
      kind: 'chat',
      id: ref.id,
      sessionId: ref.sessionId,
      action: data,
    })) as CachedChat;
    if (!localHosts().some((h) => h.id === ref.id)) return;
    accepted?.();
    localHosts.update((all) =>
      all.map((h) => {
        if (h.id !== ref.id) return h;
        const chats = h.chats.filter((c) => c.sessionId !== ref.sessionId);
        if (value.draft || value.preview) chats.unshift(value);
        return { ...h, chats };
      }),
    );
  }, ref);
}

const edits = new Map<
  string,
  { ref: LocalRef; text: string; timer: ReturnType<typeof setTimeout> }
>();
function flush(key: string) {
  const edit = edits.get(key);
  if (!edit) return;
  clearTimeout(edit.timer);
  edits.delete(key);
  void write(edit.ref, { kind: 'draft', text: edit.text });
}
export function watchOffline(prune: (ids: Set<string>) => void) {
  effect(() => {
    const ids = new Set(localHosts().map((h) => h.id));
    untracked(() => {
      prune(ids);
      for (const [key, edit] of edits)
        if (!ids.has(edit.ref.id)) {
          clearTimeout(edit.timer);
          edits.delete(key);
        }
    });
  });
  effect(() => {
    if (lifecycle() !== 'active') for (const key of edits.keys()) flush(key);
  });
}

export function saveText(ref: LocalRef, text: string, immediate = false) {
  const key = JSON.stringify([ref.id, ref.sessionId]);
  clearTimeout(edits.get(key)?.timer);
  edits.set(key, { ref, text, timer: setTimeout(() => flush(key), 300) });
  if (immediate || !text || untracked(lifecycle) !== 'active') flush(key);
}

export function saveHistory(
  ref: LocalRef,
  pending: () => Projection | undefined,
  accepted: () => void,
) {
  return write(
    ref,
    () => {
      const patch = pending();
      return patch && { kind: 'history', ...patch, through: Date.now() };
    },
    accepted,
  );
}

export function forgetHistory(h: SavedHostItem | undefined, sessionId: string) {
  const id = offlineHost(h)?.id;
  if (id) void write({ id, sessionId }, { kind: 'forget' });
}

export async function localPage(ref: LocalRef, before?: Order) {
  const result = (await host.call('ios.offline', {
    kind: 'chat',
    id: ref.id,
    sessionId: ref.sessionId,
    action: { kind: 'page', before },
  })) as { rows: CachedMessage[]; more: boolean };
  if (localHosts().some((h) => h.id === ref.id)) return result;
}

export function localItem(ref: LocalRef) {
  const host = localHosts().find((h) => h.id === ref.id);
  const chat = host?.chats.find((c) => c.sessionId === ref.sessionId);
  if (!host || !chat) return;
  const rootId = host.owner.rootId;
  return {
    rootId,
    hostName: host.name,
    key: rootId + '::' + ref.sessionId,
    localId: host.id,
    session: {
      kind: 'agent' as const,
      id: ref.sessionId,
      title: chat.baka ? 'Baka' : chat.preview,
      labels: [],
      activity: 'idle' as const,
      hasUnread: false,
      archived: false,
      pinned: false,
      parentSessionId: null,
      branch: null,
      tailMessageId: null,
      lastReadMessageId: null,
      updatedAt: chat.savedAt,
      revision: 0,
      boundaryRevision: 0,
      workspace: { path: '' },
      dataSource: { namespace: [], deployment: '', stateDomain: '' },
      binding: { id: '', permissionEpoch: 0 },
      permissions: { access: 'read_only' as const, requestPermissions: false },
    },
  };
}
