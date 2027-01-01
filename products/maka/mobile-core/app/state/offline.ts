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
  operationId?: string | null;
  title?: string | null;
  preview: string;
  baka: boolean;
  savedAt: number;
}
export interface LocalHost {
  id: string;
  draftOwner: string;
  direct: string | null;
  server: string | null;
  enrollment: string | null;
  owner: { rootId: string; peer: string };
  name: string;
  chats: CachedChat[];
}
export type LocalRef = { id: string; sessionId: string };
type DraftRef = LocalRef & { title?: string; baka?: boolean };
type Binding = Pick<LocalHost, 'owner' | 'direct' | 'server'>;
const sameBinding = (a: Binding, b: Binding) =>
  a.owner.rootId === b.owner.rootId &&
  a.owner.peer === b.owner.peer &&
  ((a.direct !== null && a.direct === b.direct) || (a.server !== null && a.server === b.server));
const provisional = signal<(Binding & { draftOwner: string })[]>([]);
export function draftOwner(h: SavedHostItem | undefined, partition?: string) {
  if (partition) return localHosts().find((x) => x.id === partition)?.draftOwner;
  if (!h || h.ephemeral) return;
  return (
    offlineHost(h)?.draftOwner ??
    provisional().find(({ owner }) => owner.rootId === h.rootId && owner.peer === h.peerId)
      ?.draftOwner
  );
}
export const localHosts = signal<LocalHost[]>([]);
type Failure = (LocalRef & { operation: 'draft' | 'history' | 'page' | 'forget' }) | 'index';
export const offlineFailure = signal<Failure>();
export const retryIndex = () => enqueue(loadIndex, 'index');
async function recover(ref: LocalRef, rootId: string, operationId: string) {
  return (await host.call('ios.offline', {
    kind: 'chat',
    ...ref,
    action: { kind: 'recover', rootId, operationId },
  })) as CachedChat | null;
}
export function recoverDraft(
  rootId: string,
  sessionId: string,
  operationId: string,
  cleared: (owner: string) => void,
) {
  void enqueue(async () => {
    const item = localHosts().find(
      (h) =>
        h.owner.rootId === rootId &&
        h.chats.some((c) => c.sessionId === sessionId && c.operationId === operationId),
    );
    if (!item) return;
    const ref = { id: item.id, sessionId };
    const value = await recover(ref, rootId, operationId);
    if (value) {
      cleared(item.draftOwner);
      updateChat(ref, value);
    }
  }, 'index');
}
async function loadIndex() {
  const current = revision,
    ownerDevice = device;
  const result = (await host.call('ios.offline', { kind: 'index' })) as LocalHost[];
  for (const item of result) {
    for (const chat of item.chats) {
      if (!chat.operationId) continue;
      const value = await recover(
        { id: item.id, sessionId: chat.sessionId },
        item.owner.rootId,
        chat.operationId,
      );
      if (value) Object.assign(chat, value);
    }
    item.chats = item.chats.filter((c) => c.draft || c.preview);
  }
  if (current === revision && device === ownerDevice) {
    const owners = new Map(localHosts().map((h) => [h.id, h.draftOwner]));
    for (const item of result) {
      item.draftOwner =
        owners.get(item.id) ??
        provisional().find((b) => sameBinding(item, b))?.draftOwner ??
        item.id;
    }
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
function enqueue(run: () => Promise<void>, ref: Failure) {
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
  const bindings = next.offlineAccess?.bindings ?? [];
  const known = old === device ? [...localHosts(), ...provisional()] : [];
  provisional.set(
    bindings.map((b) => ({
      ...b,
      draftOwner:
        known.find((previous) => sameBinding(previous, b))?.draftOwner ?? crypto.randomUUID(),
    })),
  );
  localHosts.update((hosts) =>
    hosts.filter(
      (h) =>
        old === device &&
        (bindings.some((b) => sameBinding(h, b)) ||
          (h.server && h.enrollment && h.enrollment === next.offlineAccess?.pending)),
    ),
  );
  return retryIndex();
}

function write(
  ref: LocalRef,
  action:
    | { kind: 'draft'; operationId?: string; text: string; title?: string; baka?: boolean }
    | { kind: 'forget' }
    | (() => object | undefined),
  accepted?: () => void,
) {
  const operation = typeof action === 'function' ? 'history' : action.kind;
  return enqueue(
    async () => {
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
      const failure = offlineFailure();
      if (
        failure &&
        failure !== 'index' &&
        failure.id === ref.id &&
        failure.sessionId === ref.sessionId &&
        failure.operation === operation
      )
        offlineFailure.set(undefined);
      accepted?.();
      updateChat(ref, value);
    },
    { ...ref, operation },
  );
}

function updateChat(ref: LocalRef, value: CachedChat) {
  localHosts.update((all) =>
    all.map((h) => {
      if (h.id !== ref.id) return h;
      const chats = h.chats.filter((c) => c.sessionId !== ref.sessionId);
      if (value.draft || value.preview) chats.unshift(value);
      return { ...h, chats };
    }),
  );
}
const edits = new Map<
  string,
  { ref: DraftRef; text: string; timer: ReturnType<typeof setTimeout> }
>();
function flush(key: string, operationId?: string) {
  const edit = edits.get(key);
  if (!edit) return;
  clearTimeout(edit.timer);
  edits.delete(key);
  return write(edit.ref, {
    operationId,
    kind: 'draft',
    text: edit.text,
    title: edit.ref.title,
    baka: edit.ref.baka,
  });
}
export function watchOffline(prune: (ids: Set<string>) => void) {
  effect(() => {
    const ids = new Set(localHosts().map((h) => h.id));
    const owners = new Set([
      ...localHosts().map((h) => h.draftOwner),
      ...provisional().map((h) => h.draftOwner),
    ]);
    untracked(() => {
      prune(owners);
      for (const [key, edit] of edits)
        if (!ids.has(edit.ref.id)) {
          clearTimeout(edit.timer);
          edits.delete(key);
        }
    });
  });
  effect(() => {
    if (lifecycle() !== 'active') for (const key of edits.keys()) flush(key);
    else if (untracked(offlineFailure) === 'index') void retryIndex();
  });
}

export function saveText(ref: DraftRef, text: string, immediate = false, operationId?: string) {
  const key = JSON.stringify([ref.id, ref.sessionId]);
  clearTimeout(edits.get(key)?.timer);
  edits.set(key, { ref, text, timer: setTimeout(() => flush(key), 300) });
  if (immediate || !text || untracked(lifecycle) !== 'active') return flush(key, operationId);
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
      title: chat.baka ? 'Baka' : chat.title || host.name,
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
