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

import { Text, View, platform, signal, type JSX } from 'nsh';
import {
  resolveLocalizedPresentation,
  storagePluginView,
  type UiContributionRef,
  type UiRuntime,
} from '../../../../packages/plugin-sdk/src/index.js';
import { Icon, type IconName } from './Icon';
import { SettingsSkeleton } from './Loading';
import { tr } from './locale';
import { RoomRemovalDialog, type RoomRemoval } from './RoomRemovalDialog';
import { SettingsAnchor } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsProblem,
  SettingsRow,
  SettingsSearch,
  SettingsSection,
  settingsSectionCardStyle,
  SettingsSelect,
  SettingsSwitch,
  type SettingsChoice,
} from './SettingsPage';
import {
  categoryTitle,
  formatRelativeTime,
  formatStorageBytes,
  type StorageCategory,
  type StorageCategoryId,
  type StorageConfirmRequest,
  type StorageSessionFilter,
  type StorageSettingsOwner,
  type StorageWorktreeStatus,
} from './storageSettingsState';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveOnSolidColor,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

const storageCaptionStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: theme.typography.fontSizes.secondary, lineHeight: theme.terminal ? 16 : 20 };
};
const storageFocusStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { backgroundColor: theme.colors.raised }
    : {
        outlineStyle: 'solid' as const,
        outlineWidth: 2,
        outlineColor: theme.states.focusRing,
        outlineOffset: -2,
      };
};
const storageChartColors = () => {
  const theme = useResolvedTheme();
  return [
    theme.colors.accent,
    ...(theme.dark
      ? ['#68c4b8', '#b6a3f0', '#daa75d', '#ec93a8', '#a3b3c4']
      : ['#167f75', '#7460a7', '#93640c', '#a35166', '#627080']),
  ];
};

const terminal = platform.idiom === 'terminal';

const CATEGORY_ANCHOR_IDS: Record<StorageCategoryId, string> = {
  conversations: 'conversations-media',
  worktrees: 'isolated-workspaces',
  checkpoints: 'history-checkpoints',
  search_memory: 'search-memory',
  plugins: 'plugins-data',
  system: 'system-cache',
};

const categoryOrder: StorageCategoryId[] = [
  'conversations',
  'worktrees',
  'checkpoints',
  'search_memory',
  'plugins',
  'system',
];

const categoryIcons: Record<StorageCategoryId, IconName> = {
  conversations: 'conversation',
  worktrees: 'gitBranch',
  checkpoints: 'activity',
  search_memory: 'thinking',
  plugins: 'app',
  system: 'settings',
};

function categoryColor(id: StorageCategoryId): string {
  const palette = storageChartColors();
  const idx = categoryOrder.indexOf(id);
  return palette[idx >= 0 ? idx % palette.length : 0] ?? useResolvedTheme().colors.accent;
}

function compactPath(fullPath: string): string {
  const normalized = fullPath.replace(/\\/g, '/');
  const parts = normalized.split('/').filter(Boolean);
  if (parts.length <= 2) return fullPath;
  return `…/${parts.slice(-2).join('/')}`;
}

function categorySubtitle(cat: StorageCategory): string {
  switch (cat.id) {
    case 'conversations':
      if (cat.itemCount === 0) return tr('No conversations');
      return cat.secondaryCount > 0
        ? tr('{count} conversations · {archived} archived', {
            count: cat.itemCount,
            archived: cat.secondaryCount,
          })
        : tr('{count} conversations', { count: cat.itemCount });
    case 'worktrees':
      if (cat.itemCount === 0) return tr('No isolated workspaces');
      return cat.secondaryCount > 0
        ? tr('{count} workspaces · {orphans} idle or orphaned', {
            count: cat.itemCount,
            orphans: cat.secondaryCount,
          })
        : tr('{count} workspaces', { count: cat.itemCount });
    case 'checkpoints':
      if (cat.itemCount === 0 && cat.secondaryCount === 0) return tr('No checkpoints');
      return cat.reclaimableBytes > 0
        ? tr('{count} sessions · {size} orphaned', {
            count: cat.itemCount,
            size: formatStorageBytes(cat.reclaimableBytes),
          })
        : tr('{count} sessions', { count: cat.itemCount });
    case 'search_memory':
      return cat.itemCount > 0
        ? tr('{count} memories · search indexes', { count: cat.itemCount })
        : tr('Search indexes & long-term memory');
    case 'plugins':
      if (cat.itemCount === 0) return tr('No plugin data');
      return cat.secondaryCount > 0
        ? tr('{count} plugins · {orphans} leftover', {
            count: cat.itemCount,
            orphans: cat.secondaryCount,
          })
        : tr('{count} plugins', { count: cat.itemCount });
    case 'system':
      return cat.reclaimableBytes > 0
        ? tr('{size} reclaimable', { size: formatStorageBytes(cat.reclaimableBytes) })
        : tr('Configuration, drafts & database overhead');
  }
}

function worktreeStatusLabel(status: StorageWorktreeStatus): string {
  switch (status) {
    case 'working':
      return tr('Running');
    case 'idle':
      return tr('Idle');
    case 'orphan':
      return tr('Orphaned');
    case 'retired':
      return tr('Retired');
    default:
      return tr('Idle');
  }
}

function Pill(props: { label: string; tone?: 'neutral' | 'warning' | 'accent' }) {
  const theme = () => useResolvedTheme();
  const fg = () =>
    props.tone === 'warning'
      ? resolveSurfaceStatusForeground(theme(), 'group', 'warning')
      : props.tone === 'accent'
        ? theme().surfaces.group.foregrounds.accentText
        : theme().surfaces.group.foregrounds.secondary;
  return (
    <View
      style={{
        paddingHorizontal: terminal ? 4 : 6,
        paddingVertical: terminal ? 0 : 2,
        borderRadius: lookRadius(theme().look, 6),
        backgroundColor: theme().surfaces.group.background,
      }}
    >
      <Text style={{ ...storageCaptionStyle(), color: fg() }}>{props.label}</Text>
    </View>
  );
}

function SelectBox(props: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  onToggle(): void;
}) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      emphasis="bare"
      surface="group"
      pressScale="icon"
      accessibilityLabel={props.label}
      disabled={props.disabled}
      onPress={props.onToggle}
      style={{
        width: terminal ? 16 : 18,
        minHeight: terminal ? 16 : 18,
        height: terminal ? 16 : 18,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: lookRadius(theme().look, 5),
        borderWidth: 1,
        borderColor: props.checked ? theme().colors.accent : theme().colors.line,
        backgroundColor: props.checked ? theme().colors.accent : 'transparent',
        alignItems: 'center',
        justifyContent: 'center',
        opacity: props.disabled ? 0.4 : 1,
      }}
      focusStyle={storageFocusStyle()}
    >
      <If when={props.checked}>
        <Icon
          name="check"
          size={12}
          color={resolveOnSolidColor(theme().colors.accent, theme()).foreground}
        />
      </If>
    </Button>
  );
}

export function StorageSettings(props: {
  owner: StorageSettingsOwner;
  runtime?: UiRuntime<JSX.Element>;
  onOpenStageUri?: (uri: string) => boolean;
}) {
  const owner = props.owner;
  const openStageUri = props.onOpenStageUri;
  return (
    <>
      <If
        when={owner.overview()}
        else={
          <SettingsBody>
            <If
              when={owner.loading()}
              else={<SettingsProblem message={owner.error()} retry={owner.reload} />}
            >
              <SettingsSkeleton padded={false} rows={6} label={tr('Scanning storage usage…')} />
            </If>
          </SettingsBody>
        }
      >
        <If when={owner.category() === null}>
          <StorageOverviewView owner={owner} />
        </If>
        <If when={owner.category() === 'conversations'}>
          <ConversationsDetail owner={owner} />
        </If>
        <If when={owner.category() === 'worktrees'}>
          <WorktreesDetail owner={owner} />
        </If>
        <If when={owner.category() === 'checkpoints'}>
          <CheckpointsDetail owner={owner} />
        </If>
        <If when={owner.category() === 'search_memory'}>
          <SearchMemoryDetail owner={owner} />
        </If>
        <If when={owner.category() === 'plugins' && owner.selectedPlugin() === null}>
          <PluginsDetail owner={owner} runtime={props.runtime} />
        </If>
        <If
          when={
            owner.category() === 'plugins' &&
            owner.selectedPlugin() !== null &&
            Boolean(props.runtime)
          }
        >
          <PluginStorageDetail
            owner={owner}
            runtime={props.runtime!}
            onOpenStageUri={openStageUri}
          />
        </If>
        <If when={owner.category() === 'system'}>
          <SystemDetail owner={owner} />
        </If>
      </If>
      <If when={owner.confirm() !== null}>
        <StorageConfirmDialog
          request={owner.confirm()!}
          error={owner.confirmError()}
          busy={owner.cleaning()}
          onConfirm={owner.executeConfirm}
          onCancel={owner.cancelConfirm}
        />
      </If>
    </>
  );
}

const COLD_ARCHIVE_DAY_PRESETS = [7, 14, 30, 90, 180] as const;
const PRUNE_TRACE_DAY_PRESETS = [14, 30, 60, 90, 180, 365] as const;

function daysChoices(presets: readonly number[], current: number | null): SettingsChoice[] {
  const days = new Set<number>(presets);
  if (current !== null && current > 0) days.add(current);
  const sorted = [...days].sort((a, b) => a - b);
  return [
    { value: 'off', title: tr('Off') },
    ...sorted.map((d) => ({
      value: String(d),
      title: tr('{days} days', { days: d }),
    })),
  ];
}

function encodeDays(value: number | null): string {
  return value === null ? 'off' : String(value);
}

function parseDays(raw: string): number | null {
  if (raw === 'off') return null;
  const parsed = Number.parseInt(raw, 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

function StorageOverviewView(props: { owner: StorageSettingsOwner }) {
  const owner = props.owner;
  const showLifecycle = signal(false);
  const data = () => owner.overview()!;
  const isPendingCategory = (id: StorageCategoryId) =>
    data().details.dbstatPending && (id === 'search_memory' || id === 'system');
  const nonEmptyCategories = () =>
    data().categories.filter((c) => c.bytes > 0 && !isPendingCategory(c.id));
  const totalForBar = () => Math.max(1, data().totalBytes);
  const canSafeReclaim = () => data().reclaimableSafeBytes >= 1024;
  const hovered = () => {
    const id = owner.hoveredCategory();
    if (!id) return null;
    return data().categories.find((c) => c.id === id) ?? null;
  };

  return (
    <SettingsBody>
      <If when={owner.error()}>
        <SettingsProblem message={owner.error()} retry={owner.reload} />
      </If>

      {/* Hero summary + segmented storage bar */}
      <SettingsAnchor id="storage">
        <View
          style={{
            ...settingsSectionCardStyle(),
            padding: terminal ? 8 : 16,
            gap: terminal ? 8 : 14,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              flexWrap: 'wrap',
            }}
          >
            <View style={{ gap: 2, minWidth: 0, flex: 1 }}>
              <Text
                style={{
                  fontSize: terminal ? FONT_SIZES.heading : FONT_SIZES.display,
                  fontWeight: FONT_WEIGHTS.semibold,
                  color: useResolvedTheme().surfaces.group.foregrounds.text,
                }}
              >
                {formatStorageBytes(data().totalBytes)}
              </Text>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  color: useResolvedTheme().surfaces.group.foregrounds.muted,
                }}
              >
                {hovered()
                  ? `${categoryTitle(hovered()!.id)} · ${
                      isPendingCategory(hovered()!.id) ? '…' : formatStorageBytes(hovered()!.bytes)
                    }`
                  : canSafeReclaim()
                    ? tr('{size} can be freed safely', {
                        size: formatStorageBytes(data().reclaimableSafeBytes),
                      })
                    : compactPath(data().stateRootPath)}
              </Text>
            </View>
            <If when={canSafeReclaim()}>
              <SettingsButton
                label={
                  owner.cleaning()
                    ? tr('Cleaning…')
                    : tr('Free {size}', { size: formatStorageBytes(data().reclaimableSafeBytes) })
                }
                tone="primary"
                disabled={owner.busy()}
                onPress={owner.reclaimAllSafe}
              />
            </If>
          </View>

          {/* Segmented breakdown bar */}
          <If when={!terminal}>
            <View
              style={{
                height: 12,
                borderRadius: lookRadius(useResolvedTheme().look, 6),
                backgroundColor: useResolvedTheme().surfaces.group.background,
                flexDirection: 'row',
                overflow: 'hidden',
                gap: 2,
                padding: 1,
              }}
            >
              <Each of={nonEmptyCategories()} key={(c) => c.id}>
                {(cat) => {
                  const isDimmed = () =>
                    owner.hoveredCategory() !== null && owner.hoveredCategory() !== cat().id;
                  const weight = () =>
                    Math.max(1, Math.round((cat().bytes / totalForBar()) * 1000));
                  return (
                    <Button
                      emphasis="bare"
                      surface="group"
                      pressScale="none"
                      accessibilityLabel={`${categoryTitle(cat().id)}: ${formatStorageBytes(cat().bytes)}`}
                      onPress={() => owner.openCategory(cat().id)}
                      onMouseEnter={() => owner.setHoveredCategory(cat().id)}
                      onMouseLeave={() => {
                        if (owner.hoveredCategory() === cat().id) owner.setHoveredCategory(null);
                      }}
                      style={{
                        flexGrow: weight(),
                        flexBasis: 0,
                        minWidth: 6,
                        minHeight: 0,
                        height: '100%',
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        borderRadius: lookRadius(useResolvedTheme().look, 4),
                        backgroundColor: categoryColor(cat().id),
                        opacity: isDimmed() ? 0.3 : 1,
                      }}
                    />
                  );
                }}
              </Each>
            </View>
          </If>

          {/* Compact legend */}
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', columnGap: 14, rowGap: 6 }}>
            <Each of={data().categories} key={(c) => c.id}>
              {(cat) => (
                <Button
                  emphasis="quiet"
                  surface="group"
                  accessibilityLabel={categoryTitle(cat().id)}
                  onPress={() => owner.openCategory(cat().id)}
                  onMouseEnter={() => owner.setHoveredCategory(cat().id)}
                  onMouseLeave={() => {
                    if (owner.hoveredCategory() === cat().id) owner.setHoveredCategory(null);
                  }}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    opacity:
                      owner.hoveredCategory() !== null && owner.hoveredCategory() !== cat().id
                        ? 0.45
                        : 1,
                  }}
                >
                  <View
                    style={{
                      width: 8,
                      height: 8,
                      borderRadius: 4,
                      backgroundColor: categoryColor(cat().id),
                    }}
                  />
                  <Text
                    style={{
                      ...storageCaptionStyle(),
                      color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                    }}
                  >
                    {categoryTitle(cat().id)}
                  </Text>
                </Button>
              )}
            </Each>
          </View>
        </View>
      </SettingsAnchor>

      {/* Category breakdown list */}
      <SettingsSection title={tr('Categories')}>
        <Each of={data().categories} key={(c) => c.id}>
          {(cat, index) => (
            <SettingsAnchor id={CATEGORY_ANCHOR_IDS[cat().id]}>
              <View
                onMouseEnter={() => owner.setHoveredCategory(cat().id)}
                onMouseLeave={() => {
                  if (owner.hoveredCategory() === cat().id) owner.setHoveredCategory(null);
                }}
                style={{
                  backgroundColor:
                    owner.hoveredCategory() === cat().id
                      ? useResolvedTheme().states.hover
                      : 'transparent',
                }}
              >
                <SettingsRow
                  line={index() > 0}
                  label={categoryTitle(cat().id)}
                  description={categorySubtitle(cat())}
                  leading={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <View
                        style={{
                          width: 8,
                          height: 8,
                          borderRadius: 4,
                          backgroundColor: categoryColor(cat().id),
                        }}
                      />
                      <Icon
                        name={categoryIcons[cat().id]}
                        size={16}
                        color={
                          cat().warning
                            ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning')
                            : useResolvedTheme().surfaces.group.foregrounds.secondary
                        }
                      />
                    </View>
                  }
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <Text
                        style={{
                          ...storageCaptionStyle(),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: cat().warning
                            ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning')
                            : useResolvedTheme().surfaces.group.foregrounds.text,
                        }}
                      >
                        {isPendingCategory(cat().id) ? '…' : formatStorageBytes(cat().bytes)}
                      </Text>
                      <Icon
                        name="right"
                        size={14}
                        color={useResolvedTheme().surfaces.group.foregrounds.muted}
                      />
                    </View>
                  }
                  onPress={() => owner.openCategory(cat().id)}
                />
              </View>
            </SettingsAnchor>
          )}
        </Each>
      </SettingsSection>

      {/* Cold session archive & stale execution-trace retention */}
      <SettingsSection
        title={tr('Cold archive & retention')}
        trailing={
          <SettingsButton
            label={showLifecycle() ? tr('Hide') : tr('Show')}
            tone="quiet"
            onPress={() => showLifecycle.set(!showLifecycle())}
          />
        }
      >
        <If
          when={showLifecycle()}
          else={
            <SettingsRow
              label={tr('Cold archive after')}
              description={
                !owner.lifecycleLoaded() || owner.lifecycleLoading()
                  ? tr('Checking…')
                  : (daysChoices(
                      COLD_ARCHIVE_DAY_PRESETS,
                      owner.lifecyclePolicy().coldArchiveAfterDays,
                    ).find(
                      (c) => c.value === encodeDays(owner.lifecyclePolicy().coldArchiveAfterDays),
                    )?.title ?? '')
              }
            />
          }
        >
          <SettingsSelect
            label={tr('Cold archive after')}
            description={tr('Losslessly compress inactive sessions; auto-restores on open')}
            value={encodeDays(owner.lifecyclePolicy().coldArchiveAfterDays)}
            choices={daysChoices(
              COLD_ARCHIVE_DAY_PRESETS,
              owner.lifecyclePolicy().coldArchiveAfterDays,
            )}
            disabled={owner.busy() || owner.lifecycleLoading()}
            change={(v) => owner.updateLifecyclePolicy({ coldArchiveAfterDays: parseDays(v) })}
          />
          <SettingsSelect
            label={tr('Prune stale traces after')}
            description={tr(
              'Trim intermediate tool and cell traces on old archives; keeps messages, search, and memory',
            )}
            value={encodeDays(owner.lifecyclePolicy().pruneStaleTracesAfterDays)}
            choices={daysChoices(
              PRUNE_TRACE_DAY_PRESETS,
              owner.lifecyclePolicy().pruneStaleTracesAfterDays,
            )}
            disabled={owner.busy() || owner.lifecycleLoading()}
            change={(v) => owner.updateLifecyclePolicy({ pruneStaleTracesAfterDays: parseDays(v) })}
          />
          <SettingsSwitch
            label={tr('Archive explicitly archived sessions')}
            description={tr('Include archived sessions regardless of inactivity age')}
            checked={owner.lifecyclePolicy().archiveExplicitlyArchived}
            disabled={owner.busy() || owner.lifecycleLoading()}
            onPress={() =>
              owner.updateLifecyclePolicy({
                archiveExplicitlyArchived: !owner.lifecyclePolicy().archiveExplicitlyArchived,
              })
            }
          />
          <SettingsRow
            line
            label={tr('Run lifecycle sweep')}
            description={(() => {
              if (
                !owner.lifecycleLoaded() ||
                owner.lifecycleLoading() ||
                owner.lifecyclePreviewing()
              ) {
                return tr('Checking…');
              }
              const p = owner.lifecyclePreview();
              if (!p || p.items === 0) {
                return tr('No sessions currently eligible');
              }
              return tr('{count} sessions ready (~{size} reclaimable)', {
                count: p.items,
                size: formatStorageBytes(p.bytes),
              });
            })()}
            trailing={
              <SettingsButton
                label={owner.cleaning() ? tr('Cleaning…') : tr('Run now')}
                tone="primary"
                disabled={
                  owner.busy() ||
                  !owner.lifecycleLoaded() ||
                  owner.lifecycleLoading() ||
                  owner.lifecyclePreviewing() ||
                  (owner.lifecyclePreview()?.items ?? 0) === 0
                }
                onPress={owner.runLifecycleNow}
              />
            }
          />
        </If>
      </SettingsSection>
    </SettingsBody>
  );
}

function ConversationsDetail(props: { owner: StorageSettingsOwner }) {
  const owner = props.owner;
  const details = () => owner.overview()!.details;
  const page = () => owner.sessionsPage();
  const selectedList = () => {
    const items = page()?.items ?? [];
    const chosen = owner.selectedSessions();
    return items.filter((item) => chosen.has(item.sessionId));
  };
  const selectedBytes = () => selectedList().reduce((acc, item) => acc + item.reclaimableBytes, 0);

  const filters: { id: StorageSessionFilter; label: string }[] = [
    { id: 'all', label: tr('All') },
    { id: 'archived', label: tr('Archived') },
    { id: 'media', label: tr('Media & files') },
    { id: 'imported', label: tr('Imported') },
  ];

  return (
    <SettingsBody>
      {/* Compact breakdown strip */}
      <View
        style={{
          ...settingsSectionCardStyle(),
          paddingHorizontal: terminal ? 8 : 14,
          paddingVertical: terminal ? 6 : 10,
          flexDirection: 'row',
          flexWrap: 'wrap',
          columnGap: 18,
          rowGap: 6,
        }}
      >
        <Text
          style={{
            ...storageCaptionStyle(),
            color: useResolvedTheme().surfaces.group.foregrounds.secondary,
          }}
        >
          {tr('Media & archives: {size}', { size: formatStorageBytes(details().artifactBytes) })}
        </Text>
        <If when={details().importedSnapshotBytes > 0}>
          <Text
            style={{
              ...storageCaptionStyle(),
              color: useResolvedTheme().surfaces.group.foregrounds.secondary,
            }}
          >
            {tr('Imported history: {size}', {
              size: formatStorageBytes(details().importedSnapshotBytes),
            })}
          </Text>
        </If>
        <If when={details().sharedContentBytes > 0}>
          <Text
            style={{
              ...storageCaptionStyle(),
              color: useResolvedTheme().surfaces.group.foregrounds.muted,
            }}
          >
            {tr('Shared deduplicated: {size}', {
              size: formatStorageBytes(details().sharedContentBytes),
            })}
          </Text>
        </If>
      </View>

      {/* Filter & search controls */}
      <View style={{ gap: 8 }}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            flexWrap: 'wrap',
            gap: 8,
          }}
        >
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
            <Each of={filters} key={(f) => f.id}>
              {(f) => (
                <SettingsButton
                  label={f().label}
                  selected={owner.sessionFilter() === f().id}
                  tone={owner.sessionFilter() === f().id ? undefined : 'quiet'}
                  onPress={() => owner.setSessionFilter(f().id)}
                />
              )}
            </Each>
          </View>

          <If when={selectedList().length > 0}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <SettingsButton
                label={tr('Clear')}
                tone="quiet"
                disabled={owner.busy()}
                onPress={owner.clearSessionSelection}
              />
              <SettingsButton
                label={tr('Delete {count} ({size})', {
                  count: selectedList().length,
                  size: formatStorageBytes(selectedBytes()),
                })}
                tone="danger"
                disabled={owner.busy()}
                onPress={() =>
                  owner.askConfirm({
                    kind: 'delete_sessions',
                    items: selectedList(),
                  })
                }
              />
            </View>
          </If>
          <If when={selectedList().length === 0 && (page()?.archivedCount ?? 0) > 0}>
            <SettingsButton
              label={tr('Delete archived ({size})', {
                size: formatStorageBytes(page()?.archivedReclaimableBytes ?? 0),
              })}
              tone="danger"
              disabled={owner.busy()}
              onPress={() =>
                owner.askConfirm({
                  kind: 'delete_archived',
                  count: page()!.archivedCount,
                  estimatedBytes: page()!.archivedReclaimableBytes,
                })
              }
            />
          </If>
        </View>

        <SettingsSearch
          label={tr('Filter conversations')}
          value={owner.sessionQuery()}
          change={owner.setSessionQuery}
        />
      </View>

      <If
        when={page()}
        else={
          <If
            when={owner.sessionsLoading()}
            else={<SettingsProblem message={owner.sessionsError()} retry={owner.reload} />}
          >
            <SettingsSkeleton padded={false} rows={5} label={tr('Loading conversations…')} />
          </If>
        }
      >
        <If
          when={page()!.items.length > 0}
          else={
            <View style={{ ...settingsSectionCardStyle(), padding: 20, alignItems: 'center' }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  color: useResolvedTheme().surfaces.group.foregrounds.muted,
                }}
              >
                {tr('No matching conversations')}
              </Text>
            </View>
          }
        >
          <SettingsSection>
            <Each of={page()!.items} key={(item) => item.sessionId}>
              {(item, index) => {
                const title = () => item().title || tr('Untitled conversation');
                const metaParts = () => {
                  const parts: string[] = [];
                  if (item().workspacePath) parts.push(compactPath(item().workspacePath!));
                  const ago = formatRelativeTime(item().updatedAtMs);
                  if (ago) parts.push(ago);
                  if (item().artifactCount > 0) {
                    parts.push(tr('{count} files', { count: item().artifactCount }));
                  }
                  return parts.join(' · ');
                };
                const checked = () => owner.selectedSessions().has(item().sessionId);
                return (
                  <SettingsRow
                    line={index() > 0}
                    label={title()}
                    description={metaParts()}
                    leading={
                      <SelectBox
                        checked={checked()}
                        disabled={item().working || owner.busy()}
                        label={title()}
                        onToggle={() => owner.toggleSessionSelection(item().sessionId)}
                      />
                    }
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <If when={item().working}>
                          <Pill label={tr('Running')} tone="accent" />
                        </If>
                        <If when={!item().working && item().archived}>
                          <Pill label={tr('Archived')} />
                        </If>
                        <If when={item().imported}>
                          <Pill label={tr('Imported')} />
                        </If>
                        <View style={{ alignItems: 'flex-end' }}>
                          <Text
                            style={{
                              ...storageCaptionStyle(),
                              fontWeight: FONT_WEIGHTS.medium,
                              color: useResolvedTheme().surfaces.group.foregrounds.text,
                            }}
                          >
                            {formatStorageBytes(item().reclaimableBytes)}
                          </Text>
                          <If when={item().referencedBytes > item().reclaimableBytes}>
                            <Text
                              style={{
                                ...storageCaptionStyle(),
                                color: useResolvedTheme().surfaces.group.foregrounds.muted,
                              }}
                            >
                              {tr('{size} total', {
                                size: formatStorageBytes(item().referencedBytes),
                              })}
                            </Text>
                          </If>
                        </View>
                        <SettingsButton
                          label={tr('Delete conversation')}
                          icon="trash"
                          iconOnly
                          tone="quiet"
                          disabled={item().working || owner.busy()}
                          onPress={() =>
                            owner.askConfirm({
                              kind: 'delete_sessions',
                              items: [item()],
                            })
                          }
                        />
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
          <If when={page()!.hasMore}>
            <View style={{ alignItems: 'center' }}>
              <SettingsButton
                label={tr('Show more')}
                tone="quiet"
                disabled={owner.sessionsLoading()}
                onPress={owner.loadMoreSessions}
              />
            </View>
          </If>
        </If>
      </If>
    </SettingsBody>
  );
}

function WorktreesDetail(props: { owner: StorageSettingsOwner }) {
  const owner = props.owner;
  const page = () => owner.worktreesPage();
  const selectedList = () => {
    const items = page()?.items ?? [];
    const chosen = owner.selectedWorktrees();
    return items.filter((item) => chosen.has(item.id));
  };
  const selectedBytes = () => selectedList().reduce((acc, item) => acc + item.bytes, 0);

  return (
    <SettingsBody>
      <If
        when={page()}
        else={
          <If
            when={owner.worktreesLoading()}
            else={<SettingsProblem message={owner.worktreesError()} retry={owner.reload} />}
          >
            <SettingsSkeleton padded={false} rows={4} label={tr('Inspecting workspaces…')} />
          </If>
        }
      >
        <If when={selectedList().length > 0 || page()!.cleanReclaimableBytes > 0}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              flexWrap: 'wrap',
              gap: 8,
            }}
          >
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.muted,
              }}
            >
              {tr('Total {size}', { size: formatStorageBytes(page()!.totalBytes) })}
            </Text>
            <If when={selectedList().length > 0}>
              <View style={{ flexDirection: 'row', gap: 6 }}>
                <SettingsButton
                  label={tr('Clear')}
                  tone="quiet"
                  disabled={owner.busy()}
                  onPress={owner.clearWorktreeSelection}
                />
                <SettingsButton
                  label={tr('Remove {count} ({size})', {
                    count: selectedList().length,
                    size: formatStorageBytes(selectedBytes()),
                  })}
                  tone="danger"
                  disabled={owner.busy()}
                  onPress={() =>
                    owner.askConfirm({
                      kind: 'remove_worktrees',
                      items: selectedList(),
                    })
                  }
                />
              </View>
            </If>
            <If when={selectedList().length === 0 && page()!.cleanReclaimableBytes > 0}>
              <SettingsButton
                label={tr('Clean orphaned ({size})', {
                  size: formatStorageBytes(page()!.cleanReclaimableBytes),
                })}
                tone="primary"
                disabled={owner.busy()}
                onPress={owner.cleanIdleWorktrees}
              />
            </If>
          </View>
        </If>

        <If
          when={page()!.items.length > 0}
          else={
            <View style={{ ...settingsSectionCardStyle(), padding: 20, alignItems: 'center' }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  color: useResolvedTheme().surfaces.group.foregrounds.muted,
                }}
              >
                {tr('No isolated workspaces on disk')}
              </Text>
            </View>
          }
        >
          <SettingsSection>
            <Each of={page()!.items} key={(item) => item.id}>
              {(item, index) => {
                const label = () => item().branch || item().id.slice(0, 12);
                const desc = () => {
                  const parts: string[] = [];
                  if (item().sourcePath) parts.push(compactPath(item().sourcePath!));
                  if (item().sessionTitle) parts.push(item().sessionTitle!);
                  return parts.join(' · ') || item().id.slice(0, 16);
                };
                const checked = () => owner.selectedWorktrees().has(item().id);
                return (
                  <SettingsRow
                    line={index() > 0}
                    label={label()}
                    description={desc()}
                    leading={
                      <SelectBox
                        checked={checked()}
                        disabled={!item().removable || owner.busy()}
                        label={label()}
                        onToggle={() => owner.toggleWorktreeSelection(item().id)}
                      />
                    }
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Pill
                          label={worktreeStatusLabel(item().status)}
                          tone={
                            item().status === 'working'
                              ? 'accent'
                              : item().status === 'orphan'
                                ? 'warning'
                                : 'neutral'
                          }
                        />
                        <If when={item().dirty}>
                          <Pill label={tr('Modified')} tone="warning" />
                        </If>
                        <If when={item().gitState === 'unknown'}>
                          <Pill label={tr('Unverified')} tone="warning" />
                        </If>
                        <If when={item().locked}>
                          <Pill label={tr('Locked')} tone="warning" />
                        </If>
                        <Text
                          style={{
                            ...storageCaptionStyle(),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: useResolvedTheme().surfaces.group.foregrounds.text,
                          }}
                        >
                          {formatStorageBytes(item().bytes)}
                        </Text>
                        <SettingsButton
                          label={tr('Remove workspace')}
                          icon="trash"
                          iconOnly
                          tone="quiet"
                          disabled={!item().removable || owner.busy()}
                          onPress={() =>
                            owner.askConfirm({
                              kind: 'remove_worktrees',
                              items: [item()],
                            })
                          }
                        />
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
        </If>
      </If>
    </SettingsBody>
  );
}

function CheckpointsDetail(props: { owner: StorageSettingsOwner }) {
  const owner = props.owner;
  const page = () => owner.checkpointsPage();
  const selectedList = () => {
    const items = page()?.sessions ?? [];
    const chosen = owner.selectedCheckpoints();
    return items.filter((item) => chosen.has(item.sessionId));
  };
  const selectedBytes = () => selectedList().reduce((acc, item) => acc + item.reclaimableBytes, 0);

  return (
    <SettingsBody>
      <If
        when={page()}
        else={
          <If
            when={owner.checkpointsLoading()}
            else={<SettingsProblem message={owner.checkpointsError()} retry={owner.reload} />}
          >
            <SettingsSkeleton padded={false} rows={4} label={tr('Inspecting checkpoints…')} />
          </If>
        }
      >
        <If when={page()!.sharedStorage}>
          <View style={{ ...settingsSectionCardStyle(), padding: 14 }}>
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.muted,
              }}
            >
              {tr('Checkpoints are managed by shared storage and cannot be cleared locally.')}
            </Text>
          </View>
        </If>

        <If
          when={
            !page()!.sharedStorage && (page()!.orphanBytes > 0 || page()!.orphanSessionCount > 0)
          }
        >
          <SettingsSection title={tr('Reclaimable')}>
            <SettingsRow
              line={false}
              label={tr('Orphaned checkpoint data')}
              description={tr('{objects} unreferenced files from deleted conversations', {
                objects: page()!.orphanObjectCount,
              })}
              trailing={
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                  <Text
                    style={{
                      ...storageCaptionStyle(),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning'),
                    }}
                  >
                    {formatStorageBytes(page()!.orphanBytes)}
                  </Text>
                  <SettingsButton
                    label={tr('Clean')}
                    tone="primary"
                    disabled={owner.busy() || page()!.activeOperationCount > 0}
                    onPress={owner.cleanOrphanCheckpoints}
                  />
                </View>
              }
            />
          </SettingsSection>
        </If>

        <If when={!page()!.sharedStorage && selectedList().length > 0}>
          <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 6 }}>
            <SettingsButton
              label={tr('Clear')}
              tone="quiet"
              disabled={owner.busy()}
              onPress={owner.clearCheckpointSelection}
            />
            <SettingsButton
              label={tr('Clear checkpoints ({size})', {
                size: formatStorageBytes(selectedBytes()),
              })}
              tone="danger"
              disabled={owner.busy()}
              onPress={() =>
                owner.askConfirm({
                  kind: 'purge_checkpoints',
                  items: selectedList(),
                })
              }
            />
          </View>
        </If>

        <If
          when={page()!.sessions.length > 0}
          else={
            <View style={{ ...settingsSectionCardStyle(), padding: 20, alignItems: 'center' }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  color: useResolvedTheme().surfaces.group.foregrounds.muted,
                }}
              >
                {tr('No session checkpoints stored')}
              </Text>
            </View>
          }
        >
          <SettingsSection title={tr('By conversation')}>
            <Each of={page()!.sessions} key={(item) => item.sessionId}>
              {(item, index) => {
                const title = () => item().sessionTitle || item().sessionId.slice(0, 14);
                const desc = () => {
                  const parts = [tr('{count} snapshots', { count: item().checkpointCount })];
                  const ago = formatRelativeTime(item().latestModifiedAtMs);
                  if (ago) parts.push(ago);
                  return parts.join(' · ');
                };
                const checked = () => owner.selectedCheckpoints().has(item().sessionId);
                return (
                  <SettingsRow
                    line={index() > 0}
                    label={title()}
                    description={desc()}
                    leading={
                      <If when={!page()!.sharedStorage}>
                        <SelectBox
                          checked={checked()}
                          disabled={item().active || owner.busy()}
                          label={title()}
                          onToggle={() => owner.toggleCheckpointSelection(item().sessionId)}
                        />
                      </If>
                    }
                    trailing={
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <If when={item().active}>
                          <Pill label={tr('Active')} tone="accent" />
                        </If>
                        <If when={!item().active && item().archived}>
                          <Pill label={tr('Archived')} />
                        </If>
                        <If when={!page()!.sharedStorage}>
                          <Text
                            style={{
                              ...storageCaptionStyle(),
                              fontWeight: FONT_WEIGHTS.medium,
                              color: useResolvedTheme().surfaces.group.foregrounds.text,
                            }}
                          >
                            {formatStorageBytes(item().reclaimableBytes)}
                          </Text>
                          <SettingsButton
                            label={tr('Clear checkpoints')}
                            icon="trash"
                            iconOnly
                            tone="quiet"
                            disabled={item().active || owner.busy()}
                            onPress={() =>
                              owner.askConfirm({
                                kind: 'purge_checkpoints',
                                items: [item()],
                              })
                            }
                          />
                        </If>
                      </View>
                    }
                  />
                );
              }}
            </Each>
          </SettingsSection>
        </If>
      </If>
    </SettingsBody>
  );
}

function SearchMemoryDetail(props: { owner: StorageSettingsOwner }) {
  const details = () => props.owner.overview()!.details;
  return (
    <SettingsBody>
      <SettingsSection>
        <SettingsRow
          line={false}
          label={tr('Full-text search indexes')}
          description={tr('Derived recall, memory and room search tables')}
          trailing={
            <Text
              style={{
                ...storageCaptionStyle(),
                fontWeight: FONT_WEIGHTS.medium,
                color: useResolvedTheme().surfaces.group.foregrounds.text,
              }}
            >
              {details().dbstatPending && details().searchIndexBytes === 0
                ? '…'
                : formatStorageBytes(details().searchIndexBytes)}
            </Text>
          }
        />
        <SettingsRow
          label={tr('Long-term memory')}
          description={tr('{count} active memories (protected)', {
            count: details().memoryEntryCount,
          })}
          trailing={
            <Text
              style={{
                ...storageCaptionStyle(),
                fontWeight: FONT_WEIGHTS.medium,
                color: useResolvedTheme().surfaces.group.foregrounds.text,
              }}
            >
              {details().dbstatPending && details().memoryBytes === 0
                ? '…'
                : formatStorageBytes(details().memoryBytes)}
            </Text>
          }
        />
      </SettingsSection>
    </SettingsBody>
  );
}

function PluginStorageDetail(props: {
  owner: StorageSettingsOwner;
  runtime: UiRuntime<JSX.Element>;
  onOpenStageUri?: (uri: string) => boolean;
}) {
  const selected = props.owner.selectedPlugin()!;
  return props.runtime.renderView(
    selected.target,
    storagePluginView,
    {
      packageId: selected.packageId,
      refreshOverview: props.owner.refreshOverviewSilently,
      ...(props.onOpenStageUri ? { openStageUri: props.onOpenStageUri } : {}),
    },
    {
      loading: () => (
        <SettingsBody>
          <SettingsSkeleton padded={false} rows={4} label={tr('Loading plugin storage…')} />
        </SettingsBody>
      ),
    },
  );
}

function pluginStorageTitle(
  contribution: UiContributionRef | undefined,
  packageId: string,
  locale: string,
): string {
  const presentation = contribution?.instance.presentation;
  if (presentation) {
    const resolved = resolveLocalizedPresentation(presentation, locale);
    if (resolved?.displayName) return resolved.displayName;
  }
  return packageId;
}

function PluginsDetail(props: { owner: StorageSettingsOwner; runtime?: UiRuntime<JSX.Element> }) {
  const owner = props.owner;
  const storageViews = () => {
    const map = new Map<string, UiContributionRef>();
    for (const item of props.runtime?.contributions() ?? []) {
      if (item.declaration.kind === 'view' && item.declaration.contract === storagePluginView.id) {
        if (!map.has(item.instance.package.id)) {
          map.set(item.instance.package.id, item);
        }
      }
    }
    return map;
  };
  const plugins = () => {
    const base = owner.overview()!.details.plugins;
    const seen = new Set(base.map((p) => p.packageId));
    const extras = [...storageViews().keys()]
      .filter((pkgId) => !seen.has(pkgId))
      .map((pkgId) => ({
        packageId: pkgId,
        installed: true,
        active: true,
        versions: 1,
        packageBytes: 0,
        kvBytes: 0,
        dirBytes: 0,
        totalBytes: 0,
        orphaned: false,
        dirName: null as string | null,
      }));
    return [...base, ...extras];
  };
  const locale = () => props.runtime?.locale() ?? 'en';
  return (
    <SettingsBody>
      <If
        when={plugins().length > 0}
        else={
          <View style={{ ...settingsSectionCardStyle(), padding: 20, alignItems: 'center' }}>
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.muted,
              }}
            >
              {tr('No plugin storage found')}
            </Text>
          </View>
        }
      >
        <SettingsSection>
          <Each of={plugins()} key={(p) => `${p.packageId}:${p.dirName ?? ''}`}>
            {(item, index) => {
              const viewContribution = () =>
                item().orphaned ? undefined : storageViews().get(item().packageId);
              const label = () =>
                item().orphaned
                  ? item().packageId.slice(0, 16)
                  : pluginStorageTitle(viewContribution(), item().packageId, locale());
              const desc = () => {
                const parts: string[] = [];
                if (item().packageBytes > 0) {
                  parts.push(
                    tr('Package {size}', { size: formatStorageBytes(item().packageBytes) }),
                  );
                }
                if (item().kvBytes > 0) {
                  parts.push(tr('State {size}', { size: formatStorageBytes(item().kvBytes) }));
                }
                if (item().dirBytes > 0) {
                  parts.push(tr('Files {size}', { size: formatStorageBytes(item().dirBytes) }));
                }
                if (parts.length === 0 && viewContribution()) {
                  return tr('Manage plugin files & attachments');
                }
                return parts.join(' · ');
              };
              const openManager = () => {
                const contribution = viewContribution();
                if (!contribution) return;
                owner.openPluginStorage({
                  packageId: item().packageId,
                  title: label(),
                  target: { path: [...contribution.instance.path], id: contribution.id },
                });
              };
              return (
                <SettingsRow
                  line={index() > 0}
                  label={label()}
                  description={desc()}
                  onPress={viewContribution() ? openManager : undefined}
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                      <If when={item().orphaned}>
                        <Pill label={tr('Leftover')} tone="warning" />
                      </If>
                      <Text
                        style={{
                          ...storageCaptionStyle(),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: item().orphaned
                            ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning')
                            : useResolvedTheme().surfaces.group.foregrounds.text,
                        }}
                      >
                        {formatStorageBytes(item().totalBytes)}
                      </Text>
                      <If when={Boolean(viewContribution())}>
                        <Icon
                          name="right"
                          size={14}
                          color={useResolvedTheme().surfaces.group.foregrounds.muted}
                        />
                      </If>
                      <If when={item().orphaned && item().dirName !== null}>
                        <SettingsButton
                          label={tr('Remove')}
                          tone="danger"
                          disabled={owner.busy()}
                          onPress={() =>
                            owner.askConfirm({
                              kind: 'remove_orphan_plugin',
                              dirName: item().dirName!,
                              bytes: item().dirBytes,
                            })
                          }
                        />
                      </If>
                    </View>
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}

function SystemDetail(props: { owner: StorageSettingsOwner }) {
  const owner = props.owner;
  const overview = () => owner.overview()!;
  const details = () => overview().details;
  const dbReclaimable = () => details().databaseFreelistBytes + details().databaseWalBytes;

  return (
    <SettingsBody>
      <SettingsSection title={tr('Maintenance')}>
        <SettingsRow
          line={false}
          label={tr('Database overhead')}
          description={tr('WAL {wal} · free pages {free}', {
            wal: formatStorageBytes(details().databaseWalBytes),
            free: formatStorageBytes(details().databaseFreelistBytes),
          })}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: useResolvedTheme().surfaces.group.foregrounds.text,
                }}
              >
                {formatStorageBytes(dbReclaimable())}
              </Text>
              <SettingsButton
                label={tr('Compact database')}
                disabled={owner.busy()}
                onPress={owner.compactDatabase}
              />
            </View>
          }
        />
        <SettingsRow
          label={tr('Update downloads')}
          description={
            details().updatesCacheFiles > 0
              ? tr('{count} cached installer files', { count: details().updatesCacheFiles })
              : tr('No cached installers')
          }
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: useResolvedTheme().surfaces.group.foregrounds.text,
                }}
              >
                {formatStorageBytes(details().updatesCacheBytes)}
              </Text>
              <SettingsButton
                label={tr('Clear')}
                disabled={owner.busy() || details().updatesCacheBytes === 0}
                onPress={owner.clearUpdatesCache}
              />
            </View>
          }
        />
        <SettingsRow
          label={tr('Host logs')}
          description={
            details().hostLogsFiles > 0
              ? tr('{count} diagnostic log files', { count: details().hostLogsFiles })
              : tr('No diagnostic logs')
          }
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
              <Text
                style={{
                  ...storageCaptionStyle(),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: useResolvedTheme().surfaces.group.foregrounds.text,
                }}
              >
                {formatStorageBytes(details().hostLogsBytes)}
              </Text>
              <SettingsButton
                label={tr('Clear')}
                disabled={owner.busy() || details().hostLogsBytes === 0}
                onPress={owner.clearHostLogs}
              />
            </View>
          }
        />
      </SettingsSection>

      <SettingsSection title={tr('Protected data')}>
        <SettingsRow
          line={false}
          label={tr('Core runtime database')}
          description={tr('Shared content store, event log & database indexes')}
          trailing={
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              }}
            >
              {details().dbstatPending ? '…' : formatStorageBytes(details().databaseCoreBytes)}
            </Text>
          }
        />
        <SettingsRow
          label={tr('Configuration & credentials')}
          description={tr('Settings, model connections & vault')}
          trailing={
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              }}
            >
              {formatStorageBytes(details().configBytes)}
            </Text>
          }
        />
        <SettingsRow
          label={tr('Local drafts & client state')}
          description={tr('Unsent messages, recent workspaces & window state')}
          trailing={
            <Text
              style={{
                ...storageCaptionStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              }}
            >
              {formatStorageBytes(details().clientStateBytes)}
            </Text>
          }
        />
        <SettingsRow label={tr('Storage location')} description={overview().stateRootPath} />
      </SettingsSection>
    </SettingsBody>
  );
}

function StorageConfirmDialog(props: {
  request: StorageConfirmRequest;
  error: string;
  busy: boolean;
  onConfirm(removal?: RoomRemoval): void;
  onCancel(): void;
}) {
  const request = props.request;
  if (
    request.kind === 'delete_sessions' &&
    request.items.length === 1 &&
    request.items[0]!.kind === 'room'
  ) {
    const room = request.items[0]!;
    return (
      <RoomRemovalDialog
        sessionId={room.sessionId}
        title={room.title}
        busy={props.busy}
        error={props.error}
        onConfirm={props.onConfirm}
        onCancel={props.onCancel}
      />
    );
  }
  const mayDeleteRooms =
    request.kind === 'delete_archived' ||
    (request.kind === 'delete_sessions' && request.items.some((item) => item.kind === 'room'));
  const copy = () => {
    const req = props.request;
    switch (req.kind) {
      case 'delete_sessions': {
        const total = req.items.reduce((acc, i) => acc + i.reclaimableBytes, 0);
        if (req.items.length === 1) {
          const item = req.items[0]!;
          return {
            title: tr('Delete conversation?'),
            body: tr('Permanently delete "{title}" and free up to {size}. This cannot be undone.', {
              title: item.title || tr('Untitled conversation'),
              size: formatStorageBytes(total),
            }),
            confirm: tr('Delete'),
          };
        }
        return {
          title: tr('Delete {count} conversations?', { count: req.items.length }),
          body: tr(
            'Permanently delete the selected conversations and free up to {size}. This cannot be undone.',
            { size: formatStorageBytes(total) },
          ),
          confirm: tr('Delete'),
        };
      }
      case 'delete_archived':
        return {
          title: tr('Delete all archived conversations?'),
          body: tr(
            'Permanently delete {count} archived conversations and free up to {size}. Running conversations are kept.',
            {
              count: req.count,
              size: formatStorageBytes(req.estimatedBytes),
            },
          ),
          confirm: tr('Delete all archived'),
        };
      case 'remove_worktrees': {
        const total = req.items.reduce((acc, i) => acc + i.bytes, 0);
        const dirtyCount = req.items.filter((i) => i.dirty || i.gitState !== 'clean').length;
        return {
          title:
            req.items.length === 1
              ? tr('Remove isolated workspace?')
              : tr('Remove {count} isolated workspaces?', { count: req.items.length }),
          body:
            dirtyCount > 0
              ? tr(
                  '{dirty} selected workspace(s) have uncommitted changes that will be permanently discarded. Frees {size}.',
                  {
                    dirty: dirtyCount,
                    size: formatStorageBytes(total),
                  },
                )
              : tr(
                  'Remove the selected workspaces and free {size}. Committed Git branches are kept.',
                  {
                    size: formatStorageBytes(total),
                  },
                ),
          confirm: tr('Remove'),
        };
      }
      case 'purge_checkpoints': {
        const total = req.items.reduce((acc, i) => acc + i.reclaimableBytes, 0);
        return {
          title: tr('Clear checkpoint history?'),
          body: tr(
            'Remove file rollback snapshots for {count} conversation(s) and free {size}. Conversation messages are kept.',
            {
              count: req.items.length,
              size: formatStorageBytes(total),
            },
          ),
          confirm: tr('Clear checkpoints'),
        };
      }
      case 'remove_orphan_plugin':
        return {
          title: tr('Remove leftover plugin data?'),
          body: tr('Permanently remove unused plugin files ({size}).', {
            size: formatStorageBytes(req.bytes),
          }),
          confirm: tr('Remove'),
        };
      case 'apply_storage_lifecycle':
        return {
          title: tr('Run lifecycle sweep?'),
          body: tr(
            'Archive cold sessions and permanently prune stale tool traces across {count} eligible session(s) (~{size} reclaimable). Conversation messages stay searchable.',
            {
              count: req.items,
              size: formatStorageBytes(req.bytes),
            },
          ),
          confirm: tr('Run now'),
        };
    }
  };

  const c = () => copy();
  return (
    <SettingsConfirm
      title={c().title}
      body={c().body}
      note={mayDeleteRooms ? tr('Deleting rooms keeps agents outside this selection.') : undefined}
      error={props.error}
      confirm={c().confirm}
      destructive
      disabled={props.busy}
      onConfirm={() => props.onConfirm()}
      onCancel={props.onCancel}
    />
  );
}
