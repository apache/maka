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

import { batch, cleanup, computed, signal, Text, View } from 'nsh';
import type { StoragePluginViewInput } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon, type IconName } from '../../../../products/maka/workbench/app/Icon';
import { SettingsSkeleton } from '../../../../products/maka/workbench/app/Loading';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
} from '../../../../products/maka/workbench/app/SettingsPage';
import {
  formatRelativeTime,
  formatStorageBytes,
} from '../../../../products/maka/workbench/app/storageSettingsState';
import { createText, errorText } from '../../../../products/maka/workbench/app/text';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  lookRadius,
  resolveButtonRecipe,
  resolveFocusRingStyle,
  resolveSheetStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  formatNoteUri,
  type NoteAssetInfo,
  type NotesListAssetsOutput,
  type PersonalNotesStore,
} from './store';

type AssetFilter = 'all' | 'unlinked' | 'images' | 'videos' | 'other';

type AssetConfirmRequest =
  | {
      kind: 'delete_selected';
      forceIds: readonly string[];
      unreferencedIds: readonly string[];
      totalBytes: number;
    }
  | { kind: 'delete_one'; asset: NoteAssetInfo; inLocalDraft: boolean };

const NOTE_ASSET_URI_RE = /note-asset:\/\/([A-Za-z0-9.]+)/g;

function extractDraftAssetIds(store: PersonalNotesStore): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const markdown of store.vault().allLiveMarkdowns()) {
    NOTE_ASSET_URI_RE.lastIndex = 0;
    let match: RegExpExecArray | null = NOTE_ASSET_URI_RE.exec(markdown);
    while (match) {
      if (match[1]) ids.add(match[1]);
      match = NOTE_ASSET_URI_RE.exec(markdown);
    }
  }
  return ids;
}

function assetKind(mime: string): 'image' | 'video' | 'other' {
  if (mime.startsWith('image/')) return 'image';
  if (mime.startsWith('video/')) return 'video';
  return 'other';
}

function assetIcon(mime: string): IconName {
  const kind = assetKind(mime);
  if (kind === 'image') return 'image';
  if (kind === 'video') return 'play';
  return 'file';
}

function compactAssetId(id: string): string {
  const dot = id.lastIndexOf('.');
  if (dot <= 12) return id;
  return `${id.slice(0, 12)}…${id.slice(dot)}`;
}

export function NotesStorageView(props: {
  store: PersonalNotesStore;
  input: StoragePluginViewInput;
}) {
  const data = signal<NotesListAssetsOutput | null>(null);
  const draftAssetIds = signal<ReadonlySet<string>>(extractDraftAssetIds(props.store));
  const selectedIds = signal<ReadonlySet<string>>(new Set());
  const loading = signal(true);
  const busy = signal(false);
  const error = createText();
  const filter = signal<AssetFilter>('all');
  const confirm = signal<AssetConfirmRequest | null>(null);
  const confirmError = createText();

  let alive = true;
  let seq = 0;
  cleanup(() => {
    alive = false;
    ++seq;
  });

  const isAssetReferenced = (asset: NoteAssetInfo): boolean =>
    asset.referencedBy.length > 0 || draftAssetIds().has(asset.id);

  const load = async (silent = false): Promise<boolean> => {
    const ticket = ++seq;
    if (!silent || !data()) loading.set(true);
    if (!silent) error.set('');
    try {
      const result = await props.store.listAssets();
      if (!alive || ticket !== seq) return false;
      const existing = new Set(result.assets.map((a) => a.id));
      const nextSelected = new Set<string>();
      for (const id of selectedIds()) {
        if (existing.has(id)) nextSelected.add(id);
      }
      batch(() => {
        data.set(result);
        draftAssetIds.set(extractDraftAssetIds(props.store));
        selectedIds.set(nextSelected);
        error.set('');
        loading.set(false);
      });
      return true;
    } catch (reason) {
      if (!alive || ticket !== seq) return false;
      batch(() => {
        draftAssetIds.set(extractDraftAssetIds(props.store));
        error.set(errorText(reason, 'Could not load note attachments.'));
        loading.set(false);
      });
      return false;
    }
  };

  void load(false);

  const toggleSelected = (id: string) => {
    const next = new Set(selectedIds());
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selectedIds.set(next);
  };

  const filteredAssets = computed(() => {
    const assets = data()?.assets ?? [];
    const current = filter();
    if (current === 'all') return assets;
    if (current === 'unlinked') return assets.filter((a) => !isAssetReferenced(a));
    if (current === 'images') return assets.filter((a) => assetKind(a.mimeType) === 'image');
    if (current === 'videos') return assets.filter((a) => assetKind(a.mimeType) === 'video');
    return assets.filter((a) => assetKind(a.mimeType) === 'other');
  });

  const stats = computed(() => {
    const assets = data()?.assets ?? [];
    let unlinked = 0;
    let unlinkedBytes = 0;
    let images = 0;
    let videos = 0;
    let other = 0;
    for (const asset of assets) {
      if (!isAssetReferenced(asset)) {
        unlinked += 1;
        unlinkedBytes += asset.byteLength;
      }
      const kind = assetKind(asset.mimeType);
      if (kind === 'image') images += 1;
      else if (kind === 'video') videos += 1;
      else other += 1;
    }
    return { all: assets.length, unlinked, unlinkedBytes, images, videos, other };
  });

  const openDeleteSelectedConfirm = () => {
    const assets = data()?.assets ?? [];
    const chosen = selectedIds();
    const forceIds: string[] = [];
    const unreferencedIds: string[] = [];
    let totalBytes = 0;
    for (const asset of assets) {
      if (!chosen.has(asset.id)) continue;
      totalBytes += asset.byteLength;
      if (isAssetReferenced(asset)) forceIds.push(asset.id);
      else unreferencedIds.push(asset.id);
    }
    if (forceIds.length === 0 && unreferencedIds.length === 0) return;
    confirmError.set('');
    confirm.set({ kind: 'delete_selected', forceIds, unreferencedIds, totalBytes });
  };

  const executeConfirm = () => {
    const req = confirm();
    if (!req || busy()) return;
    busy.set(true);
    confirmError.set('');
    void (async () => {
      try {
        const forceIds =
          req.kind === 'delete_selected'
            ? [...req.forceIds]
            : req.asset.referencedBy.length > 0 || req.inLocalDraft
              ? [req.asset.id]
              : [];
        const unreferencedIds =
          req.kind === 'delete_selected'
            ? [...req.unreferencedIds]
            : req.asset.referencedBy.length > 0 || req.inLocalDraft
              ? []
              : [req.asset.id];
        const requestedIds = [...forceIds, ...unreferencedIds];
        const deletedIds: string[] = [];
        let reclaimedBytes = 0;
        if (unreferencedIds.length > 0) {
          const out = await props.store.deleteAssets({
            ids: unreferencedIds,
            unreferencedOnly: true,
          });
          deletedIds.push(...out.deletedIds);
          reclaimedBytes += out.reclaimedBytes;
        }
        if (forceIds.length > 0) {
          const out = await props.store.deleteAssets({
            ids: forceIds,
            unreferencedOnly: false,
          });
          deletedIds.push(...out.deletedIds);
          reclaimedBytes += out.reclaimedBytes;
        }
        const res = { deletedIds, reclaimedBytes };
        if (!alive) return;
        confirm.set(null);
        const deletedSet = new Set(res.deletedIds);
        if (deletedSet.size > 0) {
          const remaining = new Set<string>();
          for (const id of selectedIds()) {
            if (!deletedSet.has(id)) remaining.add(id);
          }
          selectedIds.set(remaining);
        }
        const [refreshed] = await Promise.all([load(true), props.input.refreshOverview()]);
        if (!alive) return;
        const kept = requestedIds.length - res.deletedIds.length;
        if (res.deletedIds.length === 0) {
          toast.show({
            tone: 'info',
            message: tr(
              'No attachments were removed — they are now referenced by a personal note or already deleted.',
            ),
          });
        } else if (!refreshed) {
          toast.show({
            tone: 'info',
            message: tr(
              'Removed {count} attachment(s) · freed {size}, but the list could not be refreshed.',
              {
                count: res.deletedIds.length,
                size: formatStorageBytes(res.reclaimedBytes),
              },
            ),
          });
        } else if (kept > 0) {
          toast.show({
            tone: 'info',
            message: tr(
              'Removed {count} attachment(s) · freed {size} · {kept} newly referenced kept',
              {
                count: res.deletedIds.length,
                size: formatStorageBytes(res.reclaimedBytes),
                kept,
              },
            ),
          });
        } else {
          toast.show({
            tone: 'info',
            message: tr('Removed {count} attachment(s) · freed {size}', {
              count: res.deletedIds.length,
              size: formatStorageBytes(res.reclaimedBytes),
            }),
          });
        }
      } catch (reason) {
        if (alive) {
          confirmError.set(errorText(reason, 'Could not delete attachment.'));
          // Re-sync actual disk state in case earlier items in a batch succeeded before the error.
          void Promise.all([load(true), props.input.refreshOverview()]);
        }
      } finally {
        if (alive) busy.set(false);
      }
    })();
  };

  const theme = () => useResolvedTheme();
  const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
  const caption = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const body = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const primaryCheckBtn = () =>
    resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'panel' });
  const selectedQuietBtn = () =>
    resolveButtonRecipe(theme(), {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'panel',
      selected: true,
    });

  const filters: readonly { id: AssetFilter; label: () => string }[] = [
    { id: 'all', label: () => tr('All ({count})', { count: stats().all }) },
    { id: 'unlinked', label: () => tr('Unlinked ({count})', { count: stats().unlinked }) },
    { id: 'images', label: () => tr('Images ({count})', { count: stats().images }) },
    { id: 'videos', label: () => tr('Videos ({count})', { count: stats().videos }) },
    { id: 'other', label: () => tr('Other ({count})', { count: stats().other }) },
  ];

  return (
    <>
      <If
        when={data()}
        else={
          <SettingsBody>
            <If
              when={loading()}
              else={<SettingsProblem message={error()} retry={() => void load(false)} />}
            >
              <SettingsSkeleton padded={false} rows={4} label={tr('Scanning note attachments…')} />
            </If>
          </SettingsBody>
        }
      >
        <SettingsBody>
          <If when={error().length > 0}>
            <SettingsProblem message={error()} retry={() => void load(false)} />
          </If>

          <View style={{ ...resolveSheetStyle(theme(), { radius: 12 }), padding: 16, gap: 12 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                flexWrap: 'wrap',
                gap: 10,
              }}
            >
              <View style={{ gap: 2, flexShrink: 1 }}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.title,
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: theme().surfaces.sheet.foregrounds.text,
                  }}
                >
                  {formatStorageBytes(data()!.totalBytes)}
                </Text>
                <Text style={{ ...caption(), color: theme().surfaces.sheet.foregrounds.muted }}>
                  {stats().unlinked > 0
                    ? tr('{count} attachments · {unlinked} not in personal notes ({size})', {
                        count: data()!.assets.length,
                        unlinked: stats().unlinked,
                        size: formatStorageBytes(stats().unlinkedBytes),
                      })
                    : tr('{count} attachments · all in personal notes', {
                        count: data()!.assets.length,
                      })}
                </Text>
                <Text style={{ ...caption(), color: theme().surfaces.sheet.foregrounds.muted }}>
                  {tr(
                    'Only saved personal notes and local drafts are checked. Workspace Markdown files are not scanned.',
                  )}
                </Text>
              </View>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <SettingsButton
                  label={tr('Refresh')}
                  disabled={busy() || loading()}
                  onPress={() => void load(false)}
                />
                <If when={selectedIds().size > 0}>
                  <SettingsButton
                    label={tr('Clear selection')}
                    disabled={busy()}
                    onPress={() => selectedIds.set(new Set())}
                  />
                  <SettingsButton
                    label={tr('Delete selected ({count})', { count: selectedIds().size })}
                    tone="danger"
                    disabled={busy()}
                    onPress={openDeleteSelectedConfirm}
                  />
                </If>
              </View>
            </View>
          </View>

          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
            <Each of={filters} key={(item) => item.id}>
              {(item) => {
                const active = () => filter() === item().id;
                return (
                  <Button
                    emphasis="quiet"
                    surface="panel"
                    size="sm"
                    selected={active()}
                    focusStyle={resolveFocusRingStyle(theme())}
                    onPress={() => filter.set(item().id)}
                    style={{
                      minHeight: 0,
                      paddingHorizontal: 10,
                      paddingVertical: 5,
                      borderRadius: r(PILL),
                      borderWidth: 1,
                      borderColor: active() ? theme().colors.accent : theme().colors.line,
                    }}
                  >
                    <Text
                      style={{
                        ...caption(),
                        fontWeight: active() ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
                        color: active()
                          ? selectedQuietBtn().foregroundColor
                          : theme().surfaces.panel.foregrounds.muted,
                      }}
                    >
                      {item().label()}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </View>

          <If
            when={filteredAssets().length > 0}
            else={
              <View
                style={{
                  ...resolveSheetStyle(theme(), { radius: 12 }),
                  padding: 20,
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <Text style={{ ...body(), color: theme().surfaces.sheet.foregrounds.muted }}>
                  {data()!.assets.length === 0
                    ? tr('No note attachments stored yet.')
                    : tr('No attachments match this filter.')}
                </Text>
              </View>
            }
          >
            <SettingsSection>
              <Each of={filteredAssets()} key={(asset) => asset.id}>
                {(asset, index) => {
                  const inDraft = () => draftAssetIds().has(asset().id);
                  const unlinked = () => !isAssetReferenced(asset());
                  const checked = () => selectedIds().has(asset().id);
                  const subtitle = () => {
                    const parts = [asset().mimeType, formatRelativeTime(asset().updatedAt)];
                    if (unlinked()) parts.push(tr('Not in personal notes'));
                    return parts.join(' · ');
                  };
                  return (
                    <View
                      style={{
                        borderTopWidth: index() > 0 ? 1 : 0,
                        borderTopColor: theme().colors.line,
                      }}
                    >
                      <SettingsRow
                        leading={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                            <Button
                              emphasis={checked() ? 'primary' : 'quiet'}
                              surface="panel"
                              size="sm"
                              focusStyle={resolveFocusRingStyle(theme())}
                              onPress={() => toggleSelected(asset().id)}
                              accessibilityLabel={tr('Select attachment')}
                              style={{
                                minHeight: 0,
                                paddingHorizontal: 0,
                                paddingVertical: 0,
                                width: 18,
                                height: 18,
                                borderRadius: r(4),
                                borderWidth: 1,
                                borderColor: checked()
                                  ? theme().colors.accent
                                  : theme().colors.line,
                                alignItems: 'center',
                                justifyContent: 'center',
                              }}
                            >
                              <If when={checked()}>
                                <Icon name="check" size={12} color={primaryCheckBtn().iconColor} />
                              </If>
                            </Button>
                            <Icon
                              name={assetIcon(asset().mimeType)}
                              size={16}
                              color={theme().surfaces.panel.foregrounds.muted}
                            />
                          </View>
                        }
                        label={compactAssetId(asset().id)}
                        description={subtitle()}
                        trailing={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                            <Text
                              style={{
                                ...body(),
                                fontWeight: FONT_WEIGHTS.medium,
                                color: theme().surfaces.panel.foregrounds.text,
                              }}
                            >
                              {formatStorageBytes(asset().byteLength)}
                            </Text>
                            <SettingsButton
                              label={tr('Delete')}
                              tone="danger"
                              disabled={busy()}
                              onPress={() => {
                                confirmError.set('');
                                confirm.set({
                                  kind: 'delete_one',
                                  asset: asset(),
                                  inLocalDraft: inDraft(),
                                });
                              }}
                            />
                          </View>
                        }
                      />
                      <If when={asset().referencedBy.length > 0 || inDraft()}>
                        <View
                          style={{
                            flexDirection: 'row',
                            flexWrap: 'wrap',
                            alignItems: 'center',
                            gap: 6,
                            paddingLeft: 42,
                            paddingRight: 16,
                            paddingBottom: 10,
                          }}
                        >
                          <If when={asset().referencedBy.length > 0}>
                            <Text
                              style={{
                                ...caption(),
                                color: theme().surfaces.panel.foregrounds.muted,
                              }}
                            >
                              {tr('Used in:')}
                            </Text>
                            <Each of={asset().referencedBy} key={(ref) => ref.id}>
                              {(ref) => (
                                <If
                                  when={Boolean(props.input.openStageUri)}
                                  else={
                                    <View
                                      style={{
                                        paddingHorizontal: 8,
                                        paddingVertical: 2,
                                        borderRadius: r(PILL),
                                        borderWidth: 1,
                                        borderColor: theme().colors.line,
                                      }}
                                    >
                                      <Text
                                        style={{
                                          ...caption(),
                                          color: theme().surfaces.panel.foregrounds.secondary,
                                        }}
                                      >
                                        {ref().title}
                                      </Text>
                                    </View>
                                  }
                                >
                                  <Button
                                    emphasis="subtle"
                                    surface="panel"
                                    size="sm"
                                    focusStyle={resolveFocusRingStyle(theme())}
                                    onPress={() => {
                                      props.input.openStageUri?.(formatNoteUri(ref().id));
                                    }}
                                    style={{
                                      minHeight: 0,
                                      paddingHorizontal: 8,
                                      paddingVertical: 2,
                                      borderRadius: r(PILL),
                                      borderWidth: 1,
                                      borderColor: theme().colors.line,
                                    }}
                                  >
                                    <Text
                                      style={{
                                        ...caption(),
                                        color: theme().surfaces.panel.foregrounds.accentText,
                                      }}
                                    >
                                      {ref().title}
                                    </Text>
                                  </Button>
                                </If>
                              )}
                            </Each>
                          </If>
                          <If when={inDraft()}>
                            <View
                              style={{
                                paddingHorizontal: 8,
                                paddingVertical: 2,
                                borderRadius: r(PILL),
                                borderWidth: 1,
                                borderColor: theme().colors.line,
                                backgroundColor: theme().surfaces.panel.states.hover,
                              }}
                            >
                              <Text
                                style={{
                                  ...caption(),
                                  color: theme().surfaces.panel.foregrounds.muted,
                                }}
                              >
                                {tr('In unsaved draft')}
                              </Text>
                            </View>
                          </If>
                        </View>
                      </If>
                    </View>
                  );
                }}
              </Each>
            </SettingsSection>
          </If>
        </SettingsBody>
      </If>

      <If when={confirm() !== null}>
        <AssetConfirmDialog
          request={confirm()!}
          error={confirmError()}
          busy={busy()}
          onConfirm={executeConfirm}
          onCancel={() => {
            if (!busy()) confirm.set(null);
          }}
        />
      </If>
    </>
  );
}

function AssetConfirmDialog(props: {
  request: AssetConfirmRequest;
  error: string;
  busy: boolean;
  onConfirm(): void;
  onCancel(): void;
}) {
  const copy = () => {
    const req = props.request;
    if (req.kind === 'delete_selected') {
      const totalCount = req.forceIds.length + req.unreferencedIds.length;
      if (req.forceIds.length > 0) {
        return {
          title: tr('Delete referenced attachments?'),
          body: tr(
            '{referenced} of {count} selected attachment(s) ({size}) are still referenced by personal notes or local drafts. Deleting them will break embedded images or videos.',
            {
              referenced: req.forceIds.length,
              count: totalCount,
              size: formatStorageBytes(req.totalBytes),
            },
          ),
          confirmLabel: tr('Delete anyway'),
        };
      }
      return {
        title: tr('Delete selected attachments?'),
        body: tr(
          'Permanently delete {count} selected attachment(s) ({size}). Only saved personal notes and local drafts are checked — workspace Markdown files are not scanned.',
          { count: totalCount, size: formatStorageBytes(req.totalBytes) },
        ),
        confirmLabel: tr('Delete selected'),
      };
    }
    if (req.asset.referencedBy.length > 0 || req.inLocalDraft) {
      return {
        title: tr('Delete referenced attachment?'),
        body: tr(
          'This file ({size}) is still referenced by personal notes or a local draft. Deleting it will break embedded images or videos in those notes.',
          {
            size: formatStorageBytes(req.asset.byteLength),
          },
        ),
        confirmLabel: tr('Delete anyway'),
      };
    }
    return {
      title: tr('Delete attachment?'),
      body: tr(
        'Permanently delete this attachment ({size}). Only saved personal notes and local drafts are checked — workspace Markdown files are not scanned.',
        {
          size: formatStorageBytes(req.asset.byteLength),
        },
      ),
      confirmLabel: tr('Delete'),
    };
  };
  const c = () => copy();
  return (
    <SettingsConfirm
      title={c().title}
      body={c().body}
      error={props.error}
      confirm={c().confirmLabel}
      destructive
      disabled={props.busy}
      onConfirm={props.onConfirm}
      onCancel={props.onCancel}
    />
  );
}
