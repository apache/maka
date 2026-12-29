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

import { cleanup, computed, effect, signal, type Signal } from 'nsh';
import type { ConversationPreviewHandle } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { defaultBakaAppearance, type BakaAppearance, type BakaVisualState } from './bakaAppearance';
import type { BakaAvatarState } from './bakaAvatarState';
import type { Host, Input, Output } from './host';
import { sessionKey, type RootInfo, type ScopedSessionRef } from './scopedRoots';
import { tr } from './locale';
import {
  defaultCollapsedBoardWorkBuckets,
  defaultCollapsedSidebarWorkBuckets,
  executeAcceptAllBatch,
  indexWorkMembers,
  mergePendingAccepted,
  observeBakaStream,
  prunePendingAccepted,
  selectAcceptTargets,
  toggleWorkBucket,
  workItemsOn,
  workRef,
  type WorkBucket,
  type WorkItem,
} from './bakaWorkbenchCore';
import {
  archiveFailure,
  performSessionAction,
  sessionActionTarget,
  showArchiveUndo,
  unwrapControlReceipt,
  type SessionActionTarget,
} from './sessionLifecycle';
import { settingsValue } from './settingsReply';
import { errorText, renderText, UiError } from './text';
import { toast } from './toastStore';

export type { WorkItem };
export type BakaDestination = 'tasks' | 'discovery' | 'stage' | 'details';

export function createBakaPanel(
  stage: () => Pick<ConversationPreviewHandle, 'stageShown' | 'hide' | 'setFullscreen'> | undefined,
  docked: () => boolean,
) {
  const state = signal<{ open: boolean; page: BakaDestination }>({ open: false, page: 'tasks' });
  const current = () => (state().open ? state().page : null);
  let leave: ((proceed?: () => void) => boolean) | undefined;
  const navigate = (proceed: () => void) => {
    if (current() === 'discovery' && leave) leave(proceed);
    else proceed();
  };
  const select = (page: BakaDestination) => {
    if (current() === page) return;
    navigate(() => {
      if (current() === 'stage') stage()?.setFullscreen?.(false);
      state.set({ open: true, page });
    });
  };
  const dismiss = () => {
    if (!state().open) return;
    state.set({ ...state(), open: false });
    const preview = stage();
    if (preview?.stageShown?.()) preview.hide?.();
  };
  const close = () => navigate(dismiss);
  return {
    current,
    floating: () => state().open && !docked(),
    page: () => state().page,
    select,
    close,
    dismiss,
    navigate,
    toggle: () => (state().open ? close() : select(state().page)),
    canLeave: () => current() !== 'discovery' || !leave || leave(),
    guard(check?: typeof leave) {
      leave = check;
    },
  };
}

export type BakaWorkbench = {
  panel: ReturnType<typeof createBakaPanel>;
  active(): boolean;
  enabled(rootId?: string): boolean;
  items(): readonly WorkItem[];
  attentionCount(): number;
  selected(): ScopedSessionRef | null;
  managerRootId(): string;
  appearance(rootId?: string): BakaAppearance;
  visualState(rootId?: string): BakaVisualState;
  pendingCount(rootId?: string): number;
  saveAppearance(rootId: string, value: BakaAppearance): Promise<void>;
  openBakaOn(rootId: string): Promise<boolean>;
  computers(): readonly { rootId: string; name: string; online: boolean }[];
  isBakaSelected(): boolean;
  online(rootId: string): boolean;
  computerName(rootId: string): string;
  sessionId(): string | null;
  avatar(): BakaAvatarState;
  openBoard(): void;
  archive(item: WorkItem): void;
  openBaka(): void;
  newTask(): void;
  draftRootId(): string | null;
  canNewTask(): boolean;
  openMember(ref: ScopedSessionRef): Promise<boolean>;
  itemFor(ref: ScopedSessionRef): WorkItem | undefined;
  bindDirect(manager: string, ref: ScopedSessionRef): Promise<void>;
  setMode(item: WorkItem, mode: WorkItem['mode']): void;
  openItem(item: WorkItem): void;
  besideTarget(item: WorkItem): ScopedSessionRef | null;
  openBeside(ref: ScopedSessionRef): void;
  nativeWorkers(rootId: string): ReadonlySet<string> | undefined;
  accept(item: WorkItem): void;
  acceptingReview(): boolean;
  pendingAcceptedVersions(): ReadonlyMap<string, string>;
  acceptAllReview(targets: readonly WorkItem[]): Promise<void>;
  sidebarTasksCollapsed(): boolean;
  toggleSidebarTasks(): void;
  sidebarCollapsedBuckets(): ReadonlySet<WorkBucket>;
  toggleSidebarBucket(bucket: WorkBucket): void;
  boardCollapsedBuckets(): ReadonlySet<WorkBucket>;
  toggleBoardBucket(bucket: WorkBucket): void;
  mute(item: WorkItem): void;
  detach(item: WorkItem): void;
  adopt(ref: ScopedSessionRef): void;
  managed(ref: ScopedSessionRef): boolean;
  openAutomations(): void;
};

type WorkSnapshot = Output<'agent', 'bakaWorkItems'>;
type Change = Input<'agent', 'changeBakaWorkItem'>;

// SessionSurface builds its keyboard catalog at plugin activation, outside the navigation view.
type IndexedSnapshot = WorkSnapshot &
  ReturnType<typeof indexWorkMembers> & { byId: ReadonlyMap<string, WorkItem> };
const key = Symbol.for('maka.workbench.bakaWorkItems');
const shared = globalThis as { [key]?: Signal<ReadonlyMap<string, IndexedSnapshot>> };
const snapshots = (shared[key] ??= signal<ReadonlyMap<string, IndexedSnapshot>>(new Map()));
const nativeWorkers = computed(() => {
  const byRoot = new Map<string, ReadonlySet<string>>();
  for (const snapshot of snapshots().values()) {
    for (const [root, ids] of snapshot.native) {
      const existing = byRoot.get(root);
      byRoot.set(root, existing ? new Set([...existing, ...ids]) : ids);
    }
  }
  return byRoot;
});
const emptyWorkers: ReadonlySet<string> = new Set();
export function workForRoot(root: string) {
  const snapshot = snapshots().get(root);
  const native = nativeWorkers().get(root);
  if (!snapshot && !native) return;
  return { sessionId: snapshot?.sessionId, native: native ?? emptyWorkers };
}

function boardItem(item: WorkItem): WorkItem | undefined {
  if (!item.members.some((member) => member.archived)) return item;
  const members = item.members.filter((member) => !member.archived);
  if (members.length) return { ...item, members };
  return item.bucket === 'accepted' ? item : undefined;
}

function boardItems(snapshot: WorkSnapshot): WorkItem[] {
  const items: WorkItem[] = [];
  for (const item of snapshot.items) {
    const visible = boardItem(item);
    if (visible) items.push(visible);
  }
  return items;
}

export function createBakaWorkCatalog(options: {
  roots(): readonly RootInfo[];
  localRootId: string;
  ready(): boolean;
  managerRootId(): string;
  computerFilter(): string | null;
  resolveHost(rootId: string): Promise<Host>;
  ensureBakaSession(rootId: string): Promise<string | null>;
  flushSessionDraft(ref: ScopedSessionRef): Promise<boolean>;
  sessionChanged(ref: ScopedSessionRef): Promise<void>;
}) {
  type Appearance = Pick<Output<'settings', 'assistantPreferences'>, 'revision' | 'bakaAppearance'>;
  const appearances = signal(new Map<string, Appearance>());
  const sources = new Map<string, { admission: string; stop(): void }>();
  const acceptingRoots = signal<ReadonlySet<string>>(new Set());
  const pendingAcceptedByRoot = signal<ReadonlyMap<string, ReadonlyMap<string, string>>>(new Map());
  const emptyPendingVersions: ReadonlyMap<string, string> = new Map();
  const publish = (root: string, snapshot: WorkSnapshot | null) => {
    const nextItems = snapshot ? boardItems(snapshot) : null;
    snapshots.update((old) => {
      const next = new Map(old);
      if (snapshot && nextItems) {
        const byId = new Map<string, WorkItem>();
        for (const item of nextItems) byId.set(item.id, item);
        next.set(root, { ...snapshot, items: nextItems, byId, ...indexWorkMembers(snapshot) });
      } else {
        next.delete(root);
      }
      return next;
    });
    pendingAcceptedByRoot.update((old) => {
      const existing = old.get(root);
      if (!existing || existing.size === 0) return old;
      if (!nextItems) {
        const next = new Map(old);
        next.delete(root);
        return next;
      }
      const pruned = prunePendingAccepted(existing, nextItems);
      if (pruned === existing) return old;
      const next = new Map(old);
      if (pruned.size > 0) next.set(root, pruned);
      else next.delete(root);
      return next;
    });
  };
  const capabilities = signal(new Map<string, boolean>());
  const report = (error: unknown) =>
    toast.show({
      tone: 'danger',
      message: renderText(errorText(error, 'Could not load Baka tasks.')),
    });
  const start = (root: string, admission: string) => {
    let closed = false;
    let stopAppearance: (() => void) | undefined;
    const stop = observeBakaStream(
      async () => {
        const host = await options.resolveHost(root);
        if (closed) return null;
        const head = await host.query('agent', 'bakaOutbox', { limit: 0 });
        if (closed) return null;
        capabilities.update((old) => new Map(old).set(root, head.enabled));
        if (head.enabled && !stopAppearance) {
          stopAppearance = observeBakaStream(
            () => host.subscribe('settings', 'watchAssistantPreferences', {}),
            (value) => {
              if (value) {
                const { revision, bakaAppearance } = value;
                appearances.update((old) => new Map(old).set(root, { revision, bakaAppearance }));
              }
            },
            report,
          );
        }
        return head.enabled ? host.subscribe('agent', 'watchBakaWorkItems', {}) : null;
      },
      (snapshot) => publish(root, snapshot),
      (error) => {
        if (closed) return;
        if (!capabilities().has(root)) capabilities.update((old) => new Map(old).set(root, false));
        report(error);
      },
    );
    sources.set(root, {
      admission,
      stop() {
        closed = true;
        stop();
        stopAppearance?.();
        appearances.update((old) => {
          const next = new Map(old);
          next.delete(root);
          return next;
        });
        capabilities.update((old) => {
          const next = new Map(old);
          next.delete(root);
          return next;
        });
        publish(root, null);
      },
    });
  };
  effect(() => {
    const wanted = new Map<string, string>();
    if (options.ready()) {
      wanted.set(options.localRootId, options.localRootId);
      for (const root of options.roots()) {
        if (root.kind !== 'local' && root.connected && root.endpoints.includes('agent'))
          wanted.set(root.rootId, root.admission ?? root.rootId);
      }
    }
    for (const [root, source] of sources) {
      if (wanted.get(root) !== source.admission) {
        source.stop();
        sources.delete(root);
      }
    }
    for (const [root, admission] of wanted) if (!sources.has(root)) start(root, admission);
  });
  cleanup(() => {
    for (const source of sources.values()) source.stop();
  });
  const snapshot = computed(() => snapshots().get(options.managerRootId()));
  const items = computed(() =>
    workItemsOn(snapshot()?.items ?? [], options.computerFilter(), options.managerRootId()),
  );
  const computers = computed(() => new Map(options.roots().map((root) => [root.rootId, root])));
  const online = (id: string) => {
    const root = computers().get(id);
    return (
      id === options.localRootId || Boolean(root?.connected && root.endpoints.includes('agent'))
    );
  };
  const computerName = (id: string) =>
    computers().get(id)?.name ??
    (id === options.localRootId ? tr('This computer') : tr('Unknown computer'));
  const change = async (root: string, input: Change) => {
    const host = await options.resolveHost(root);
    if (input.kind === 'adopt' && !snapshots().get(root)?.sessionId) {
      const current = await host.query('agent', 'bakaWorkItems', {});
      if (!current.sessionId && !(await options.ensureBakaSession(root)))
        throw new UiError('Could not open the conversation.');
    }
    settingsValue((await host.mutation('agent', 'changeBakaWorkItem', input)).reply);
  };
  const reportChange = (error: unknown) =>
    toast.show({
      tone: 'danger',
      message: renderText(errorText(error, 'Could not update Baka tasks.')),
    });
  const mutate = (input: Change) => {
    void change(options.managerRootId(), input).catch(reportChange);
  };
  const sidebarTasksCollapsed = signal(false);
  const sidebarCollapsedBuckets = signal<ReadonlySet<WorkBucket>>(
    defaultCollapsedSidebarWorkBuckets(),
  );
  const boardCollapsedBuckets = signal<ReadonlySet<WorkBucket>>(defaultCollapsedBoardWorkBuckets());
  const ACCEPT_ALL_CONCURRENCY = 4;
  const acceptAllReview = async (targets: readonly WorkItem[]) => {
    const root = options.managerRootId();
    if (acceptingRoots().has(root)) return;
    const pending = pendingAcceptedByRoot().get(root) ?? emptyPendingVersions;
    const queue = selectAcceptTargets(targets, pending);
    if (queue.length === 0) return;
    acceptingRoots.update((old) => new Set(old).add(root));
    try {
      const host = await options.resolveHost(root);
      const result = await executeAcceptAllBatch({
        queue,
        concurrency: ACCEPT_ALL_CONCURRENCY,
        liveItem: (id) => snapshots().get(root)?.byId.get(id),
        accept: async (item) => {
          settingsValue(
            (await host.mutation('agent', 'changeBakaWorkItem', { kind: 'accept', id: item.id }))
              .reply,
          );
        },
      });
      if (result.accepted.size > 0) {
        const liveItems = snapshots().get(root)?.items ?? [];
        pendingAcceptedByRoot.update((old) => {
          const existing = old.get(root) ?? emptyPendingVersions;
          const merged = mergePendingAccepted(existing, result.accepted, liveItems);
          if (merged === existing) return old;
          const next = new Map(old);
          if (merged.size > 0) next.set(root, merged);
          else next.delete(root);
          return next;
        });
      }
      if (result.failedCount > 0 && root === options.managerRootId()) {
        const reason = renderText(errorText(result.firstError, 'Could not update Baka tasks.'));
        toast.show({
          tone: 'danger',
          message: tr('Could not accept {failed} of {total} tasks: {reason}', {
            failed: result.failedCount,
            total: result.attempted,
            reason,
          }),
        });
      }
    } catch (error) {
      if (root === options.managerRootId()) reportChange(error);
    } finally {
      acceptingRoots.update((old) => {
        if (!old.has(root)) return old;
        const next = new Set(old);
        next.delete(root);
        return next;
      });
    }
  };
  type Archived = SessionActionTarget & { rootId: string };
  const archive = async (item: WorkItem) => {
    const archived: Archived[] = [];
    const failures: string[] = [];
    const update = async (
      host: Host,
      action: { kind: 'archive' | 'restore'; session: Archived },
    ) => {
      const result = await performSessionAction(
        async (method, input) =>
          unwrapControlReceipt(method, (await host.control(method, input)).reply),
        action,
      );
      if (result.kind !== 'updated')
        throw new UiError('Host returned an unexpected conversation action result.');
      const { rootId } = action.session;
      if (action.kind === 'archive')
        archived.push({ ...sessionActionTarget(result.session), rootId });
      await options
        .sessionChanged({ rootId, sessionId: result.session.id, kind: 'agent' })
        .catch(reportChange);
    };
    await Promise.all(
      item.members.map(async (member) => {
        if (member.archived) return;
        const { rootId, sessionId, title } = member;
        try {
          if (!online(rootId)) throw new UiError('This computer is offline.');
          const host = await options.resolveHost(rootId);
          const { session } = await host.query('agent', 'observe', { sessionId });
          if (session.archived) return;
          if (!(await options.flushSessionDraft(workRef(member))))
            throw new UiError(
              'The draft is not ready to save. Return to the conversation to check its status.',
            );
          await update(host, {
            kind: 'archive',
            session: { ...sessionActionTarget(session), rootId },
          });
        } catch (error) {
          failures.push(
            archiveFailure(
              tr('{title} on {computer}', {
                title,
                computer: computerName(rootId),
              }),
              error,
            ),
          );
        }
      }),
    );
    showArchiveUndo(
      archived,
      async (action) => update(await options.resolveHost(action.session.rootId), action),
      failures,
    );
  };
  return {
    snapshot,
    managerRootId: options.managerRootId,
    appearance: (root = options.managerRootId()) =>
      appearances().get(root)?.bakaAppearance ?? defaultBakaAppearance,
    async saveAppearance(root: string, value: BakaAppearance) {
      const current = appearances().get(root);
      if (!current || !online(root)) throw new UiError('The computer is unavailable.');
      const host = await options.resolveHost(root);
      const { reply } = await host.mutation('settings', 'updateAssistantPreferences', {
        expectedRevision: current.revision,
        mutation: { kind: 'baka_appearance', bakaAppearance: value },
      });
      const result = settingsValue(reply) as Output<'settings', 'updateAssistantPreferences'>;
      if (result.kind === 'revision_conflict')
        throw new UiError(
          'Preferences changed elsewhere. Cancel this edit and refresh before saving again.',
        );
      if (result.kind === 'rejected')
        throw new UiError('The Host rejected these preferences. Check the values before saving.');
    },
    computers: () =>
      options
        .roots()
        .filter((root) => capabilities().get(root.rootId) !== false)
        .map(({ rootId }) => ({ rootId, name: computerName(rootId), online: online(rootId) })),
    itemsFor: (root: string) => snapshots().get(root)?.items ?? [],
    pendingCount: (root = options.managerRootId()) =>
      snapshots()
        .get(root)
        ?.items.filter((item) => item.bucket === 'needs_you' || item.bucket === 'to_review')
        .length ?? 0,
    items,
    online,
    computerName,
    attentionCount: computed(
      () =>
        items().filter((item) => item.bucket === 'needs_you' || item.bucket === 'to_review').length,
    ),
    available: (root = options.managerRootId()) => capabilities().get(root),
    managed: (ref: ScopedSessionRef) =>
      ref.kind === 'agent' && (snapshot()?.managed.has(sessionKey(ref)) ?? false),
    nativeWorkers: (root: string) => workForRoot(root)?.native,
    adopt: ({ sessionId, rootId }: ScopedSessionRef) =>
      mutate({ kind: 'adopt', sessionId, rootId }),
    itemFor(ref: ScopedSessionRef) {
      const item = snapshot()?.managed.get(sessionKey(ref));
      return item && boardItem(item);
    },
    async bindDirect(manager: string, { rootId, sessionId }: ScopedSessionRef) {
      if (manager !== options.managerRootId() || !online(manager) || !online(rootId))
        throw new UiError('The computer is unavailable.');
      await change(manager, {
        kind: 'adopt',
        rootId,
        sessionId,
        mode: 'direct',
      });
    },
    setMode: (item: WorkItem, mode: WorkItem['mode']) =>
      mutate({ kind: 'set_mode', id: item.id, mode }),
    accept: (item: WorkItem) => mutate({ kind: 'accept', id: item.id }),
    acceptingReview: () => acceptingRoots().has(options.managerRootId()),
    pendingAcceptedVersions: () =>
      pendingAcceptedByRoot().get(options.managerRootId()) ?? emptyPendingVersions,
    acceptAllReview,
    sidebarTasksCollapsed: () => sidebarTasksCollapsed(),
    toggleSidebarTasks: () => sidebarTasksCollapsed.set(!sidebarTasksCollapsed()),
    sidebarCollapsedBuckets: () => sidebarCollapsedBuckets(),
    toggleSidebarBucket: (bucket: WorkBucket) =>
      sidebarCollapsedBuckets.set(toggleWorkBucket(sidebarCollapsedBuckets(), bucket)),
    boardCollapsedBuckets: () => boardCollapsedBuckets(),
    toggleBoardBucket: (bucket: WorkBucket) =>
      boardCollapsedBuckets.set(toggleWorkBucket(boardCollapsedBuckets(), bucket)),
    archive: (item: WorkItem) => void archive(item).catch(reportChange),
    mute: (item: WorkItem) =>
      mutate({ kind: 'mute_needs_you', id: item.id, muted: !item.mutedNeedsYou }),
    detach: (item: WorkItem) => mutate({ kind: 'detach_item', id: item.id }),
  };
}
