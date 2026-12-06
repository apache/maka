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
  C,
  bodyTextStyle,
  captionTextStyle,
  fontSizes,
  fontWeights,
  quietFocusStyle,
  radius,
  sheetStyle,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import type { NoteAssetInfo, NotesListAssetsOutput, PersonalNotesStore } from './store';

type AssetFilter = 'all' | 'unused' | 'images' | 'videos' | 'other';

type AssetConfirmRequest =
  | { kind: 'clean_unused'; count: number; bytes: number }
  | { kind: 'delete_one'; asset: NoteAssetInfo };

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

  const load = async (silent = false) => {
    const ticket = ++seq;
    if (!silent || !data()) loading.set(true);
    if (!silent) error.set('');
    try {
      const result = await props.store.listAssets();
      if (!alive || ticket !== seq) return;
      batch(() => {
        data.set(result);
        error.set('');
        loading.set(false);
      });
    } catch (reason) {
      if (!alive || ticket !== seq) return;
      batch(() => {
        error.set(errorText(reason, 'Could not load note attachments.'));
        loading.set(false);
      });
    }
  };

  void load(false);

  const filteredAssets = computed(() => {
    const assets = data()?.assets ?? [];
    const current = filter();
    if (current === 'all') return assets;
    if (current === 'unused') return assets.filter((a) => a.referencedBy.length === 0);
    if (current === 'images') return assets.filter((a) => assetKind(a.mimeType) === 'image');
    if (current === 'videos') return assets.filter((a) => assetKind(a.mimeType) === 'video');
    return assets.filter((a) => assetKind(a.mimeType) === 'other');
  });

  const counts = computed(() => {
    const assets = data()?.assets ?? [];
    let unused = 0;
    let images = 0;
    let videos = 0;
    let other = 0;
    for (const asset of assets) {
      if (asset.referencedBy.length === 0) unused += 1;
      const kind = assetKind(asset.mimeType);
      if (kind === 'image') images += 1;
      else if (kind === 'video') videos += 1;
      else other += 1;
    }
    return { all: assets.length, unused, images, videos, other };
  });

  const executeConfirm = () => {
    const req = confirm();
    if (!req || busy()) return;
    busy.set(true);
    confirmError.set('');
    void (async () => {
      try {
        const res =
          req.kind === 'clean_unused'
            ? await props.store.deleteAssets({ unreferencedOnly: true })
            : await props.store.deleteAssets({ ids: [req.asset.id] });
        if (!alive) return;
        confirm.set(null);
        await Promise.all([load(true), props.input.refreshOverview()]);
        if (!alive) return;
        if (res.deletedIds.length > 0) {
          toast.show({
            tone: 'info',
            message: tr('Removed {count} attachment(s) · freed {size}', {
              count: res.deletedIds.length,
              size: formatStorageBytes(res.reclaimedBytes),
            }),
          });
        } else {
          toast.show({ tone: 'info', message: tr('No unused attachments to remove.') });
        }
      } catch (reason) {
        if (alive) {
          confirmError.set(errorText(reason, 'Could not delete attachment.'));
        }
      } finally {
        if (alive) busy.set(false);
      }
    })();
  };

  const filters: readonly { id: AssetFilter; label: () => string }[] = [
    { id: 'all', label: () => tr('All ({count})', { count: counts().all }) },
    { id: 'unused', label: () => tr('Unused ({count})', { count: counts().unused }) },
    { id: 'images', label: () => tr('Images ({count})', { count: counts().images }) },
    { id: 'videos', label: () => tr('Videos ({count})', { count: counts().videos }) },
    { id: 'other', label: () => tr('Other ({count})', { count: counts().other }) },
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
          <View style={{ ...sheetStyle(12), padding: 16, gap: 12 }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                flexWrap: 'wrap',
                gap: 10,
              }}
            >
              <View style={{ gap: 2 }}>
                <Text
                  style={{
                    fontSize: fontSizes.title,
                    fontWeight: fontWeights.semibold,
                    color: C.text,
                  }}
                >
                  {formatStorageBytes(data()!.totalBytes)}
                </Text>
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {data()!.unreferencedCount > 0
                    ? tr('{count} attachments · {unused} unused ({size})', {
                        count: data()!.assets.length,
                        unused: data()!.unreferencedCount,
                        size: formatStorageBytes(data()!.unreferencedBytes),
                      })
                    : tr('{count} attachments · all referenced', {
                        count: data()!.assets.length,
                      })}
                </Text>
              </View>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <SettingsButton
                  label={tr('Refresh')}
                  disabled={busy() || loading()}
                  onPress={() => void load(false)}
                />
                <SettingsButton
                  label={tr('Clean unused')}
                  tone="danger"
                  disabled={busy() || data()!.unreferencedCount === 0}
                  onPress={() => {
                    confirmError.set('');
                    confirm.set({
                      kind: 'clean_unused',
                      count: data()!.unreferencedCount,
                      bytes: data()!.unreferencedBytes,
                    });
                  }}
                />
              </View>
            </View>
          </View>

          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
            <Each of={filters} key={(item) => item.id}>
              {(item) => {
                const active = () => filter() === item().id;
                return (
                  <Button
                    focusStyle={quietFocusStyle()}
                    onPress={() => filter.set(item().id)}
                    style={{
                      paddingHorizontal: 10,
                      paddingVertical: 5,
                      borderRadius: radius(999),
                      borderWidth: 1,
                      borderColor: active() ? C.accent : C.line,
                      backgroundColor: active() ? stateLayer('selected') : 'transparent',
                    }}
                  >
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: active() ? fontWeights.medium : fontWeights.regular,
                        color: active() ? C.text : C.secondary,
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
              <View style={{ ...sheetStyle(12), padding: 20, alignItems: 'center' }}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {data()!.assets.length === 0
                    ? tr('No note attachments stored yet')
                    : tr('No attachments match this filter')}
                </Text>
              </View>
            }
          >
            <SettingsSection title={tr('Attachments')}>
              <Each of={filteredAssets()} key={(asset) => asset.id}>
                {(asset, index) => {
                  const unused = () => asset().referencedBy.length === 0;
                  const metaLine = () => {
                    const parts = [asset().mimeType];
                    const when = formatRelativeTime(asset().updatedAt);
                    if (when) parts.push(when);
                    return parts.join(' · ');
                  };
                  return (
                    <View>
                      <SettingsRow
                        line={index() > 0}
                        leading={
                          <Icon
                            name={assetIcon(asset().mimeType)}
                            size={16}
                            color={unused() ? C.warning : C.secondary}
                          />
                        }
                        label={compactAssetId(asset().id)}
                        description={metaLine()}
                        trailing={
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                            <If when={unused()}>
                              <View
                                style={{
                                  paddingHorizontal: 6,
                                  paddingVertical: 2,
                                  borderRadius: radius(999),
                                  backgroundColor: stateLayer('hover'),
                                }}
                              >
                                <Text style={{ ...captionTextStyle, color: C.warning }}>
                                  {tr('Unused')}
                                </Text>
                              </View>
                            </If>
                            <Text
                              style={{
                                ...bodyTextStyle,
                                fontWeight: fontWeights.medium,
                                color: C.text,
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
                                confirm.set({ kind: 'delete_one', asset: asset() });
                              }}
                            />
                          </View>
                        }
                      />
                      <If when={asset().referencedBy.length > 0}>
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
                          <Text style={{ ...captionTextStyle, color: C.muted }}>
                            {tr('Used in:')}
                          </Text>
                          <Each of={asset().referencedBy} key={(ref) => ref.id}>
                            {(ref) => (
                              <Button
                                focusStyle={quietFocusStyle()}
                                onPress={() => {
                                  props.input.openStageUri?.(`note://${ref().id}`);
                                }}
                                style={{
                                  paddingHorizontal: 8,
                                  paddingVertical: 2,
                                  borderRadius: radius(999),
                                  borderWidth: 1,
                                  borderColor: C.line,
                                  backgroundColor: stateLayer('hover'),
                                }}
                              >
                                <Text style={{ ...captionTextStyle, color: C.accent }}>
                                  {ref().title}
                                </Text>
                              </Button>
                            )}
                          </Each>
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
    if (req.kind === 'clean_unused') {
      return {
        title: tr('Remove unused note attachments?'),
        body: tr(
          'Permanently delete {count} unreferenced attachment(s) and free {size}. Notes that reference other files are unaffected.',
          { count: req.count, size: formatStorageBytes(req.bytes) },
        ),
        confirmLabel: tr('Clean unused'),
      };
    }
    if (req.asset.referencedBy.length > 0) {
      return {
        title: tr('Delete referenced attachment?'),
        body: tr(
          'This file ({size}) is still referenced by {count} note(s). Deleting it will break embedded images or videos in those notes.',
          {
            size: formatStorageBytes(req.asset.byteLength),
            count: req.asset.referencedBy.length,
          },
        ),
        confirmLabel: tr('Delete anyway'),
      };
    }
    return {
      title: tr('Delete attachment?'),
      body: tr('Permanently delete this unused attachment ({size}).', {
        size: formatStorageBytes(req.asset.byteLength),
      }),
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
