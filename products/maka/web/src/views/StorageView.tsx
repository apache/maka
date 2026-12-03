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

import {
  Archive,
  ChevronDown,
  ChevronRight,
  Database,
  ExternalLink,
  HardDrive,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Sparkles,
  Trash2,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ModalDialog } from '../components/ModalDialog';
import type {
  ExcludedSessionEntry,
  HostStorageSummary,
  LargeSessionSummary,
  MakaServerApi,
  StorageActionResult,
  StorageOverview,
  StoragePolicyPreview,
} from '../lib/api';
import { computeStorageSegments, formatBytes } from '../lib/storage';

const RETENTION_PRESETS: Array<{ value: number | null; labelKey: string }> = [
  { value: null, labelKey: 'Forever' },
  { value: 7, labelKey: '7d' },
  { value: 30, labelKey: '30d' },
  { value: 90, labelKey: '90d' },
  { value: 180, labelKey: '180d' },
  { value: 365, labelKey: '1y' },
];

type ConfirmAction =
  | { kind: 'pauseHost'; host: HostStorageSummary }
  | { kind: 'deleteHost'; host: HostStorageSummary }
  | { kind: 'pruneOrphans'; count: number; bytes: number }
  | { kind: 'excludeSession'; session: LargeSessionSummary };

function formatRelative(
  ms: number | null | undefined,
  tr: (k: string, p?: Record<string, string | number>) => string,
): string {
  if (!ms) return tr('Never');
  const diff = Math.max(0, Date.now() - ms);
  const mins = Math.floor(diff / 60_000);
  if (mins < 1) return tr('Just now');
  if (mins < 60) return tr('{n}m ago', { n: mins });
  const hours = Math.floor(mins / 60);
  if (hours < 24) return tr('{n}h ago', { n: hours });
  return tr('{n}d ago', { n: Math.floor(hours / 24) });
}

export function StorageView(props: {
  api: MakaServerApi;
  onOpenSession: (rootId: string, sessionId: string, kind: 'agent' | 'room') => void;
  onToast: (message: string) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [overview, setOverview] = useState<StorageOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState('');

  // Policy draft state
  const [retentionDays, setRetentionDays] = useState<number | null>(null);
  const [customDaysInput, setCustomDaysInput] = useState('');
  const [excludeArchived, setExcludeArchived] = useState(false);
  const [previewState, setPreviewState] = useState<{
    key: string;
    data: StoragePolicyPreview;
  } | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewError, setPreviewError] = useState('');
  const [previewRetry, setPreviewRetry] = useState(0);
  const [savingPolicy, setSavingPolicy] = useState(false);

  // Maintenance & modals
  const [actionBusy, setActionBusy] = useState(false);
  const [confirm, setConfirm] = useState<ConfirmAction | null>(null);
  const [confirmError, setConfirmError] = useState('');
  const [showExcluded, setShowExcluded] = useState(false);
  const [lastResult, setLastResult] = useState<string>('');
  const mountedRef = useRef(true);
  const loadSeqRef = useRef(0);
  const previewSeqRef = useRef(0);
  const writeLockRef = useRef(false);
  const isBusy = savingPolicy || actionBusy;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const syncPolicyDraft = useCallback((data: StorageOverview) => {
    setRetentionDays(data.policy.retentionDays);
    setCustomDaysInput(
      data.policy.retentionDays !== null &&
        !RETENTION_PRESETS.some((p) => p.value === data.policy.retentionDays)
        ? String(data.policy.retentionDays)
        : '',
    );
    setExcludeArchived(data.policy.excludeArchived);
  }, []);

  const loadOverview = useCallback(
    async (silent = false, syncPolicy = false) => {
      const seq = ++loadSeqRef.current;
      if (silent) setRefreshing(true);
      else setLoading(true);
      setError('');
      try {
        const data = await props.api.storageOverview();
        if (!mountedRef.current || loadSeqRef.current !== seq) return;
        setOverview(data);
        if (syncPolicy) {
          syncPolicyDraft(data);
        }
      } catch (cause) {
        if (!mountedRef.current || loadSeqRef.current !== seq) return;
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        if (mountedRef.current && loadSeqRef.current === seq) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [props.api, syncPolicyDraft],
  );

  useEffect(() => {
    void loadOverview(false, true);
  }, [loadOverview]);

  const effectiveDraftDays = useMemo<number | null>(() => {
    if (customDaysInput.trim()) {
      const parsed = Number(customDaysInput.trim());
      if (Number.isInteger(parsed) && parsed >= 1 && parsed <= 3650) return parsed;
    }
    return retentionDays;
  }, [customDaysInput, retentionDays]);

  const customDaysInvalid = useMemo(() => {
    const trimmed = customDaysInput.trim();
    if (!trimmed) return false;
    const parsed = Number(trimmed);
    return !Number.isInteger(parsed) || parsed < 1 || parsed > 3650;
  }, [customDaysInput]);

  const policyDirty = useMemo(() => {
    if (!overview) return false;
    return (
      effectiveDraftDays !== overview.policy.retentionDays ||
      excludeArchived !== overview.policy.excludeArchived
    );
  }, [overview, effectiveDraftDays, excludeArchived]);

  const draftKey = `${effectiveDraftDays ?? 'forever'}:${excludeArchived ? '1' : '0'}`;
  const preview = previewState && previewState.key === draftKey ? previewState.data : null;
  const previewReady = Boolean(preview) && !previewBusy && !previewError;

  // Live debounced dry-run preview whenever the admin edits retention or archived toggle.
  useEffect(() => {
    if (!overview || !policyDirty || customDaysInvalid) {
      setPreviewState(null);
      setPreviewError('');
      setPreviewBusy(false);
      return;
    }
    const seq = ++previewSeqRef.current;
    const targetKey = draftKey;
    setPreviewBusy(true);
    setPreviewError('');
    const timer = window.setTimeout(() => {
      void props.api
        .storagePolicyPreview({
          retentionDays: effectiveDraftDays,
          excludeArchived,
        })
        .then((res) => {
          if (!mountedRef.current || previewSeqRef.current !== seq) return;
          setPreviewState({ key: targetKey, data: res });
          setPreviewError('');
        })
        .catch((cause) => {
          if (!mountedRef.current || previewSeqRef.current !== seq) return;
          setPreviewState(null);
          setPreviewError(cause instanceof Error ? cause.message : String(cause));
        })
        .finally(() => {
          if (mountedRef.current && previewSeqRef.current === seq) {
            setPreviewBusy(false);
          }
        });
    }, 180);
    return () => window.clearTimeout(timer);
  }, [
    props.api,
    overview,
    policyDirty,
    customDaysInvalid,
    effectiveDraftDays,
    excludeArchived,
    draftKey,
    previewRetry,
  ]);

  const summarizeResult = (res: StorageActionResult, prefix: string) => {
    const parts: string[] = [];
    if (res.removedSessions > 0) {
      parts.push(props.tr('{n} sessions removed', { n: res.removedSessions }));
    }
    if (res.reclaimedBytes > 0) {
      parts.push(
        props.tr('freed {size} ({before} → {after})', {
          size: formatBytes(res.reclaimedBytes),
          before: formatBytes(res.bytesBefore),
          after: formatBytes(res.bytesAfter),
        }),
      );
    }
    const summary = parts.length > 0 ? `${prefix} · ${parts.join(' · ')}` : prefix;
    if (mountedRef.current) setLastResult(summary);
    props.onToast(summary);
  };

  const savePolicy = async () => {
    if (!overview || writeLockRef.current || isBusy || customDaysInvalid || !previewReady) return;
    writeLockRef.current = true;
    setSavingPolicy(true);
    setError('');
    try {
      const res = await props.api.storageUpdatePolicy({
        retentionDays: effectiveDraftDays,
        excludeArchived,
        compact: true,
      });
      summarizeResult(res, props.tr('Storage policy saved'));
      await loadOverview(true, true);
    } catch (cause) {
      if (mountedRef.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      writeLockRef.current = false;
      if (mountedRef.current) setSavingPolicy(false);
    }
  };

  const runCompact = async () => {
    if (writeLockRef.current || isBusy) return;
    writeLockRef.current = true;
    setActionBusy(true);
    setError('');
    try {
      const res = await props.api.storageCompact();
      summarizeResult(res, props.tr('Database compacted'));
      await loadOverview(true, false);
    } catch (cause) {
      if (mountedRef.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      writeLockRef.current = false;
      if (mountedRef.current) setActionBusy(false);
    }
  };

  const resumeHost = async (host: HostStorageSummary) => {
    if (writeLockRef.current || isBusy) return;
    writeLockRef.current = true;
    setActionBusy(true);
    setError('');
    try {
      await props.api.storageSetHostPause(host.rootId, {
        paused: false,
        purgeExisting: false,
        compact: false,
      });
      const msg = props.tr('Resumed mirroring for {name}', { name: host.displayName });
      if (mountedRef.current) setLastResult(msg);
      props.onToast(msg);
      await loadOverview(true, false);
    } catch (cause) {
      if (mountedRef.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      writeLockRef.current = false;
      if (mountedRef.current) setActionBusy(false);
    }
  };

  const restoreSession = async (entry: ExcludedSessionEntry) => {
    if (writeLockRef.current || isBusy) return;
    writeLockRef.current = true;
    setActionBusy(true);
    setError('');
    try {
      await props.api.storageRestoreSession(entry.rootId, entry.sessionId);
      const msg = props.tr('Restored mirroring for conversation');
      if (mountedRef.current) setLastResult(msg);
      props.onToast(msg);
      await loadOverview(true, false);
    } catch (cause) {
      if (mountedRef.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      writeLockRef.current = false;
      if (mountedRef.current) setActionBusy(false);
    }
  };

  const runConfirmAction = async () => {
    if (!confirm || writeLockRef.current || isBusy) return;
    writeLockRef.current = true;
    setActionBusy(true);
    setConfirmError('');
    try {
      if (confirm.kind === 'pauseHost') {
        const res = await props.api.storageSetHostPause(confirm.host.rootId, {
          paused: true,
          purgeExisting: true,
          compact: true,
        });
        summarizeResult(
          res,
          props.tr('Paused & cleared {name}', { name: confirm.host.displayName }),
        );
      } else if (confirm.kind === 'deleteHost') {
        const res = await props.api.storageDeleteHost(confirm.host.rootId, true);
        summarizeResult(
          res,
          props.tr('Deleted mirror for {name}', { name: confirm.host.displayName }),
        );
      } else if (confirm.kind === 'pruneOrphans') {
        const res = await props.api.storagePruneOrphans(true);
        summarizeResult(res, props.tr('Cleaned revoked computers'));
      } else if (confirm.kind === 'excludeSession') {
        const res = await props.api.storageExcludeSession(
          confirm.session.rootId,
          confirm.session.sessionId,
          true,
        );
        summarizeResult(res, props.tr('Removed & excluded conversation'));
      }
      if (mountedRef.current) setConfirm(null);
      await loadOverview(true, false);
    } catch (cause) {
      if (mountedRef.current) {
        setConfirmError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      writeLockRef.current = false;
      if (mountedRef.current) setActionBusy(false);
    }
  };

  const segments = useMemo(
    () =>
      overview
        ? computeStorageSegments({
            mirrorActiveBytes: overview.mirrorActiveBytes,
            mirrorReclaimableBytes: overview.mirrorReclaimableBytes,
            totalContentBytes: overview.totalContentBytes,
            orphanContentBytes: overview.orphanContentBytes,
          })
        : { activePct: 0, orphanPct: 0, reclaimablePct: 0 },
    [overview],
  );

  const maxHostBytes = useMemo(
    () => Math.max(1, ...(overview?.hosts.map((h) => h.contentBytes) ?? [1])),
    [overview],
  );

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <header className="flex h-12 shrink-0 items-center justify-between px-5">
        <div className="flex items-center gap-2">
          <h2 className="text-[14px] font-semibold text-ink">{props.tr('Storage')}</h2>
          {overview && (
            <span className="rounded-md bg-card px-2 py-0.5 font-mono text-[11px] tabular-nums text-muted">
              {formatBytes(overview.mirrorDbBytes)}
            </span>
          )}
        </div>
        <button
          type="button"
          disabled={refreshing || loading}
          onClick={() => void loadOverview(true)}
          className="inline-flex h-11 items-center gap-1.5 rounded-lg px-3 text-[13px] font-medium text-secondary transition-colors hover:bg-card hover:text-ink disabled:opacity-40 md:h-8 md:px-2.5"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`} />
          <span>{props.tr('Refresh')}</span>
        </button>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        <div className="mx-auto max-w-4xl space-y-6 pb-8">
          {/* Calm reassurance note */}
          <div className="flex items-start gap-2.5 rounded-[12px] bg-card px-4 py-3 text-[13px] text-secondary">
            <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-accent" />
            <p className="leading-relaxed">
              {props.tr(
                'Server storage only holds offline mirror copies and search indexes. Cleaning space here never deletes local conversations on your computers.',
              )}
            </p>
          </div>

          {error && (
            <div
              role="alert"
              className="rounded-[12px] bg-surface px-4 py-3 text-[13px] text-danger"
            >
              {error}
            </div>
          )}

          {lastResult && (
            <div
              role="status"
              className="flex items-center justify-between gap-2 rounded-[12px] bg-card px-4 py-2.5 text-[13px] text-ink"
            >
              <span className="flex items-center gap-2">
                <Sparkles className="h-3.5 w-3.5 shrink-0 text-accent" />
                <span>{lastResult}</span>
              </span>
              <button
                type="button"
                onClick={() => setLastResult('')}
                className="text-xs text-muted hover:text-ink"
              >
                {props.tr('Dismiss')}
              </button>
            </div>
          )}

          {loading || !overview ? (
            <div className="space-y-4">
              <div className="h-36 animate-pulse rounded-[14px] bg-card" />
              <div className="h-44 animate-pulse rounded-[14px] bg-card" />
              <div className="h-48 animate-pulse rounded-[14px] bg-card" />
            </div>
          ) : (
            <>
              {/* 1. Storage Overview Hero */}
              <section className="rounded-[14px] bg-card p-5 space-y-4">
                <div className="flex flex-wrap items-start justify-between gap-4">
                  <div className="space-y-1">
                    <div className="flex items-center gap-2 text-xs font-medium text-muted">
                      <HardDrive className="h-3.5 w-3.5" />
                      <span>{props.tr('Mirror database on disk')}</span>
                    </div>
                    <div className="flex items-baseline gap-2.5">
                      <span className="text-[28px] font-semibold tracking-tight tabular-nums text-ink">
                        {formatBytes(overview.mirrorDbBytes)}
                      </span>
                      <span className="text-xs tabular-nums text-muted">
                        {props.tr('{sessions} sessions · {messages} messages', {
                          sessions: overview.totalSessions.toLocaleString(),
                          messages: overview.totalMessages.toLocaleString(),
                        })}
                      </span>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-2">
                    {overview.orphanHostCount > 0 && (
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => {
                          setConfirmError('');
                          setConfirm({
                            kind: 'pruneOrphans',
                            count: overview.orphanHostCount,
                            bytes: overview.orphanContentBytes,
                          });
                        }}
                        className="inline-flex h-11 items-center gap-1.5 rounded-lg bg-danger/10 px-3.5 text-[13px] font-medium text-danger transition-colors hover:bg-danger/15 disabled:opacity-40 md:h-9"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                        <span>
                          {props.tr('Clean {n} revoked', { n: overview.orphanHostCount })}
                        </span>
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => void runCompact()}
                      className={`inline-flex h-11 items-center gap-1.5 rounded-lg px-3.5 text-[13px] font-medium transition-colors disabled:opacity-40 md:h-9 ${
                        overview.mirrorReclaimableBytes >= 64 * 1024
                          ? 'bg-action text-on-action hover:bg-action-hover'
                          : 'bg-panel text-secondary hover:bg-card-raised hover:text-ink'
                      }`}
                    >
                      <Database className="h-3.5 w-3.5" />
                      <span>
                        {overview.mirrorReclaimableBytes >= 64 * 1024
                          ? props.tr('Compact · Reclaim {size}', {
                              size: formatBytes(overview.mirrorReclaimableBytes),
                            })
                          : props.tr('Compact database')}
                      </span>
                    </button>
                  </div>
                </div>

                {/* Proportional segmented usage bar */}
                <div className="space-y-2">
                  <div className="flex h-2.5 w-full overflow-hidden rounded-full bg-surface">
                    {segments.activePct > 0 && (
                      <div
                        style={{ width: `${Math.max(1.5, segments.activePct)}%` }}
                        className="h-full bg-accent transition-all duration-300"
                        title={props.tr('Active mirror data')}
                      />
                    )}
                    {segments.orphanPct > 0 && (
                      <div
                        style={{ width: `${Math.max(1.5, segments.orphanPct)}%` }}
                        className="h-full bg-danger/80 transition-all duration-300"
                        title={props.tr('Revoked & orphan data')}
                      />
                    )}
                    {segments.reclaimablePct > 0 && (
                      <div
                        style={{ width: `${Math.max(1.5, segments.reclaimablePct)}%` }}
                        className="h-full bg-muted/45 transition-all duration-300"
                        title={props.tr('Reclaimable free space')}
                      />
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-x-5 gap-y-1.5 text-xs text-muted tabular-nums">
                    <span className="flex items-center gap-1.5">
                      <span className="h-2 w-2 rounded-full bg-accent" />
                      <span>
                        {props.tr('Active pages')}: {formatBytes(overview.mirrorActiveBytes)}
                      </span>
                    </span>
                    <span className="flex items-center gap-1.5">
                      <span className="h-2 w-2 rounded-full bg-muted/50" />
                      <span>
                        {props.tr('Reclaimable')}: {formatBytes(overview.mirrorReclaimableBytes)}
                      </span>
                    </span>
                    {overview.orphanHostCount > 0 && (
                      <span className="flex items-center gap-1.5 text-danger">
                        <span className="h-2 w-2 rounded-full bg-danger" />
                        <span>
                          {props.tr('Revoked / orphan')}: {formatBytes(overview.orphanContentBytes)}
                        </span>
                      </span>
                    )}
                    <span className="ml-auto">
                      {props.tr('Directory & config')}: {formatBytes(overview.directoryDbBytes)}
                    </span>
                  </div>
                </div>
              </section>

              {/* 2. Automatic Retention Policy (with live dry-run preview) */}
              <section className="rounded-[14px] bg-card p-5 space-y-4">
                <div className="space-y-1">
                  <h3 className="text-[14px] font-semibold text-ink">
                    {props.tr('Automatic retention policy')}
                  </h3>
                  <p className="text-[13px] text-muted">
                    {props.tr(
                      'Controls how long idle conversations stay mirrored on this server. Running conversations are always protected, and online computers automatically respect this policy.',
                    )}
                  </p>
                </div>

                <div className="space-y-2">
                  <span className="block text-xs font-medium text-secondary">
                    {props.tr('Keep idle conversations')}
                  </span>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {RETENTION_PRESETS.map((preset) => {
                      const active = !customDaysInput.trim() && retentionDays === preset.value;
                      return (
                        <button
                          key={preset.labelKey}
                          type="button"
                          disabled={isBusy}
                          onClick={() => {
                            setRetentionDays(preset.value);
                            setCustomDaysInput('');
                          }}
                          className={`h-10 rounded-lg px-3.5 text-[13px] font-medium transition-colors disabled:opacity-40 md:h-8 md:px-3 ${
                            active
                              ? 'bg-action text-on-action'
                              : 'bg-panel text-secondary hover:bg-card-raised hover:text-ink'
                          }`}
                        >
                          {props.tr(preset.labelKey)}
                        </button>
                      );
                    })}
                    <div className="flex items-center gap-1.5 pl-1">
                      <input
                        type="number"
                        min={1}
                        max={3650}
                        value={customDaysInput}
                        disabled={isBusy}
                        onChange={(e) => setCustomDaysInput(e.target.value)}
                        placeholder={props.tr('Custom days')}
                        aria-label={props.tr('Custom retention days')}
                        className="h-10 w-28 rounded-lg border border-line bg-canvas px-2.5 text-[13px] tabular-nums text-ink placeholder:text-muted/60 focus:border-accent focus:outline-none disabled:opacity-40 md:h-8"
                      />
                    </div>
                  </div>
                  {customDaysInvalid && (
                    <p className="text-xs text-danger">
                      {props.tr('Enter a whole number of days between 1 and 3650.')}
                    </p>
                  )}
                </div>

                <label className="flex cursor-pointer items-start justify-between gap-4 rounded-[10px] bg-panel px-3.5 py-3">
                  <div className="space-y-0.5">
                    <div className="flex items-center gap-2 text-[13px] font-medium text-ink">
                      <Archive className="h-3.5 w-3.5 text-muted" />
                      <span>{props.tr('Exclude archived conversations')}</span>
                      {overview.archivedSessions > 0 && (
                        <span className="rounded bg-card px-1.5 py-0.5 text-[11px] tabular-nums text-muted">
                          {overview.archivedSessions}
                        </span>
                      )}
                    </div>
                    <p className="text-xs text-muted">
                      {props.tr(
                        'Remove existing archived mirror copies and skip mirroring archived conversations.',
                      )}
                    </p>
                  </div>
                  <input
                    type="checkbox"
                    checked={excludeArchived}
                    disabled={isBusy}
                    onChange={(e) => setExcludeArchived(e.target.checked)}
                    className="mt-1 h-4 w-4 shrink-0 rounded accent-accent disabled:opacity-40"
                  />
                </label>

                {/* Live dry-run preview banner */}
                {policyDirty && !customDaysInvalid && (
                  <div className="rounded-[10px] bg-panel px-3.5 py-2.5 text-[13px] text-secondary">
                    {previewBusy ? (
                      <span className="text-muted">{props.tr('Calculating cleanup impact…')}</span>
                    ) : previewError ? (
                      <div className="flex flex-wrap items-center justify-between gap-2 text-danger">
                        <span>
                          {props.tr('Could not estimate cleanup impact.')} {previewError}
                        </span>
                        <button
                          type="button"
                          onClick={() => setPreviewRetry((n) => n + 1)}
                          className="rounded-md bg-card px-2.5 py-1 text-xs font-medium text-ink hover:bg-card-raised"
                        >
                          {props.tr('Retry')}
                        </button>
                      </div>
                    ) : preview ? (
                      <div className="space-y-1">
                        {preview.matchingSessions > 0 ? (
                          <p className="text-ink">
                            {props.tr(
                              'Saving will prune {sessions} idle conversations ({messages} messages, ~{size} content) and compact the database.',
                              {
                                sessions: preview.matchingSessions.toLocaleString(),
                                messages: preview.matchingMessages.toLocaleString(),
                                size: formatBytes(preview.estimatedContentBytes),
                              },
                            )}
                          </p>
                        ) : (
                          <p>
                            {props.tr(
                              'No existing conversations match for immediate removal; policy will apply going forward.',
                            )}
                          </p>
                        )}
                        {preview.protectedActiveSessions > 0 && (
                          <p className="text-xs text-muted">
                            {props.tr(
                              '{n} active conversation(s) are currently running or waiting and will be kept safe.',
                              { n: preview.protectedActiveSessions },
                            )}
                          </p>
                        )}
                      </div>
                    ) : null}
                  </div>
                )}

                <div className="flex items-center justify-end gap-2 pt-1">
                  {policyDirty && (
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => syncPolicyDraft(overview)}
                      className="h-10 rounded-lg px-3.5 text-[13px] font-medium text-secondary hover:bg-panel hover:text-ink disabled:opacity-40 md:h-8"
                    >
                      {props.tr('Reset')}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={!policyDirty || customDaysInvalid || isBusy || !previewReady}
                    onClick={() => void savePolicy()}
                    className="h-10 rounded-lg bg-action px-4 text-[13px] font-medium text-on-action hover:bg-action-hover disabled:opacity-40 md:h-8"
                  >
                    {savingPolicy
                      ? props.tr('Applying…')
                      : preview && preview.matchingSessions > 0
                        ? props.tr('Save & clean')
                        : props.tr('Save policy')}
                  </button>
                </div>
              </section>

              {/* 3. Storage by Computer */}
              <section className="space-y-2.5">
                <div className="flex items-center justify-between px-1">
                  <h3 className="text-[13px] font-medium text-muted">
                    {props.tr('Storage by computer')} · {overview.hosts.length}
                  </h3>
                </div>

                {overview.hosts.length === 0 ? (
                  <div className="rounded-[14px] bg-card px-5 py-8 text-center text-[13px] text-muted">
                    {props.tr('No computer mirrors stored yet.')}
                  </div>
                ) : (
                  <div className="divide-y divide-line/60 overflow-hidden rounded-[14px] bg-card">
                    {overview.hosts.map((host) => {
                      const isOrphanOrRevoked =
                        host.status === 'revoked' || host.status === 'orphan';
                      const sharePct =
                        host.contentBytes > 0
                          ? Math.max(2, (host.contentBytes / maxHostBytes) * 100)
                          : 0;
                      return (
                        <div
                          key={host.rootId}
                          className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5"
                        >
                          <div className="min-w-0 flex-1 space-y-1.5">
                            <div className="flex flex-wrap items-center gap-2">
                              <span
                                className={`h-2 w-2 shrink-0 rounded-full ${
                                  host.status === 'online'
                                    ? 'bg-success'
                                    : isOrphanOrRevoked
                                      ? 'bg-danger'
                                      : 'bg-muted/60'
                                }`}
                              />
                              <span className="truncate text-[14px] font-medium text-ink">
                                {host.displayName}
                              </span>
                              <span className="rounded-md bg-panel px-2 py-0.5 text-[11px] font-medium text-muted">
                                {host.status === 'online'
                                  ? props.tr('Online')
                                  : host.status === 'offline'
                                    ? props.tr('Offline')
                                    : host.status === 'revoked'
                                      ? props.tr('Revoked')
                                      : props.tr('Orphan')}
                              </span>
                              {host.mirrorPaused && !isOrphanOrRevoked && (
                                <span className="rounded-md bg-surface px-2 py-0.5 text-[11px] font-medium text-secondary">
                                  {props.tr('Mirroring paused')}
                                </span>
                              )}
                              {!host.mirrorPaused && host.mirrorState === 'hostDisabled' && (
                                <span className="rounded-md bg-surface px-2 py-0.5 text-[11px] font-medium text-muted">
                                  {props.tr('Off on computer')}
                                </span>
                              )}
                            </div>

                            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs tabular-nums text-muted">
                              <span className="font-medium text-secondary">
                                {formatBytes(host.contentBytes)}
                              </span>
                              <span>
                                {props.tr('{n} sessions', {
                                  n: host.sessionCount.toLocaleString(),
                                })}
                                {host.archivedSessionCount > 0
                                  ? ` (${props.tr('{n} archived', { n: host.archivedSessionCount })})`
                                  : ''}
                              </span>
                              <span>
                                {props.tr('{n} messages', {
                                  n: host.messageCount.toLocaleString(),
                                })}
                              </span>
                              <span>
                                {props.tr('Synced {time}', {
                                  time: formatRelative(host.lastSyncedAtMs, props.tr),
                                })}
                              </span>
                            </div>

                            {sharePct > 0 && (
                              <div className="h-1.5 w-full max-w-xs overflow-hidden rounded-full bg-surface">
                                <div
                                  style={{ width: `${sharePct}%` }}
                                  className={`h-full rounded-full ${
                                    isOrphanOrRevoked ? 'bg-danger/75' : 'bg-accent/80'
                                  }`}
                                />
                              </div>
                            )}
                          </div>

                          <div className="flex shrink-0 items-center gap-1.5">
                            {isOrphanOrRevoked ? (
                              <button
                                type="button"
                                disabled={isBusy}
                                onClick={() => {
                                  setConfirmError('');
                                  setConfirm({ kind: 'deleteHost', host });
                                }}
                                className="inline-flex h-11 items-center gap-1.5 rounded-lg px-3 text-xs font-medium text-danger transition-colors hover:bg-danger/10 disabled:opacity-40 md:h-8"
                              >
                                <Trash2 className="h-3.5 w-3.5" />
                                <span>{props.tr('Delete mirror')}</span>
                              </button>
                            ) : host.mirrorPaused ? (
                              <button
                                type="button"
                                disabled={isBusy}
                                onClick={() => void resumeHost(host)}
                                className="inline-flex h-11 items-center gap-1.5 rounded-lg bg-panel px-3 text-xs font-medium text-ink transition-colors hover:bg-card-raised disabled:opacity-40 md:h-8"
                              >
                                <Play className="h-3.5 w-3.5" />
                                <span>{props.tr('Resume mirroring')}</span>
                              </button>
                            ) : (
                              <button
                                type="button"
                                disabled={isBusy}
                                onClick={() => {
                                  setConfirmError('');
                                  setConfirm({ kind: 'pauseHost', host });
                                }}
                                className="inline-flex h-11 items-center gap-1.5 rounded-lg px-3 text-xs font-medium text-secondary transition-colors hover:bg-panel hover:text-ink disabled:opacity-40 md:h-8"
                              >
                                <Pause className="h-3.5 w-3.5" />
                                <span>{props.tr('Pause & clear')}</span>
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>

              {/* 4. Largest Mirrored Sessions */}
              {overview.largestSessions.length > 0 && (
                <section className="space-y-2.5">
                  <div className="flex items-center justify-between px-1">
                    <h3 className="text-[13px] font-medium text-muted">
                      {props.tr('Largest mirrored conversations')}
                    </h3>
                    <span className="text-xs text-muted">{props.tr('Top 20 by text size')}</span>
                  </div>

                  <div className="divide-y divide-line/60 overflow-hidden rounded-[14px] bg-card">
                    {overview.largestSessions.map((session) => (
                      <div
                        key={`${session.rootId}:${session.sessionId}`}
                        className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                      >
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <button
                              type="button"
                              onClick={() =>
                                props.onOpenSession(session.rootId, session.sessionId, session.kind)
                              }
                              className="group inline-flex min-w-0 max-w-full items-center gap-1.5 text-left text-[13.5px] font-medium text-ink hover:text-accent"
                            >
                              <span className="truncate">{session.title || session.sessionId}</span>
                              <ExternalLink className="h-3 w-3 shrink-0 opacity-0 transition-opacity group-hover:opacity-70" />
                            </button>
                            {session.archived && (
                              <span className="rounded bg-panel px-1.5 py-0.5 text-[11px] text-muted">
                                {props.tr('Archived')}
                              </span>
                            )}
                            {session.active && (
                              <span className="rounded bg-success/15 px-1.5 py-0.5 text-[11px] font-medium text-success">
                                {props.tr('Active')}
                              </span>
                            )}
                          </div>
                          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs tabular-nums text-muted">
                            <span className="font-medium text-secondary">
                              {formatBytes(session.contentBytes)}
                            </span>
                            <span>{session.hostDisplayName}</span>
                            <span>
                              {props.tr('{n} messages', {
                                n: session.messageCount.toLocaleString(),
                              })}
                            </span>
                            <span>{formatRelative(session.updatedAtMs, props.tr)}</span>
                          </div>
                        </div>

                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => {
                            setConfirmError('');
                            setConfirm({ kind: 'excludeSession', session });
                          }}
                          className="inline-flex h-11 shrink-0 items-center gap-1.5 rounded-lg px-3 text-xs font-medium text-muted transition-colors hover:bg-panel hover:text-danger disabled:opacity-40 md:h-8"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                          <span>{props.tr('Remove from mirror')}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                </section>
              )}

              {/* 5. Excluded Sessions Disclosure */}
              {overview.excludedSessions.length > 0 && (
                <section className="overflow-hidden rounded-[14px] bg-card">
                  <button
                    type="button"
                    onClick={() => setShowExcluded((v) => !v)}
                    className="flex w-full items-center justify-between px-4 py-3 text-left text-[13px] font-medium text-secondary hover:text-ink"
                  >
                    <span className="flex items-center gap-2">
                      {showExcluded ? (
                        <ChevronDown className="h-4 w-4 text-muted" />
                      ) : (
                        <ChevronRight className="h-4 w-4 text-muted" />
                      )}
                      <span>
                        {props.tr('Excluded conversations')} · {overview.excludedSessions.length}
                      </span>
                    </span>
                    <span className="text-xs text-muted">
                      {props.tr('Skipped by server mirror')}
                    </span>
                  </button>
                  {showExcluded && (
                    <div className="divide-y divide-line/60 border-t border-line/60">
                      {overview.excludedSessions.map((entry) => (
                        <div
                          key={`${entry.rootId}:${entry.sessionId}`}
                          className="flex items-center justify-between gap-3 px-4 py-2.5"
                        >
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-[13px] font-medium text-ink">
                              {entry.title || entry.sessionId}
                            </div>
                            <div className="text-xs text-muted">
                              {entry.hostDisplayName} ·{' '}
                              {formatRelative(entry.excludedAtMs, props.tr)}
                            </div>
                          </div>
                          <button
                            type="button"
                            disabled={isBusy}
                            onClick={() => void restoreSession(entry)}
                            className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-lg bg-panel px-3 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40 md:h-8"
                          >
                            <RotateCcw className="h-3.5 w-3.5" />
                            <span>{props.tr('Restore')}</span>
                          </button>
                        </div>
                      ))}
                    </div>
                  )}
                </section>
              )}
            </>
          )}
        </div>
      </div>

      {/* Destructive / cleanup confirmation dialog */}
      <ModalDialog
        open={Boolean(confirm)}
        onOpenChange={(open) => {
          if (!open && !isBusy) setConfirm(null);
        }}
        title={
          confirm?.kind === 'pauseHost'
            ? props.tr('Pause mirroring & clear {name}?', { name: confirm.host.displayName })
            : confirm?.kind === 'deleteHost'
              ? props.tr('Delete mirror data for {name}?', { name: confirm.host.displayName })
              : confirm?.kind === 'pruneOrphans'
                ? props.tr('Clean up {n} revoked computers?', { n: confirm.count })
                : confirm?.kind === 'excludeSession'
                  ? props.tr('Remove conversation from mirror?')
                  : ''
        }
        closeLabel={props.tr('Close')}
      >
        <div className="space-y-4">
          <p className="text-[13px] leading-relaxed text-secondary">
            {confirm?.kind === 'pauseHost'
              ? props.tr(
                  'This removes all {sessions} mirrored conversations ({size}) for {name} from this server and pauses future mirror sync so they are not re-uploaded. Local history on {name} is untouched, and you can resume mirroring anytime.',
                  {
                    sessions: confirm.host.sessionCount.toLocaleString(),
                    size: formatBytes(confirm.host.contentBytes),
                    name: confirm.host.displayName,
                  },
                )
              : confirm?.kind === 'deleteHost'
                ? props.tr(
                    'Permanently deletes {sessions} mirrored conversations ({size}) for this computer from the server and compacts the database.',
                    {
                      sessions: confirm.host.sessionCount.toLocaleString(),
                      size: formatBytes(confirm.host.contentBytes),
                    },
                  )
                : confirm?.kind === 'pruneOrphans'
                  ? props.tr(
                      'Permanently deletes residual mirror data ({size}) from {n} revoked or orphaned computers and compacts the database.',
                      {
                        size: formatBytes(confirm.bytes),
                        n: confirm.count,
                      },
                    )
                  : confirm?.kind === 'excludeSession'
                    ? props.tr(
                        'Removes "{title}" ({size}) from the server mirror and excludes it from future mirroring so it is not re-uploaded. Local history on {host} is untouched, and you can restore mirroring later.',
                        {
                          title: confirm.session.title || confirm.session.sessionId,
                          size: formatBytes(confirm.session.contentBytes),
                          host: confirm.session.hostDisplayName,
                        },
                      )
                    : ''}
          </p>

          {confirmError && (
            <div role="alert" className="rounded-lg bg-surface px-3 py-2 text-[13px] text-danger">
              {confirmError}
            </div>
          )}

          <div className="flex justify-end gap-2">
            <button
              type="button"
              autoFocus
              disabled={isBusy}
              onClick={() => setConfirm(null)}
              className="h-9 rounded-lg px-3.5 text-[13px] font-medium text-secondary hover:bg-surface hover:text-ink disabled:opacity-40"
            >
              {props.tr('Cancel')}
            </button>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => void runConfirmAction()}
              className="h-9 rounded-lg bg-danger px-4 text-[13px] font-medium text-white hover:opacity-90 disabled:opacity-40"
            >
              {actionBusy ? props.tr('Cleaning…') : props.tr('Confirm')}
            </button>
          </div>
        </div>
      </ModalDialog>
    </div>
  );
}
