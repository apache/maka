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

import { useUiOverlays } from '@maka-agent/ui';

import { batch, cleanup, signal } from 'nsh';
import type { UiTarget } from '../../../packages/plugin-sdk/src/index.js';
import type { Host, Input, Output } from './host';
import { tr } from './locale';
import { createText, errorText } from './text';
import type {
  SettingsAssistantPreferences,
  SettingsPreferencesUpdated,
  StorageLifecyclePolicy,
} from '../../../packages/plugin-sdk/src/generated/runtime';
import { settingsRejection, type SettingsOperations } from './settingsOperations';
import { roomResult } from './roomMessage';
import type { RoomRemoval } from '../../../products/maka/workbench/app/RoomRemovalDialog';

export type StorageOverview = Output<'settings', 'storageOverview'>;
export type StorageCategory = StorageOverview['categories'][number];
export type StorageCategoryId = StorageCategory['id'];
export type StorageSessionsPage = Output<'settings', 'storageSessions'>;
export type StorageSessionItem = StorageSessionsPage['items'][number];
export type StorageSessionFilter = NonNullable<Input<'settings', 'storageSessions'>['filter']>;
export type StorageWorktreesPage = Output<'settings', 'storageWorktrees'>;
export type StorageWorktreeItem = StorageWorktreesPage['items'][number];
export type StorageWorktreeStatus = StorageWorktreeItem['status'];
export type StorageCheckpointsPage = Output<'settings', 'storageCheckpoints'>;
export type StorageCheckpointSessionItem = StorageCheckpointsPage['sessions'][number];
export type StorageCleanupAction = Input<'settings', 'storageCleanup'>['action'];
export type StorageCleanupResult = Output<'settings', 'storageCleanup'>;
export type StorageSafeTarget = Extract<
  StorageCleanupAction,
  { kind: 'reclaim_safe' }
>['targets'][number];

export interface SelectedPluginStorage {
  readonly packageId: string;
  readonly title: string;
  readonly target: UiTarget;
}

export type StorageConfirmRequest =
  | {
      kind: 'delete_sessions';
      items: Pick<
        StorageSessionItem,
        'sessionId' | 'revision' | 'title' | 'kind' | 'reclaimableBytes'
      >[];
    }
  | {
      kind: 'delete_archived';
      count: number;
      estimatedBytes: number;
    }
  | {
      kind: 'remove_worktrees';
      items: Pick<StorageWorktreeItem, 'id' | 'branch' | 'bytes' | 'dirty' | 'gitState'>[];
    }
  | {
      kind: 'purge_checkpoints';
      items: Pick<
        StorageCheckpointSessionItem,
        'sessionId' | 'sessionTitle' | 'reclaimableBytes'
      >[];
    }
  | {
      kind: 'remove_orphan_plugin';
      dirName: string;
      bytes: number;
    }
  | {
      kind: 'apply_storage_lifecycle';
      items: number;
      bytes: number;
    };

export function formatStorageBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  if (idx === 0) return `${Math.round(value)} B`;
  return `${value >= 100 ? value.toFixed(0) : value >= 10 ? value.toFixed(1) : value.toFixed(2)} ${units[idx]}`;
}

export function formatRelativeTime(ms: number | null | undefined): string {
  if (!ms || ms <= 0) return '';
  const diff = Math.max(0, Date.now() - ms);
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (diff < minute) return tr('Just now');
  if (diff < hour) return tr('{count}m ago', { count: Math.floor(diff / minute) });
  if (diff < day) return tr('{count}h ago', { count: Math.floor(diff / hour) });
  if (diff < 30 * day) return tr('{count}d ago', { count: Math.floor(diff / day) });
  const date = new Date(ms);
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

export function categoryTitle(id: StorageCategoryId): string {
  switch (id) {
    case 'conversations':
      return tr('Conversations & media');
    case 'worktrees':
      return tr('Isolated workspaces');
    case 'checkpoints':
      return tr('History checkpoints');
    case 'search_memory':
      return tr('Search & memory');
    case 'plugins':
      return tr('Plugins & data');
    case 'system':
      return tr('System & cache');
  }
}

export interface StorageLifecyclePreview {
  readonly items: number;
  readonly bytes: number;
  readonly skipped: number;
}

const DEFAULT_LIFECYCLE_POLICY: Required<StorageLifecyclePolicy> = {
  coldArchiveAfterDays: 14,
  archiveExplicitlyArchived: true,
  pruneStaleTracesAfterDays: 90,
};

function normalizeLifecyclePolicy(
  policy?: StorageLifecyclePolicy | null,
): Required<StorageLifecyclePolicy> {
  return {
    coldArchiveAfterDays:
      policy && 'coldArchiveAfterDays' in policy
        ? (policy.coldArchiveAfterDays ?? null)
        : DEFAULT_LIFECYCLE_POLICY.coldArchiveAfterDays,
    archiveExplicitlyArchived:
      policy?.archiveExplicitlyArchived ?? DEFAULT_LIFECYCLE_POLICY.archiveExplicitlyArchived,
    pruneStaleTracesAfterDays:
      policy && 'pruneStaleTracesAfterDays' in policy
        ? (policy.pruneStaleTracesAfterDays ?? null)
        : DEFAULT_LIFECYCLE_POLICY.pruneStaleTracesAfterDays,
  };
}

export function createStorageSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  onPreferencesCommitted?: (revision: number) => void,
) {
  const overlays = useUiOverlays();
  const overview = signal<StorageOverview | null>(null);
  const loading = signal(false);
  const error = createText();
  const category = signal<StorageCategoryId | null>(null);
  const selectedPlugin = signal<SelectedPluginStorage | null>(null);
  const hoveredCategory = signal<StorageCategoryId | null>(null);
  const cleaning = signal(false);
  const confirm = signal<StorageConfirmRequest | null>(null);
  const confirmError = createText();

  // Cold archive & stale-trace retention policy
  const lifecycleRevision = signal<number | null>(null);
  const lifecyclePolicy = signal<Required<StorageLifecyclePolicy>>({
    ...DEFAULT_LIFECYCLE_POLICY,
  });
  const lifecycleLoading = signal(false);
  const lifecyclePreviewing = signal(false);
  const lifecyclePreview = signal<StorageLifecyclePreview | null>(null);
  let lifecycleSeq = 0;

  // Conversations drill-down
  const sessionsPage = signal<StorageSessionsPage | null>(null);
  const sessionsLoading = signal(false);
  const sessionsError = createText();
  const sessionFilter = signal<StorageSessionFilter>('all');
  const sessionQuery = signal('');
  const SESSIONS_PAGE_SIZE = 50;
  const selectedSessions = signal<ReadonlySet<string>>(new Set());

  // Worktrees drill-down
  const worktreesPage = signal<StorageWorktreesPage | null>(null);
  const worktreesLoading = signal(false);
  const worktreesError = createText();
  const selectedWorktrees = signal<ReadonlySet<string>>(new Set());

  // Checkpoints drill-down
  const checkpointsPage = signal<StorageCheckpointsPage | null>(null);
  const checkpointsLoading = signal(false);
  const checkpointsError = createText();
  const selectedCheckpoints = signal<ReadonlySet<string>>(new Set());

  let alive = true;
  let cleanupMutating = false;
  let overviewSeq = 0;
  let lifecyclePreviewSeq = 0;
  let sessionsSeq = 0;
  let worktreesSeq = 0;
  let checkpointsSeq = 0;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    alive = false;
    ++overviewSeq;
    ++lifecycleSeq;
    ++lifecyclePreviewSeq;
    if (searchTimer) clearTimeout(searchTimer);
  });

  // Always omit `policy` so the backend previews/executes its authoritative persisted policy.
  const refreshLifecyclePreview = async () => {
    const seq = ++lifecyclePreviewSeq;
    lifecyclePreviewing.set(true);
    try {
      const res = (await operations.mutate('settings', 'storageCleanup', {
        action: {
          kind: 'apply_storage_lifecycle',
          dryRun: true,
        },
      })) as StorageCleanupResult;
      if (!alive || seq !== lifecyclePreviewSeq) return;
      batch(() => {
        lifecyclePreview.set({
          items: res.removedItems,
          bytes: res.reclaimedBytes,
          skipped: res.skippedItems,
        });
        lifecyclePreviewing.set(false);
      });
    } catch {
      if (!alive || seq !== lifecyclePreviewSeq) return;
      lifecyclePreviewing.set(false);
    }
  };

  const loadLifecyclePolicy = async (silent = false) => {
    const seq = ++lifecycleSeq;
    if (!silent) lifecycleLoading.set(true);
    try {
      const prefs = (await host.query(
        'settings',
        'assistantPreferences',
        {},
      )) as SettingsAssistantPreferences;
      if (!alive || seq !== lifecycleSeq) return;
      batch(() => {
        lifecycleRevision.set(prefs.revision);
        lifecyclePolicy.set(normalizeLifecyclePolicy(prefs.storageLifecycle));
        lifecycleLoading.set(false);
      });
      void refreshLifecyclePreview();
    } catch (reason) {
      if (!alive || seq !== lifecycleSeq) return;
      lifecycleLoading.set(false);
      if (!silent) operations.report(reason);
    }
  };

  const updateLifecyclePolicy = (patch: Partial<StorageLifecyclePolicy>) => {
    void operations.run(async () => {
      if (lifecycleRevision() === null) await loadLifecyclePolicy(true);
      const rev = lifecycleRevision();
      if (rev === null) return;
      const next = normalizeLifecyclePolicy({
        ...lifecyclePolicy(),
        ...patch,
      });
      const result = (await operations.mutate('settings', 'updateAssistantPreferences', {
        expectedRevision: rev,
        mutation: { kind: 'storage_lifecycle', value: next },
      })) as SettingsPreferencesUpdated;
      if (!alive) return;
      if (result.kind === 'committed') {
        batch(() => {
          lifecycleRevision.set(result.revision);
          lifecyclePolicy.set(next);
          lifecyclePreview.set(null);
        });
        onPreferencesCommitted?.(result.revision);
        void refreshLifecyclePreview();
        return;
      }
      if (result.kind === 'revision_conflict') {
        await loadLifecyclePolicy(true);
      }
      throw settingsRejection(result);
    });
  };

  const loadOverview = async (silent = false) => {
    const seq = ++overviewSeq;
    if (!silent || !overview()) loading.set(true);
    if (!silent) error.set('');
    try {
      const result = await host.query('settings', 'storageOverview', {});
      if (!alive || seq !== overviewSeq) return;
      batch(() => {
        overview.set(result);
        error.set('');
        loading.set(false);
      });
      if (result.details.dbstatPending && active()) {
        // Await the single in-flight backend dbstat completion signal once (zero polling).
        try {
          const settled = await host.query('settings', 'storageOverview', {
            waitForDbstat: true,
          });
          if (!alive || seq !== overviewSeq || !active()) return;
          batch(() => {
            overview.set(settled);
            error.set('');
            loading.set(false);
          });
        } catch (reason) {
          if (!alive || seq !== overviewSeq || !active()) return;
          error.set(errorText(reason, 'Could not read or update settings.'));
        }
      }
    } catch (reason) {
      if (!alive || seq !== overviewSeq) return;
      batch(() => {
        error.set(errorText(reason, 'Could not read or update settings.'));
        loading.set(false);
      });
    }
  };

  const loadSessions = async (silent = false, append = false) => {
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = null;
    const seq = ++sessionsSeq;
    const prev = append ? sessionsPage() : null;
    const offset = prev ? prev.items.length : 0;
    sessionsLoading.set(true);
    if (!silent) sessionsError.set('');
    try {
      const readPage = (start: number) =>
        host.query('settings', 'storageSessions', {
          filter: sessionFilter(),
          query: sessionQuery(),
          offset: start,
          limit: SESSIONS_PAGE_SIZE,
        });
      let result = await readPage(offset);
      if (!alive || seq !== sessionsSeq) return;
      const rows = new Map(prev?.items.map((item) => [item.sessionId, item]));
      if (prev && result.items.some((item) => rows.has(item.sessionId))) {
        // New activity can move a row above the offset between Host queries.
        rows.clear();
        for (let start = 0; start <= offset; start += SESSIONS_PAGE_SIZE) {
          result = await readPage(start);
          if (!alive || seq !== sessionsSeq) return;
          for (const item of result.items) rows.set(item.sessionId, item);
          if (!result.hasMore) break;
        }
      } else {
        for (const item of result.items) rows.set(item.sessionId, item);
      }
      const mergedItems = [...rows.values()];
      const nextPage: StorageSessionsPage = {
        ...result,
        items: mergedItems,
        hasMore: result.hasMore || rows.size < result.filteredCount,
      };
      batch(() => {
        sessionsPage.set(nextPage);
        sessionsError.set('');
        sessionsLoading.set(false);
        const visible = new Set(mergedItems.filter((i) => !i.working).map((i) => i.sessionId));
        const pruned = new Set([...selectedSessions()].filter((id) => visible.has(id)));
        selectedSessions.set(pruned);
      });
    } catch (reason) {
      if (!alive || seq !== sessionsSeq) return;
      batch(() => {
        sessionsError.set(errorText(reason, 'Could not read or update settings.'));
        sessionsLoading.set(false);
      });
    }
  };

  const loadWorktrees = async (silent = false) => {
    const seq = ++worktreesSeq;
    if (!silent || !worktreesPage()) worktreesLoading.set(true);
    if (!silent) worktreesError.set('');
    try {
      const result = await host.query('settings', 'storageWorktrees', {});
      if (!alive || seq !== worktreesSeq) return;
      batch(() => {
        worktreesPage.set(result);
        worktreesError.set('');
        worktreesLoading.set(false);
        const valid = new Set(result.items.filter((i) => i.removable).map((i) => i.id));
        const pruned = new Set([...selectedWorktrees()].filter((id) => valid.has(id)));
        selectedWorktrees.set(pruned);
      });
    } catch (reason) {
      if (!alive || seq !== worktreesSeq) return;
      batch(() => {
        worktreesError.set(errorText(reason, 'Could not read or update settings.'));
        worktreesLoading.set(false);
      });
    }
  };

  const loadCheckpoints = async (silent = false) => {
    const seq = ++checkpointsSeq;
    if (!silent || !checkpointsPage()) checkpointsLoading.set(true);
    if (!silent) checkpointsError.set('');
    try {
      const result = await host.query('settings', 'storageCheckpoints', {});
      if (!alive || seq !== checkpointsSeq) return;
      batch(() => {
        checkpointsPage.set(result);
        checkpointsError.set('');
        checkpointsLoading.set(false);
        const valid = new Set(result.sessions.filter((i) => !i.active).map((i) => i.sessionId));
        const pruned = new Set([...selectedCheckpoints()].filter((id) => valid.has(id)));
        selectedCheckpoints.set(pruned);
      });
    } catch (reason) {
      if (!alive || seq !== checkpointsSeq) return;
      batch(() => {
        checkpointsError.set(errorText(reason, 'Could not read or update settings.'));
        checkpointsLoading.set(false);
      });
    }
  };

  const refreshActiveView = async (silent = false) => {
    const current = category();
    const tasks: Promise<void>[] = [loadOverview(silent)];
    if (current === 'conversations') tasks.push(loadSessions(silent));
    else if (current === 'worktrees') tasks.push(loadWorktrees(silent));
    else if (current === 'checkpoints') tasks.push(loadCheckpoints(silent));
    await Promise.all(tasks);
  };

  const openCategory = (id: StorageCategoryId) => {
    batch(() => {
      category.set(id);
      selectedPlugin.set(null);
      hoveredCategory.set(null);
      confirm.set(null);
      confirmError.set('');
    });
    if (id === 'conversations') void loadSessions(Boolean(sessionsPage()));
    else if (id === 'worktrees') void loadWorktrees(Boolean(worktreesPage()));
    else if (id === 'checkpoints') void loadCheckpoints(Boolean(checkpointsPage()));
  };

  const openPluginStorage = (plugin: SelectedPluginStorage) => {
    batch(() => {
      category.set('plugins');
      selectedPlugin.set(plugin);
      hoveredCategory.set(null);
      confirm.set(null);
      confirmError.set('');
    });
  };

  const closePluginStorage = () => {
    batch(() => {
      selectedPlugin.set(null);
      confirm.set(null);
      confirmError.set('');
    });
    if (!cleanupMutating || !overview()) void loadOverview(true);
  };

  const returnToRoot = () => {
    batch(() => {
      category.set(null);
      selectedPlugin.set(null);
      confirm.set(null);
      confirmError.set('');
    });
    if (!cleanupMutating || !overview()) void loadOverview(true);
  };

  const invalidateSessionPage = () => {
    ++sessionsSeq;
    sessionsPage.set(null);
    sessionsLoading.set(true);
    sessionsError.set('');
  };

  const setSessionFilter = (next: StorageSessionFilter) => {
    if (sessionFilter() === next) return;
    batch(() => {
      sessionFilter.set(next);
      selectedSessions.set(new Set());
      invalidateSessionPage();
    });
    void loadSessions(false, false);
  };

  const setSessionQuery = (next: string) => {
    if (sessionQuery() === next) return;
    batch(() => {
      sessionQuery.set(next);
      invalidateSessionPage();
    });
    if (searchTimer) clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      if (alive && category() === 'conversations') {
        void loadSessions(false, false);
      }
    }, 180);
  };

  const loadMoreSessions = () => {
    if (sessionsLoading() || !sessionsPage()?.hasMore) return;
    void loadSessions(true, true);
  };

  const toggleSessionSelection = (sessionId: string) => {
    const next = new Set(selectedSessions());
    if (next.has(sessionId)) next.delete(sessionId);
    else next.add(sessionId);
    selectedSessions.set(next);
  };

  const clearSessionSelection = () => selectedSessions.set(new Set());

  const toggleWorktreeSelection = (id: string) => {
    const next = new Set(selectedWorktrees());
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selectedWorktrees.set(next);
  };

  const clearWorktreeSelection = () => selectedWorktrees.set(new Set());

  const toggleCheckpointSelection = (sessionId: string) => {
    const next = new Set(selectedCheckpoints());
    if (next.has(sessionId)) next.delete(sessionId);
    else next.add(sessionId);
    selectedCheckpoints.set(next);
  };

  const clearCheckpointSelection = () => selectedCheckpoints.set(new Set());

  const announceReclaimed = (bytes: number, skipped = 0) => {
    if (bytes > 0 && skipped > 0) {
      overlays.toast({
        tone: 'info',
        message: tr('Freed {size} ({skipped} skipped)', {
          size: formatStorageBytes(bytes),
          skipped,
        }),
      });
    } else if (bytes > 0) {
      overlays.toast({
        tone: 'info',
        message: tr('Freed {size}', { size: formatStorageBytes(bytes) }),
      });
    } else if (skipped > 0) {
      overlays.toast({
        tone: 'warning',
        message: tr('{skipped} active or modified items were skipped.', { skipped }),
      });
    } else {
      overlays.toast({ tone: 'info', message: tr('Storage is already clean.') });
    }
  };

  const runCleanupMutation = async (
    operation: () => Promise<void>,
    options?: { background?: boolean },
  ) => {
    cleanupMutating = true;
    try {
      await operations.run(operation, options);
    } finally {
      cleanupMutating = false;
    }
  };

  const runCleanupAction = async (
    action: StorageCleanupAction,
    options?: { silentToast?: boolean },
  ): Promise<StorageCleanupResult | null> => {
    if (!alive || cleaning() || operations.busy()) return null;
    let result: StorageCleanupResult | null = null;
    cleaning.set(true);
    try {
      await runCleanupMutation(
        async () => {
          result = (await operations.mutate('settings', 'storageCleanup', {
            action,
          })) as StorageCleanupResult;
        },
        { background: true },
      );
      if (alive && result) {
        await refreshActiveView(true);
        if (!options?.silentToast) {
          announceReclaimed(
            (result as StorageCleanupResult).reclaimedBytes,
            (result as StorageCleanupResult).skippedItems,
          );
        }
      }
      return result;
    } finally {
      if (alive) cleaning.set(false);
    }
  };

  const reclaimAllSafe = () => {
    const targets: StorageSafeTarget[] = [
      'updates_cache',
      'host_logs',
      'orphan_checkpoints',
      'clean_worktrees',
      'orphan_plugin_data',
      'database',
    ];
    void runCleanupAction({ kind: 'reclaim_safe', targets });
  };

  const compactDatabase = () => {
    void runCleanupAction({ kind: 'compact_database' });
  };

  const clearUpdatesCache = () => {
    void runCleanupAction({ kind: 'reclaim_safe', targets: ['updates_cache'] });
  };

  const clearHostLogs = () => {
    void runCleanupAction({ kind: 'reclaim_safe', targets: ['host_logs'] });
  };

  const cleanOrphanCheckpoints = () => {
    void runCleanupAction({ kind: 'reclaim_safe', targets: ['orphan_checkpoints'] });
  };

  const cleanIdleWorktrees = () => {
    void runCleanupAction({ kind: 'reclaim_safe', targets: ['clean_worktrees'] });
  };

  const runLifecycleNow = () => {
    if (lifecycleRevision() === null || cleaning() || lifecycleLoading() || lifecyclePreviewing()) {
      return;
    }
    const p = lifecyclePreview();
    if (!p || p.items === 0) return;
    if (lifecyclePolicy().pruneStaleTracesAfterDays !== null) {
      askConfirm({
        kind: 'apply_storage_lifecycle',
        items: p.items,
        bytes: p.bytes,
      });
      return;
    }
    lifecyclePreview.set(null);
    void runCleanupAction({
      kind: 'apply_storage_lifecycle',
      dryRun: false,
    }).then(() => {
      if (alive) void refreshLifecyclePreview();
    });
  };

  const askConfirm = (request: StorageConfirmRequest) => {
    batch(() => {
      confirmError.set('');
      confirm.set(request);
    });
  };

  const cancelConfirm = () => {
    if (cleaning()) return;
    batch(() => {
      confirm.set(null);
      confirmError.set('');
    });
  };

  const executeConfirm = (removal?: RoomRemoval) => {
    const req = confirm();
    if (!req || cleaning() || operations.busy()) return;
    void (async () => {
      cleaning.set(true);
      confirmError.set('');
      try {
        if (req.kind === 'delete_sessions') {
          let removed = 0;
          let skipped = 0;
          await runCleanupMutation(async () => {
            for (const item of req.items) {
              const reply = roomResult<Output<'agent', 'changeSession'>>(
                (
                  await host.control('changeSession', {
                    sessionId: item.sessionId,
                    expectedRevision: item.revision,
                    ...(removal ?? { action: 'remove' }),
                  })
                ).reply,
              );
              if (reply.kind === 'removed') removed += 1;
              else skipped += 1;
            }
            if (removed > 0) {
              await operations.mutate('settings', 'storageCleanup', {
                action: {
                  kind: 'reclaim_safe',
                  targets: ['orphan_checkpoints', 'database'],
                },
              });
            }
          });
          if (!alive) return;
          const bytesBefore = overview()?.totalBytes ?? 0;
          batch(() => {
            confirm.set(null);
            selectedSessions.set(new Set());
          });
          await refreshActiveView(true);
          const bytesAfter = overview()?.totalBytes ?? bytesBefore;
          const freed = Math.max(0, bytesBefore - bytesAfter);
          if (removed > 0) {
            overlays.toast({
              tone: 'info',
              message:
                freed > 0
                  ? tr('Deleted {count} conversations · freed {size}', {
                      count: removed,
                      size: formatStorageBytes(freed),
                    })
                  : tr('Deleted {count} conversations', { count: removed }),
            });
          } else if (skipped > 0) {
            overlays.toast({
              tone: 'warning',
              message: tr('{skipped} active or modified items were skipped.', { skipped }),
            });
          }
        } else if (req.kind === 'delete_archived') {
          let removed = 0;
          let skipped = 0;
          const bytesBefore = overview()?.totalBytes ?? 0;
          await runCleanupMutation(async () => {
            const { items: targets } = await host.query('settings', 'storageArchivedSessions', {});
            for (const item of targets) {
              const reply = roomResult<Output<'agent', 'changeSession'>>(
                (
                  await host.control('changeSession', {
                    sessionId: item.sessionId,
                    expectedRevision: item.revision,
                    action: 'remove',
                  })
                ).reply,
              );
              if (reply.kind === 'removed') removed += 1;
              else skipped += 1;
            }
            if (removed > 0) {
              await operations.mutate('settings', 'storageCleanup', {
                action: {
                  kind: 'reclaim_safe',
                  targets: ['orphan_checkpoints', 'database'],
                },
              });
            }
          });
          if (!alive) return;
          batch(() => {
            confirm.set(null);
            selectedSessions.set(new Set());
          });
          await refreshActiveView(true);
          const bytesAfter = overview()?.totalBytes ?? bytesBefore;
          const freed = Math.max(0, bytesBefore - bytesAfter);
          if (removed > 0) {
            overlays.toast({
              tone: 'info',
              message:
                freed > 0
                  ? tr('Deleted {count} archived conversations · freed {size}', {
                      count: removed,
                      size: formatStorageBytes(freed),
                    })
                  : tr('Deleted {count} archived conversations', { count: removed }),
            });
          } else if (skipped > 0) {
            overlays.toast({
              tone: 'warning',
              message: tr('{skipped} active or modified items were skipped.', { skipped }),
            });
          }
        } else if (req.kind === 'remove_worktrees') {
          const allowDirtyIds = req.items
            .filter((i) => i.dirty || i.gitState !== 'clean')
            .map((i) => i.id);
          let res: StorageCleanupResult | null = null;
          await runCleanupMutation(async () => {
            res = (await operations.mutate('settings', 'storageCleanup', {
              action: {
                kind: 'remove_worktrees',
                ids: req.items.map((i) => i.id),
                allowDirtyIds,
              },
            })) as StorageCleanupResult;
          });
          if (!alive) return;
          batch(() => {
            confirm.set(null);
            selectedWorktrees.set(new Set());
          });
          await refreshActiveView(true);
          if (res) {
            announceReclaimed(
              (res as StorageCleanupResult).reclaimedBytes,
              (res as StorageCleanupResult).skippedItems,
            );
          }
        } else if (req.kind === 'purge_checkpoints') {
          let res: StorageCleanupResult | null = null;
          await runCleanupMutation(async () => {
            res = (await operations.mutate('settings', 'storageCleanup', {
              action: {
                kind: 'purge_checkpoints',
                sessionIds: req.items.map((i) => i.sessionId),
              },
            })) as StorageCleanupResult;
          });
          if (!alive) return;
          batch(() => {
            confirm.set(null);
            selectedCheckpoints.set(new Set());
          });
          await refreshActiveView(true);
          if (res) {
            announceReclaimed(
              (res as StorageCleanupResult).reclaimedBytes,
              (res as StorageCleanupResult).skippedItems,
            );
          }
        } else if (req.kind === 'remove_orphan_plugin') {
          let res: StorageCleanupResult | null = null;
          await runCleanupMutation(async () => {
            res = (await operations.mutate('settings', 'storageCleanup', {
              action: {
                kind: 'remove_orphan_plugin_dir',
                dirName: req.dirName,
              },
            })) as StorageCleanupResult;
          });
          if (!alive) return;
          confirm.set(null);
          await refreshActiveView(true);
          if (res) {
            announceReclaimed(
              (res as StorageCleanupResult).reclaimedBytes,
              (res as StorageCleanupResult).skippedItems,
            );
          }
        } else if (req.kind === 'apply_storage_lifecycle') {
          let res: StorageCleanupResult | null = null;
          await runCleanupMutation(async () => {
            res = (await operations.mutate('settings', 'storageCleanup', {
              action: {
                kind: 'apply_storage_lifecycle',
                dryRun: false,
              },
            })) as StorageCleanupResult;
          });
          if (!alive) return;
          batch(() => {
            confirm.set(null);
            lifecyclePreview.set(null);
          });
          await refreshActiveView(true);
          void refreshLifecyclePreview();
          if (res) {
            announceReclaimed(
              (res as StorageCleanupResult).reclaimedBytes,
              (res as StorageCleanupResult).skippedItems,
            );
          }
        }
      } catch (reason) {
        if (alive) confirmError.set(errorText(reason, 'Could not read or update settings.'));
      } finally {
        if (alive) cleaning.set(false);
      }
    })();
  };

  return {
    overview,
    loading,
    error,
    category,
    selectedPlugin,
    hoveredCategory,
    cleaning,
    confirm,
    confirmError,
    lifecyclePolicy,
    lifecycleLoaded: () => lifecycleRevision() !== null,
    lifecycleLoading,
    lifecyclePreviewing,
    lifecyclePreview,
    sessionsPage,
    sessionsLoading,
    sessionsError,
    sessionFilter,
    sessionQuery,
    selectedSessions,
    worktreesPage,
    worktreesLoading,
    worktreesError,
    selectedWorktrees,
    checkpointsPage,
    checkpointsLoading,
    checkpointsError,
    selectedCheckpoints,
    title: () => {
      const plugin = selectedPlugin();
      if (plugin) return plugin.title;
      const current = category();
      return current ? categoryTitle(current) : tr('Storage');
    },
    backLabel: () => (selectedPlugin() ? tr('Back to plugins') : tr('Back to storage overview')),
    nested: () => category() !== null || selectedPlugin() !== null,
    navigation: () => {
      const plugin = selectedPlugin();
      if (plugin) return `plugins:${plugin.packageId}`;
      return category() ?? 'overview';
    },
    busy: () => cleaning() || operations.busy(),
    activate() {
      if (!cleanupMutating || !overview()) void refreshActiveView(Boolean(overview()));
      if (!cleanupMutating || lifecycleRevision() === null) {
        void loadLifecyclePolicy(lifecycleRevision() !== null);
      }
    },
    deactivate() {
      ++overviewSeq;
      ++lifecycleSeq;
      hoveredCategory.set(null);
    },
    refresh() {
      if (active() && !cleanupMutating) {
        void refreshActiveView(true);
        void loadLifecyclePolicy(true);
      }
    },
    syncPreferencesRevision(nextRevision: number) {
      if (lifecycleRevision() !== null) lifecycleRevision.set(nextRevision);
    },
    refreshOverviewSilently: () => loadOverview(true),
    back() {
      if (confirm()) {
        cancelConfirm();
        return false;
      }
      if (selectedPlugin() !== null) {
        closePluginStorage();
        return false;
      }
      if (category() !== null) {
        returnToRoot();
        return false;
      }
      return true;
    },
    returnToRoot,
    reload: () => void refreshActiveView(false),
    openCategory,
    openPluginStorage,
    closePluginStorage,
    setHoveredCategory: (id: StorageCategoryId | null) => hoveredCategory.set(id),
    setSessionFilter,
    setSessionQuery,
    loadMoreSessions,
    toggleSessionSelection,
    clearSessionSelection,
    toggleWorktreeSelection,
    clearWorktreeSelection,
    toggleCheckpointSelection,
    clearCheckpointSelection,
    reclaimAllSafe,
    compactDatabase,
    clearUpdatesCache,
    clearHostLogs,
    cleanOrphanCheckpoints,
    cleanIdleWorktrees,
    updateLifecyclePolicy,
    runLifecycleNow,
    askConfirm,
    cancelConfirm,
    executeConfirm,
  };
}

export type StorageSettingsOwner = ReturnType<typeof createStorageSettings>;
