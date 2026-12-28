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

import { batch, cleanup, effect, signal, View } from 'nsh';
import { tr } from '../../../workbench/app/locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsFormFooter,
  SettingsLede,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
} from '../../../workbench/app/SettingsPage';
import { toast } from '../../../workbench/app/toastStore';
import { shouldHydrateStoragePolicyDraft } from '../lib/adminViewState';
import type {
  HostStorageSummary,
  StorageActionResult,
  StorageOverview,
  StoragePolicyPreview,
} from '../lib/api';
import { webHostRuntime } from '../webHost';

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

type ConfirmAction =
  | { kind: 'pause_clear'; host: HostStorageSummary }
  | { kind: 'delete_host'; host: HostStorageSummary }
  | { kind: 'prune_orphans'; count: number; bytes: number };

const RETENTION_CHOICES = [
  { value: 'forever', title: () => tr('Forever') },
  { value: '7', title: () => tr('7d') },
  { value: '30', title: () => tr('30d') },
  { value: '90', title: () => tr('90d') },
  { value: '365', title: () => tr('1y') },
] as const;

export function StorageView() {
  const overview = signal<StorageOverview | null>(null);
  const loading = signal(false);
  const busy = signal(false);
  const error = signal('');

  // Policy draft state (dirty only when different from overview().policy)
  const draftRetention = signal<string>('forever');
  const draftExcludeArchived = signal(false);

  // Dry-run policy preview state (only fetched when policy draft is dirty)
  const preview = signal<StoragePolicyPreview | null>(null);
  const previewLoading = signal(false);
  const previewError = signal('');

  // Destructive confirmation state
  const pendingConfirm = signal<ConfirmAction | null>(null);
  const confirmError = signal('');

  let alive = true;
  let loadSeq = 0;
  let previewSeq = 0;
  cleanup(() => {
    alive = false;
    loadSeq += 1;
    previewSeq += 1;
  });

  const syncDraftFromOverview = (data: StorageOverview) => {
    draftRetention.set(
      data.policy.retentionDays === null ? 'forever' : String(data.policy.retentionDays),
    );
    draftExcludeArchived.set(Boolean(data.policy.excludeArchived));
  };

  const load = async (options?: { resetDraft?: boolean }) => {
    const api = webHostRuntime.apiClient();
    if (!api) return;
    const seq = ++loadSeq;
    loading.set(true);
    error.set('');
    try {
      const data = await api.storageOverview();
      if (!alive || seq !== loadSeq) return;
      const shouldHydrate = shouldHydrateStoragePolicyDraft({
        hasOverview: overview() !== null,
        policyDirty: policyDirty(),
        resetDraft: options?.resetDraft,
      });
      batch(() => {
        overview.set(data);
        if (shouldHydrate) {
          syncDraftFromOverview(data);
        }
      });
    } catch (cause) {
      if (alive && seq === loadSeq) {
        error.set(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (alive && seq === loadSeq) loading.set(false);
    }
  };

  void load();

  const parsedRetentionDays = (): number | null => {
    const val = draftRetention();
    if (val === 'forever') return null;
    const n = Number.parseInt(val, 10);
    return Number.isFinite(n) && n > 0 ? n : null;
  };

  const policyDirty = (): boolean => {
    const data = overview();
    if (!data) return false;
    return (
      parsedRetentionDays() !== data.policy.retentionDays ||
      draftExcludeArchived() !== Boolean(data.policy.excludeArchived)
    );
  };

  // Automatically preview pruning impact whenever the admin edits the retention policy.
  effect(() => {
    const dirty = policyDirty();
    const retentionDays = parsedRetentionDays();
    const excludeArchived = draftExcludeArchived();
    const seq = ++previewSeq;
    if (!dirty) {
      preview.set(null);
      previewError.set('');
      previewLoading.set(false);
      return;
    }
    const api = webHostRuntime.apiClient();
    if (!api) return;
    previewLoading.set(true);
    previewError.set('');
    void api
      .storagePolicyPreview({ retentionDays, excludeArchived })
      .then((res) => {
        if (!alive || seq !== previewSeq) return;
        preview.set(res);
      })
      .catch((cause) => {
        if (!alive || seq !== previewSeq) return;
        preview.set(null);
        previewError.set(
          cause instanceof Error ? cause.message : tr('Could not estimate cleanup impact.'),
        );
      })
      .finally(() => {
        if (alive && seq === previewSeq) previewLoading.set(false);
      });
  });

  const notifyActionResult = (label: string, res: StorageActionResult) => {
    const detail =
      res.reclaimedBytes > 0
        ? ` · ${tr('freed {size} ({before} → {after})', {
            size: formatBytes(res.reclaimedBytes),
            before: formatBytes(res.bytesBefore),
            after: formatBytes(res.bytesAfter),
          })}`
        : '';
    toast.show({
      id: 'web.storage.action',
      tone: 'info',
      message: `${label}${detail}`,
    });
  };

  const applyPolicy = async () => {
    const api = webHostRuntime.apiClient();
    if (!api || busy() || !policyDirty() || previewLoading()) return;
    busy.set(true);
    error.set('');
    try {
      const res = await api.storageUpdatePolicy({
        retentionDays: parsedRetentionDays(),
        excludeArchived: draftExcludeArchived(),
        compact: true,
      });
      if (!alive) return;
      notifyActionResult(tr('Storage policy saved'), res);
      await load({ resetDraft: true });
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const resumeHost = async (host: HostStorageSummary) => {
    const api = webHostRuntime.apiClient();
    if (!api || busy()) return;
    busy.set(true);
    error.set('');
    try {
      await api.storageSetHostPause(host.rootId, { paused: false });
      if (!alive) return;
      toast.show({
        id: 'web.storage.resume',
        tone: 'info',
        message: tr('Resumed mirroring for {name}', { name: host.displayName || host.rootId }),
      });
      await load();
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const compactDb = async () => {
    const api = webHostRuntime.apiClient();
    if (!api || busy()) return;
    busy.set(true);
    error.set('');
    try {
      const res = await api.storageCompact();
      if (!alive) return;
      notifyActionResult(tr('Database compacted'), res);
      await load();
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const executeConfirm = async () => {
    const action = pendingConfirm();
    const api = webHostRuntime.apiClient();
    if (!action || !api || busy()) return;
    busy.set(true);
    confirmError.set('');
    try {
      if (action.kind === 'pause_clear') {
        const res = await api.storageSetHostPause(action.host.rootId, {
          paused: true,
          purgeExisting: true,
          compact: true,
        });
        if (!alive) return;
        notifyActionResult(
          tr('Paused & cleared {name}', {
            name: action.host.displayName || action.host.rootId,
          }),
          res,
        );
      } else if (action.kind === 'delete_host') {
        const res = await api.storageDeleteHost(action.host.rootId, true);
        if (!alive) return;
        notifyActionResult(
          tr('Deleted mirror for {name}', {
            name: action.host.displayName || action.host.rootId,
          }),
          res,
        );
      } else {
        const res = await api.storagePruneOrphans(true);
        if (!alive) return;
        notifyActionResult(tr('Cleaned revoked computers'), res);
      }
      pendingConfirm.set(null);
      await load();
    } catch (cause) {
      if (alive) confirmError.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const previewNote = (): string | undefined => {
    if (!policyDirty()) return undefined;
    if (previewLoading()) return tr('Calculating cleanup impact…');
    if (previewError()) return previewError();
    const p = preview();
    if (!p) return undefined;
    if (p.matchingSessions === 0) {
      return tr(
        'No existing conversations match for immediate removal; policy will apply going forward.',
      );
    }
    return tr(
      'Saving will prune {sessions} idle conversations ({messages} messages, ~{size} content) and compact the database.',
      {
        sessions: p.matchingSessions,
        messages: p.matchingMessages,
        size: formatBytes(p.estimatedContentBytes),
      },
    );
  };

  const confirmDialogProps = () => {
    const action = pendingConfirm();
    if (!action) return null;
    if (action.kind === 'pause_clear') {
      const name = action.host.displayName || action.host.rootId.slice(0, 12);
      return {
        title: tr('Pause mirroring & clear {name}?', { name }),
        body: tr(
          'This removes all {sessions} mirrored conversations ({size}) for {name} from this server and pauses future mirror sync so they are not re-uploaded. Local history on {name} is untouched, and you can resume mirroring anytime.',
          {
            sessions: action.host.sessionCount,
            size: formatBytes(action.host.contentBytes),
            name,
          },
        ),
        confirm: busy() ? tr('Applying…') : tr('Pause & clear'),
      };
    }
    if (action.kind === 'delete_host') {
      const name = action.host.displayName || action.host.rootId.slice(0, 12);
      return {
        title: tr('Delete mirror data for {name}?', { name }),
        body: tr(
          'Permanently deletes {sessions} mirrored conversations ({size}) for this computer from the server and compacts the database.',
          {
            sessions: action.host.sessionCount,
            size: formatBytes(action.host.contentBytes),
          },
        ),
        confirm: busy() ? tr('Cleaning…') : tr('Delete mirror'),
      };
    }
    return {
      title: tr('Clean up {n} revoked computers?', { n: action.count }),
      body: tr(
        'Permanently deletes residual mirror data ({size}) from {n} revoked or orphaned computers and compacts the database.',
        {
          size: formatBytes(action.bytes),
          n: action.count,
        },
      ),
      confirm: busy() ? tr('Cleaning…') : tr('Clean {n} revoked', { n: action.count }),
    };
  };

  return (
    <SettingsBody
      accessibilityLabel={tr('Storage')}
      footerShown={policyDirty()}
      footer={
        <SettingsFormFooter
          section={tr('Storage')}
          saveLabel={
            (preview()?.matchingSessions ?? 0) > 0 ? tr('Save & clean') : tr('Save policy')
          }
          canSave={policyDirty() && !busy() && !previewLoading() && !previewError()}
          busy={busy()}
          discard={() => {
            const data = overview();
            if (data) syncDraftFromOverview(data);
          }}
          save={() => void applyPolicy()}
        />
      }
    >
      <SettingsLede>
        {tr(
          'Server storage only holds offline mirror copies and search indexes. Cleaning space here never deletes local conversations on your computers.',
        )}
      </SettingsLede>

      <If when={Boolean(error())}>
        <SettingsProblem message={error()} retry={() => void load()} />
      </If>

      <If when={loading() && overview() === null && !error()}>
        <SettingsSection title={tr('Storage')}>
          <SettingsRow label={tr('Loading…')} tone="muted" />
        </SettingsSection>
      </If>

      <If when={overview() !== null}>
        <SettingsSection title={tr('Storage')}>
          <SettingsRow
            label={tr('Mirror database on disk')}
            description={tr('{sessions} sessions · {messages} messages', {
              sessions: overview()!.totalSessions,
              messages: overview()!.totalMessages,
            })}
            trailing={
              <SettingsButton
                label={
                  overview()!.mirrorReclaimableBytes > 0
                    ? tr('Compact · Reclaim {size}', {
                        size: formatBytes(overview()!.mirrorReclaimableBytes),
                      })
                    : tr('Compact database')
                }
                disabled={busy() || loading()}
                onPress={() => void compactDb()}
              />
            }
            status={formatBytes(overview()!.mirrorDbBytes)}
          />
          <SettingsRow
            label={tr('Active mirror data')}
            description={formatBytes(overview()!.totalContentBytes)}
          />
          <If when={overview()!.mirrorReclaimableBytes > 0}>
            <SettingsRow
              label={tr('Reclaimable free space')}
              description={formatBytes(overview()!.mirrorReclaimableBytes)}
            />
          </If>
          <If when={overview()!.orphanHostCount > 0}>
            <SettingsRow
              label={tr('Revoked & orphan data')}
              description={`${overview()!.orphanHostCount} · ${tr('{n} sessions', { n: overview()!.orphanSessions })} · ${formatBytes(overview()!.orphanContentBytes)}`}
              trailing={
                <SettingsButton
                  label={tr('Clean {n} revoked', { n: overview()!.orphanHostCount })}
                  tone="danger"
                  disabled={busy()}
                  onPress={() => {
                    confirmError.set('');
                    pendingConfirm.set({
                      kind: 'prune_orphans',
                      count: overview()!.orphanHostCount,
                      bytes: overview()!.orphanContentBytes,
                    });
                  }}
                />
              }
            />
          </If>
        </SettingsSection>

        <SettingsSection
          title={tr('Automatic retention policy')}
          subtitle={tr(
            'Controls how long idle conversations stay mirrored on this server. Running conversations are always protected, and online computers automatically respect this policy.',
          )}
          note={previewNote()}
          noteWarns={Boolean(previewError()) || (preview()?.matchingSessions ?? 0) > 0}
        >
          <SettingsSegmented
            label={tr('Keep idle conversations')}
            value={draftRetention()}
            choices={RETENTION_CHOICES.map((c) => ({ value: c.value, title: c.title() }))}
            disabled={busy()}
            change={(value) => draftRetention.set(value)}
          />
          <SettingsSwitch
            label={tr('Exclude archived conversations')}
            description={tr(
              'Remove existing archived mirror copies and skip mirroring archived conversations.',
            )}
            checked={draftExcludeArchived()}
            disabled={busy()}
            onPress={() => draftExcludeArchived.set(!draftExcludeArchived())}
          />
        </SettingsSection>

        <SettingsSection title={tr('Storage by computer')}>
          <If
            when={overview()!.hosts.length > 0}
            else={<SettingsRow label={tr('No computer mirrors stored yet.')} tone="muted" />}
          >
            <Each of={overview()!.hosts} key={(h) => h.rootId}>
              {(host) => {
                const name = () => host().displayName || host().rootId.slice(0, 12);
                const isOrphanOrRevoked = () =>
                  host().status === 'revoked' || host().status === 'orphan';
                const detailText = () => {
                  const base = `${tr('{sessions} sessions · {messages} messages', {
                    sessions: host().sessionCount,
                    messages: host().messageCount,
                  })} · ${formatBytes(host().contentBytes)}`;
                  if (host().mirrorPaused) return `${tr('Mirroring paused')} · ${base}`;
                  if (host().status === 'revoked') return `${tr('Revoked')} · ${base}`;
                  if (host().status === 'orphan') return `${tr('Orphan')} · ${base}`;
                  return base;
                };
                return (
                  <SettingsRow
                    label={name()}
                    strongLabel
                    description={detailText()}
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <If
                          when={isOrphanOrRevoked()}
                          else={
                            <If
                              when={host().mirrorPaused}
                              else={
                                <SettingsButton
                                  label={tr('Pause & clear')}
                                  disabled={busy()}
                                  onPress={() => {
                                    confirmError.set('');
                                    pendingConfirm.set({ kind: 'pause_clear', host: host() });
                                  }}
                                />
                              }
                            >
                              <SettingsButton
                                label={tr('Resume mirroring')}
                                disabled={busy()}
                                onPress={() => void resumeHost(host())}
                              />
                            </If>
                          }
                        >
                          <SettingsButton
                            label={tr('Delete mirror')}
                            tone="danger"
                            disabled={busy()}
                            onPress={() => {
                              confirmError.set('');
                              pendingConfirm.set({ kind: 'delete_host', host: host() });
                            }}
                          />
                        </If>
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </If>
        </SettingsSection>
      </If>

      <If when={confirmDialogProps() !== null}>
        <SettingsConfirm
          title={confirmDialogProps()!.title}
          body={confirmDialogProps()!.body}
          error={confirmError() || undefined}
          confirm={confirmDialogProps()!.confirm}
          destructive
          disabled={busy()}
          onConfirm={() => void executeConfirm()}
          onCancel={() => {
            if (!busy()) pendingConfirm.set(null);
          }}
        />
      </If>
    </SettingsBody>
  );
}
