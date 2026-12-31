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

import { computed, effect, platform, Scroll, signal, Text, untracked, View, type JSX } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { ExternalAgentSettingsOwner } from './externalAgentSettingsState';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
import { tr } from './locale';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import {
  classifyExpiry,
  draftSharesExternalAgents,
  formatTokenCount,
  parseTokenLimit,
  tokenPresets,
  isPlausibleModelShareUri,
  isShareDraftValid,
  sourceStatusMeta,
  toggleConnectionSelection,
  toggleModelSelection,
  toggleRuntimeSelection,
  type ExpiryPreset,
  type ModelShareScopeMode,
  type ModelShareScopeSummary,
  type ModelShareSourceSummary,
  type ModelShareSummary,
  type ShareDraft,
  type ShareUsage,
  type TokenPreset,
  type SourceStatusKey,
  type StatusTone,
} from './modelShareCore';
import type { ModelShareSettingsOwner } from './modelShareState';
import type { ModelSettingsOwner } from './settings';
import { SettingsField, settingsFieldInputStyle } from './SettingsField';
import { SettingsButton, SettingsConfirm, SettingsRow, SettingsSection } from './SettingsPage';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  SegmentedControl,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSegmentedRecipe,
  resolveSegmentedThumbStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
  type ResolvedTheme,
} from '@maka-agent/ui';

function resolveInputTextStyle(theme: ResolvedTheme) {
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  return {
    fontSize: touch ? 16 : FONT_SIZES.body,
    lineHeight: theme.terminal ? 16 : touch ? 22 : 20,
  };
}

const FALLBACK_EXTERNAL_RUNTIMES = [
  { id: 'codex', name: 'Codex' },
  { id: 'claude', name: 'Claude Code' },
  { id: 'antigravity', name: 'Antigravity' },
] as const;

export function formatShareScopeSummary(summary: ModelShareScopeSummary): string {
  const parts: string[] = [];
  if (summary.modelsMode === 'all') {
    parts.push(tr('All models'));
  } else if (summary.modelsMode === 'selected') {
    if (summary.connectionCount > 0 && summary.modelCount > 0) {
      parts.push(
        tr('{connections} connections, {models} models', {
          connections: summary.connectionCount,
          models: summary.modelCount,
        }),
      );
    } else if (summary.connectionCount > 0) {
      parts.push(tr('{count} connections', { count: summary.connectionCount }));
    } else if (summary.modelCount > 0) {
      parts.push(tr('{count} models', { count: summary.modelCount }));
    }
  }
  if (summary.externalMode === 'all') {
    parts.push(tr('All external agents'));
  } else if (summary.externalMode === 'selected' && summary.externalCount > 0) {
    parts.push(tr('{count} external agents', { count: summary.externalCount }));
  }
  return parts.join(' · ');
}

export function formatShareExpiry(expiresAtMs: number | null | undefined): string {
  const status = classifyExpiry(expiresAtMs, Date.now());
  switch (status.kind) {
    case 'never':
      return tr('Never expires');
    case 'expired':
      return tr('Expired');
    case 'minutes':
      return tr('Expires in {count}m', { count: status.count });
    case 'hours':
      return tr('Expires in {count}h', { count: status.count });
    case 'days':
      return tr('Expires in {count}d', { count: status.count });
  }
}

function sourceStatusLabel(key: SourceStatusKey): string {
  switch (key) {
    case 'online':
      return tr('Online');
    case 'offline':
      return tr('Offline');
    case 'connecting':
      return tr('Connecting');
    case 'revoked':
      return tr('Revoked');
    case 'expired':
      return tr('Expired');
    case 'exhausted':
      return tr('Exhausted');
    case 'needs_new_link':
      return tr('Needs new link');
  }
}

function toneColor(theme: ResolvedTheme, tone: StatusTone): string {
  switch (tone) {
    case 'success':
      return theme.colors.success;
    case 'warning':
      return theme.colors.warning;
    case 'danger':
      return theme.colors.danger;
    case 'muted':
      return theme.colors.muted;
  }
}

function StatusBadge(props: { tone: StatusTone; label: string; usage: ShareUsage }) {
  const theme = () => useResolvedTheme();
  const count = () => {
    const used = formatTokenCount(props.usage.tokensUsed);
    return props.usage.tokenLimit ? used + ' / ' + formatTokenCount(props.usage.tokenLimit) : used;
  };
  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
      <If
        when={!theme().terminal}
        else={
          <Text
            style={{ ...resolveSecondaryTextStyle(theme()), color: toneColor(theme(), props.tone) }}
          >
            ●
          </Text>
        }
      >
        <View
          style={{
            width: 7,
            height: 7,
            borderRadius: 4,
            backgroundColor: toneColor(theme(), props.tone),
            flexShrink: 0,
          }}
        />
      </If>
      <Text
        style={{ ...resolveSecondaryTextStyle(theme()), color: toneColor(theme(), props.tone) }}
      >
        {props.label}
      </Text>
      <If when={props.usage.tokenLimit || props.usage.tokensUsed > 0}>
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: theme().colors.secondary,
            fontVariant: ['tabular-nums'],
          }}
        >
          {tr('{count} tokens', { count: count() })}
        </Text>
        <If when={!theme().terminal && props.usage.tokenLimit}>
          <View
            style={{
              height: 3,
              width: 64,
              borderRadius: 2,
              backgroundColor: withAlpha(theme().colors.text, 0.1),
            }}
          >
            <View
              style={{
                height: 3,
                borderRadius: 2,
                width: `${Math.min(100, (100 * props.usage.tokensUsed) / props.usage.tokenLimit!)}%`,
                backgroundColor:
                  props.usage.tokensUsed >= props.usage.tokenLimit!
                    ? theme().colors.warning
                    : theme().colors.accent,
              }}
            />
          </View>
        </If>
      </If>
    </View>
  );
}

function SegmentedBar<T extends string>(props: {
  label?: string;
  options: readonly { value: T; label: string }[];
  value: T;
  wrap?: boolean;
  disabled?: boolean;
  onChange(value: T): void;
}) {
  const theme = () => useResolvedTheme();
  const segRecipe = () => resolveSegmentedRecipe(theme(), { size: 'sm' });
  if (props.wrap) {
    return (
      <View
        accessibilityLabel={props.label}
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          gap: theme().terminal ? 4 : 2,
          ...(theme().terminal
            ? {}
            : {
                padding: segRecipe().wellPadding,
                borderRadius: segRecipe().wellRadius,
                backgroundColor: segRecipe().wellBackgroundColor,
                alignSelf: 'flex-start' as const,
              }),
        }}
      >
        <Each of={props.options} key={(opt) => opt.value}>
          {(opt) => (
            <SettingsButton
              label={opt().label}
              tone={opt().value === props.value ? undefined : 'quiet'}
              style={opt().value === props.value ? resolveSegmentedThumbStyle(theme()) : undefined}
              disabled={props.disabled}
              onPress={() => props.onChange(opt().value)}
            />
          )}
        </Each>
      </View>
    );
  }
  return (
    <SegmentedControl
      size="sm"
      accessibilityLabel={props.label}
      options={props.options}
      value={props.value}
      disabled={props.disabled}
      onChange={props.onChange}
    />
  );
}

function CheckRow(props: {
  label: string;
  detail?: string;
  checked: boolean;
  indeterminate?: boolean;
  disabled?: boolean;
  indent?: boolean;
  trailing?: JSX.Element;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const rowText = () => resolveInteractiveSurfaceTextColors(theme(), 'sheet');
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        paddingLeft: props.indent ? 24 : 0,
      }}
    >
      <Button
        emphasis="quiet"
        surface="sheet"
        accessibilityLabel={props.label}
        disabled={props.disabled}
        onPress={props.onPress}
        style={{
          flex: 1,
          minWidth: 0,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          gap: 10,
          paddingVertical: theme().terminal ? 2 : 6,
          paddingHorizontal: theme().terminal ? 0 : 8,
          borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
        }}
        focusVisibleStyle={resolveFocusRingStyle(theme())}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <View
          style={{
            width: 16,
            height: 16,
            borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 4),
            borderWidth: theme().geometry.lineWidth,
            borderColor:
              props.checked || props.indeterminate ? theme().colors.accent : theme().colors.line,
            backgroundColor:
              props.checked || props.indeterminate ? theme().colors.accent : 'transparent',
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <If when={props.checked}>
            <Icon name="check" size={12} color={theme().colors.onAccent} />
          </If>
          <If when={!props.checked && props.indeterminate}>
            <Icon name="minus" size={12} color={theme().colors.onAccent} />
          </If>
        </View>
        <Text
          style={[
            { ...resolveReadingTextStyle(theme()), color: rowText().text, flex: 1, minWidth: 0 },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.label}
        </Text>
        <If when={props.detail}>
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: rowText().muted,
              flexShrink: 0,
            }}
          >
            {props.detail}
          </Text>
        </If>
      </Button>
      {props.trailing}
    </View>
  );
}

export function SharedSourceRow(props: {
  source: ModelShareSourceSummary;
  disabled?: boolean;
  onUpdateLink(): void;
  onDisconnect(): void;
}) {
  const theme = () => useResolvedTheme();
  const meta = () => sourceStatusMeta(props.source);
  const title = () =>
    props.source.note.trim()
      ? props.source.providerName + ' · ' + props.source.note.trim()
      : props.source.providerName;
  const description = () => {
    const parts = [tr('Shared'), formatShareScopeSummary(props.source.scopeSummary)];
    if (props.source.expiresAtMs) {
      parts.push(formatShareExpiry(props.source.expiresAtMs));
    }
    return parts.filter(Boolean).join(' · ');
  };
  const showUpdateLink = () =>
    meta().key === 'needs_new_link' ||
    (props.source.state === 'exhausted' && props.source.needsReconnectTicket);
  return (
    <SettingsRow
      label={title()}
      description={description()}
      leading={<Icon name="link" color={theme().colors.secondary} />}
      detail={
        <StatusBadge
          usage={props.source}
          tone={meta().tone}
          label={sourceStatusLabel(meta().key)}
        />
      }
      trailing={
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <If when={showUpdateLink()}>
            <SettingsButton
              label={tr('Update link')}
              disabled={props.disabled}
              onPress={props.onUpdateLink}
            />
          </If>
          <SettingsButton
            label={tr('Disconnect')}
            tone="quiet"
            disabled={props.disabled}
            onPress={props.onDisconnect}
          />
        </View>
      }
    />
  );
}

export function SharedByMeSection(props: { shares: ModelShareSettingsOwner; disabled?: boolean }) {
  const shares = props.shares;
  const actionDisabled = () => Boolean(props.disabled) || shares.operationBlocked();
  return (
    <If when={shares.hasProviderShares()}>
      <SettingsSection title={tr('Shared')}>
        <Each of={shares.pendingInvites()} key={(item) => item.shareId}>
          {(item) => {
            const label = () => item().note.trim() || tr('Pending invite');
            const description = () => {
              const parts = [formatShareScopeSummary(item().scopeSummary)];
              if (item().grantExpiresAtMs) {
                parts.push(formatShareExpiry(item().grantExpiresAtMs));
              }
              return parts.filter(Boolean).join(' · ');
            };
            return (
              <SettingsRow
                label={label()}
                description={description()}
                detail={
                  <StatusBadge
                    usage={item()}
                    tone="warning"
                    label={tr('Pending') + ' · ' + formatShareExpiry(item().inviteExpiresAtMs)}
                  />
                }
                trailing={
                  <View
                    style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}
                  >
                    <SettingsButton
                      label={tr('Reissue link')}
                      tone="quiet"
                      disabled={actionDisabled()}
                      onPress={() => void shares.reissueInvite(item())}
                    />
                    <SettingsButton
                      label={tr('Revoke')}
                      tone="danger"
                      disabled={actionDisabled()}
                      onPress={() => shares.confirmRemove({ kind: 'revoke-share', share: item() })}
                    />
                  </View>
                }
              />
            );
          }}
        </Each>
        <Each of={shares.connectedGrants()} key={(item) => item.shareId}>
          {(item) => {
            const label = () => item().consumerName.trim() || tr('Connected device');
            const description = () => {
              const parts = [
                item().note.trim(),
                formatShareScopeSummary(item().scopeSummary),
                item().grantExpiresAtMs ? formatShareExpiry(item().grantExpiresAtMs) : '',
              ];
              return parts.filter(Boolean).join(' · ');
            };
            const statusTone = (): StatusTone =>
              item().status === 'expired'
                ? 'danger'
                : item().status === 'exhausted'
                  ? 'warning'
                  : item().connected
                    ? 'success'
                    : 'muted';
            const statusLabel = () =>
              item().status === 'expired'
                ? tr('Expired')
                : item().status === 'exhausted'
                  ? tr('Exhausted')
                  : item().connected
                    ? tr('Online')
                    : tr('Offline');
            return (
              <SettingsRow
                label={label()}
                description={description()}
                detail={<StatusBadge usage={item()} tone={statusTone()} label={statusLabel()} />}
                trailing={
                  <View
                    style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}
                  >
                    <SettingsButton
                      label={tr('Edit')}
                      tone="quiet"
                      disabled={actionDisabled()}
                      onPress={() => shares.openEdit(item())}
                    />
                    <SettingsButton
                      label={tr('Revoke')}
                      tone="danger"
                      disabled={actionDisabled()}
                      onPress={() => shares.confirmRemove({ kind: 'revoke-share', share: item() })}
                    />
                  </View>
                }
              />
            );
          }}
        </Each>
      </SettingsSection>
    </If>
  );
}

export function ModelShareDialogs(props: {
  owner: ModelSettingsOwner;
  shares: ModelShareSettingsOwner;
  externalAgents?: ExternalAgentSettingsOwner;
}) {
  const { owner, shares } = props;
  const expandedConnections = signal<Record<string, boolean>>({});

  const modelsByConnection = computed(() => {
    const map = new Map<string, { modelId: string; label: string }[]>();
    for (const choice of owner.modelChoices()) {
      const connId = choice.selection.connectionId;
      const list = map.get(connId);
      const entry = { modelId: choice.selection.modelId, label: choice.label };
      if (list) list.push(entry);
      else map.set(connId, [entry]);
    }
    return map;
  });

  const externalRuntimeChoices = computed(() => {
    const known = props.externalAgents?.runtimes() ?? [];
    if (known.length > 0) {
      return known.map((r) => ({ id: r.id, name: r.name, enabled: r.enabled }));
    }
    return FALLBACK_EXTERNAL_RUNTIMES.map((r) => ({ id: r.id, name: r.name, enabled: false }));
  });

  const toggleExpand = (connectionId: string) => {
    const current = expandedConnections();
    expandedConnections.set({ ...current, [connectionId]: !current[connectionId] });
  };

  const shareDialog = shares.shareDialog;
  const connectDialog = shares.connectDialog;
  const theme = () => useResolvedTheme();
  const removalTarget = shares.removalTarget;

  const formKey = computed(() => {
    const current = shareDialog();
    if (!current || current.kind !== 'form') return null;
    return current.draft.mode + ':' + (current.draft.shareId ?? '');
  });

  effect(() => {
    const key = formKey();
    if (!key) {
      expandedConnections.set({});
      return;
    }
    const current = untracked(shareDialog);
    if (!current || current.kind !== 'form') return;
    const initial: Record<string, boolean> = {};
    for (const ref of current.draft.selectedModels) {
      initial[ref.connectionId] = true;
    }
    expandedConnections.set(initial);
  });

  return (
    <>
      <If when={shareDialog()?.kind === 'link'}>
        {() => {
          const linkDialog = () => {
            const current = shareDialog();
            return current && current.kind === 'link' ? current : null;
          };
          return (
            <ModalDialog
              size="form"
              accessibilityLabel={
                linkDialog()?.reissued ? tr('New share link ready') : tr('Share link ready')
              }
              onCancel={shares.closeShareDialog}
            >
              <DialogHeader
                title={linkDialog()?.reissued ? tr('New share link ready') : tr('Share link ready')}
                detail={tr(
                  'This one-time link is shown only once. If you lose it, you can reissue a new link from the shared list.',
                )}
              />
              <View
                style={{
                  padding: theme().terminal ? 4 : 12,
                  borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
                  backgroundColor: theme().surfaces.group.background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.lineSoft,
                  gap: 8,
                }}
              >
                <Input
                  accessibilityLabel={tr('Share link')}
                  value={linkDialog()?.delivery.uri ?? ''}
                  readonly
                  style={{
                    ...resolveInputTextStyle(theme()),
                    fontFamily: 'monospace',
                    fontSize: FONT_SIZES.secondary,
                    color: theme().colors.text,
                    placeholderColor: theme().colors.muted,
                    backgroundColor: 'transparent',
                    borderWidth: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                  }}
                />
                <Text
                  style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                >
                  {formatShareExpiry(linkDialog()?.delivery.inviteExpiresAtMs)}
                </Text>
              </View>
              <DialogFooter>
                <SettingsButton label={tr('Done')} tone="quiet" onPress={shares.closeShareDialog} />
                <SettingsButton
                  label={shares.copiedUri() ? tr('Copied') : tr('Copy link')}
                  tone="primary"
                  icon={shares.copiedUri() ? 'check' : 'copy'}
                  onPress={() => {
                    const uri = linkDialog()?.delivery.uri;
                    if (uri) void shares.copyShareUri(uri);
                  }}
                />
              </DialogFooter>
            </ModalDialog>
          );
        }}
      </If>

      <If when={shareDialog()?.kind === 'link-missing'}>
        {() => {
          const missingDialog = () => {
            const current = shareDialog();
            return current && current.kind === 'link-missing' ? current : null;
          };
          return (
            <ModalDialog
              size="form"
              accessibilityLabel={tr('Share link unavailable')}
              onCancel={shares.closeShareDialog}
            >
              <DialogHeader
                title={tr('Share link unavailable')}
                detail={
                  missingDialog()?.reissued
                    ? tr(
                        'The previous link was replaced, but the new one-time link could not be delivered. Reissue a link to generate a fresh one.',
                      )
                    : tr(
                        'Your share was created, but the one-time link could not be delivered. Reissue a link to generate a fresh one.',
                      )
                }
              />
              <DialogFooter>
                <SettingsButton
                  label={tr('Done')}
                  tone="quiet"
                  disabled={shares.operationBlocked()}
                  onPress={shares.closeShareDialog}
                />
                <SettingsButton
                  label={tr('Reissue link')}
                  tone="primary"
                  disabled={shares.operationBlocked()}
                  onPress={() => {
                    const summary = missingDialog()?.summary;
                    if (summary) void shares.reissueInvite(summary);
                  }}
                />
              </DialogFooter>
            </ModalDialog>
          );
        }}
      </If>

      <If when={shareDialog()?.kind === 'form'}>
        {() => {
          const initialDialog = shareDialog() as Extract<
            NonNullable<ReturnType<typeof shareDialog>>,
            { kind: 'form' }
          >;
          const draft = () => {
            const current = shareDialog();
            return current && current.kind === 'form' ? current.draft : initialDialog.draft;
          };
          const submitting = () => {
            const current = shareDialog();
            return current && current.kind === 'form' ? current.submitting : false;
          };
          const formError = () => {
            const current = shareDialog();
            return current && current.kind === 'form' ? current.error : null;
          };
          const modelModes: { value: ModelShareScopeMode; label: string }[] = [
            { value: 'selected', label: tr('Selected') },
            { value: 'all', label: tr('All models') },
            { value: 'none', label: tr('None') },
          ];
          const externalModes: { value: ModelShareScopeMode; label: string }[] = [
            { value: 'none', label: tr('None') },
            { value: 'selected', label: tr('Selected') },
            { value: 'all', label: tr('All') },
          ];
          const tokenOptions = (): { value: TokenPreset; label: string }[] => {
            const options: { value: TokenPreset; label: string }[] = [
              { value: 'unlimited', label: tr('Unlimited') },
              ...tokenPresets.map((value) => ({ value, label: value })),
              { value: 'custom', label: tr('Custom') },
            ];
            if (draft().existingTokenLimit !== null) {
              options.unshift({ value: 'keep', label: tr('Keep current') });
            }
            return options;
          };
          const expiryOptions = (): { value: ExpiryPreset; label: string }[] => {
            const base: { value: ExpiryPreset; label: string }[] = [
              { value: 'never', label: tr('Never expires') },
              { value: '24h', label: tr('24 hours') },
              { value: '7d', label: tr('7 days') },
              { value: '30d', label: tr('30 days') },
            ];
            if (draft().mode === 'edit' && draft().existingGrantExpiresAtMs !== null) {
              return [{ value: 'keep', label: tr('Keep current') }, ...base];
            }
            return base;
          };

          return (
            <ModalDialog
              size="form"
              accessibilityLabel={draft().mode === 'create' ? tr('Share models') : tr('Edit share')}
              onCancel={shares.closeShareDialog}
            >
              <DialogHeader
                title={draft().mode === 'create' ? tr('Share models') : tr('Edit share')}
              />
              <Scroll
                style={{ flexShrink: 1, minHeight: 0 }}
                contentStyle={{ gap: 16, paddingRight: theme().terminal ? 0 : 12 }}
              >
                <View style={{ gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                    }}
                  >
                    {tr('Models')}
                  </Text>
                  <SegmentedBar
                    label={tr('Models')}
                    options={modelModes}
                    value={draft().modelsMode}
                    disabled={submitting()}
                    onChange={(mode) => shares.updateDraft((d) => ({ ...d, modelsMode: mode }))}
                  />
                  <If when={draft().modelsMode === 'selected'}>
                    <View
                      style={{
                        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: theme().colors.lineSoft,
                        padding: theme().terminal ? 4 : 8,
                        gap: 4,
                      }}
                    >
                      <If
                        when={owner.connections().length > 0}
                        else={
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(theme()),
                              color: theme().colors.muted,
                            }}
                          >
                            {tr('No local connections configured.')}
                          </Text>
                        }
                      >
                        <Each of={owner.connections()} key={(conn) => conn.basis.connectionId}>
                          {(conn) => {
                            const connId = () => conn().basis.connectionId;
                            const models = () => modelsByConnection().get(connId()) ?? [];
                            const wholeSelected = () =>
                              draft().selectedConnectionIds.includes(connId());
                            const pickedModelsCount = () =>
                              draft().selectedModels.filter((m) => m.connectionId === connId())
                                .length;
                            const partial = () => !wholeSelected() && pickedModelsCount() > 0;
                            const expanded = () => Boolean(expandedConnections()[connId()]);
                            return (
                              <View style={{ gap: 2 }}>
                                <CheckRow
                                  label={conn().name}
                                  detail={
                                    wholeSelected()
                                      ? tr('All models')
                                      : partial()
                                        ? tr('{count} selected', { count: pickedModelsCount() })
                                        : tr('{count} models', { count: conn().enabledModelCount })
                                  }
                                  checked={wholeSelected()}
                                  indeterminate={partial()}
                                  disabled={submitting()}
                                  onPress={() =>
                                    shares.updateDraft((d) =>
                                      toggleConnectionSelection(d, connId()),
                                    )
                                  }
                                  trailing={
                                    <If when={models().length > 0}>
                                      <SettingsButton
                                        label={expanded() ? tr('Hide models') : tr('Choose models')}
                                        tone="quiet"
                                        disabled={submitting()}
                                        onPress={() => toggleExpand(connId())}
                                      />
                                    </If>
                                  }
                                />
                                <If when={expanded() && models().length > 0}>
                                  <Each of={models()} key={(m) => m.modelId}>
                                    {(m) => {
                                      const checked = () =>
                                        wholeSelected() ||
                                        draft().selectedModels.some(
                                          (ref) =>
                                            ref.connectionId === connId() &&
                                            ref.modelId === m().modelId,
                                        );
                                      return (
                                        <CheckRow
                                          label={m().label}
                                          checked={checked()}
                                          disabled={submitting()}
                                          indent
                                          onPress={() =>
                                            shares.updateDraft((d) =>
                                              toggleModelSelection(
                                                d,
                                                connId(),
                                                m().modelId,
                                                models().map((item) => item.modelId),
                                              ),
                                            )
                                          }
                                        />
                                      );
                                    }}
                                  </Each>
                                </If>
                              </View>
                            );
                          }}
                        </Each>
                      </If>
                    </View>
                  </If>
                </View>

                <View style={{ gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                    }}
                  >
                    {tr('External agents')}
                  </Text>
                  <SegmentedBar
                    label={tr('External agents')}
                    options={externalModes}
                    value={draft().externalMode}
                    disabled={submitting()}
                    onChange={(mode) => shares.updateDraft((d) => ({ ...d, externalMode: mode }))}
                  />
                  <If when={draft().externalMode === 'selected'}>
                    <View
                      style={{
                        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: theme().colors.lineSoft,
                        padding: theme().terminal ? 4 : 8,
                        gap: 4,
                      }}
                    >
                      <Each of={externalRuntimeChoices()} key={(rt) => rt.id}>
                        {(rt) => (
                          <CheckRow
                            label={rt().name}
                            detail={rt().enabled ? undefined : tr('Disabled')}
                            checked={draft().selectedRuntimes.includes(rt().id)}
                            disabled={submitting()}
                            onPress={() =>
                              shares.updateDraft((d) => toggleRuntimeSelection(d, rt().id))
                            }
                          />
                        )}
                      </Each>
                    </View>
                  </If>
                  <If when={draftSharesExternalAgents(draft())}>
                    <InlineCallout
                      tone="warning"
                      message={tr(
                        'External agents run on your computer using your signed-in CLI accounts and quotas.',
                      )}
                      detail={tr(
                        'Workspace tools come from the remote device, but external agents run without Maka system sandboxing and may access your local files, commands, and network with your OS user permissions. Only share with people you fully trust.',
                      )}
                    />
                  </If>
                </View>

                <SettingsField
                  label={tr('Note (optional)')}
                  value={draft().note}
                  placeholder={tr('e.g. Teammate laptop')}
                  disabled={submitting()}
                  change={(value) => shares.updateDraft((d) => ({ ...d, note: value }))}
                />

                <View style={{ gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                    }}
                  >
                    {tr('Expiration')}
                  </Text>
                  <SegmentedBar
                    label={tr('Expiration')}
                    wrap
                    options={expiryOptions()}
                    value={draft().expiryPreset}
                    disabled={submitting()}
                    onChange={(preset) =>
                      shares.updateDraft((d) => ({ ...d, expiryPreset: preset }))
                    }
                  />
                </View>

                <View style={{ gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                    }}
                  >
                    {tr('Token limit')}
                    {draft().existingTokenLimit !== null
                      ? ' · ' + formatTokenCount(draft().existingTokenLimit!)
                      : ''}
                  </Text>
                  <SegmentedBar
                    label={tr('Token limit')}
                    wrap
                    options={tokenOptions()}
                    value={draft().tokenPreset}
                    disabled={submitting()}
                    onChange={(tokenPreset) => shares.updateDraft((d) => ({ ...d, tokenPreset }))}
                  />
                  <If when={draft().tokenPreset === 'custom'}>
                    <SettingsField
                      label={tr('Custom token limit')}
                      value={draft().customTokens}
                      placeholder="250K, 50M, 1.5B"
                      disabled={submitting()}
                      change={(customTokens) => shares.updateDraft((d) => ({ ...d, customTokens }))}
                      error={
                        draft().customTokens && parseTokenLimit(draft().customTokens) === null
                          ? tr('Enter a positive token count, e.g. 50M.')
                          : undefined
                      }
                    />
                  </If>
                </View>

                <If when={formError()}>
                  <InlineCallout tone="danger" message={formError()!} />
                </If>
              </Scroll>
              <DialogFooter>
                <SettingsButton
                  label={tr('Cancel')}
                  tone="quiet"
                  disabled={submitting()}
                  onPress={shares.closeShareDialog}
                />
                <SettingsButton
                  label={draft().mode === 'create' ? tr('Create share link') : tr('Save changes')}
                  tone="primary"
                  disabled={
                    shares.operationBlocked() || submitting() || !isShareDraftValid(draft())
                  }
                  onPress={() => void shares.submitShareDialog()}
                />
              </DialogFooter>
            </ModalDialog>
          );
        }}
      </If>

      <If when={connectDialog() !== null}>
        {() => {
          const dialog = () => connectDialog()!;
          const preview = () => dialog().preview;
          const mismatch = () =>
            Boolean(
              dialog().expectedShareId &&
                preview() &&
                preview()!.shareId !== dialog().expectedShareId,
            );
          const blocked = () =>
            shares.operationBlocked() ||
            dialog().connecting ||
            dialog().previewing ||
            !isPlausibleModelShareUri(dialog().uri) ||
            Boolean(dialog().previewError) ||
            Boolean(preview()?.isSelf) ||
            Boolean(preview()?.expired) ||
            mismatch();

          return (
            <ModalDialog
              size="form"
              accessibilityLabel={
                dialog().targetSourceId ? tr('Update share link') : tr('Add shared models')
              }
              onCancel={shares.closeConnect}
            >
              <DialogHeader
                title={dialog().targetSourceId ? tr('Update share link') : tr('Add shared models')}
                detail={
                  dialog().targetSourceId && dialog().providerName
                    ? tr('Paste a new link from {name} to reconnect.', {
                        name: dialog().providerName!,
                      })
                    : tr('Paste a maka://model/… link shared from another Maka server.')
                }
              />
              <View style={{ gap: 12 }}>
                <Input
                  accessibilityLabel={tr('Share link')}
                  autoFocus
                  value={dialog().uri}
                  placeholder="maka://model/…"
                  readonly={dialog().connecting}
                  autoCapitalize="none"
                  autoCorrect={false}
                  onChange={({ value }) => shares.setConnectUri(value)}
                  onSubmit={() => {
                    if (!blocked()) void shares.submitConnect();
                    else shares.previewConnectNow();
                  }}
                  style={{
                    ...settingsFieldInputStyle(dialog().connecting),
                    ...(dialog().previewError ? { borderColor: theme().colors.danger } : {}),
                    fontFamily: 'monospace',
                    fontSize: FONT_SIZES.secondary,
                    ...(theme().terminal
                      ? { paddingHorizontal: 0, paddingVertical: 0, height: 16 }
                      : { height: 32 }),
                  }}
                  focusStyle={{ borderColor: theme().colors.accent }}
                />

                <If when={dialog().previewing}>
                  <Text
                    style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                  >
                    {tr('Verifying share link…')}
                  </Text>
                </If>

                <If when={dialog().previewError}>
                  <InlineCallout tone="danger" message={dialog().previewError!} />
                </If>

                <If when={preview()}>
                  {(p) => (
                    <View style={{ gap: 10 }}>
                      <View
                        style={{
                          padding: theme().terminal ? 4 : 12,
                          borderRadius: theme().terminal
                            ? 0
                            : resolveThemeNominalRadius(theme(), 10),
                          backgroundColor: theme().surfaces.group.background,
                          borderWidth: theme().geometry.lineWidth,
                          borderColor: theme().colors.lineSoft,
                          gap: 6,
                        }}
                      >
                        <Text
                          style={{
                            ...resolveReadingTextStyle(theme()),
                            fontWeight: FONT_WEIGHTS.medium,
                            color: theme().colors.text,
                          }}
                        >
                          {p().providerName}
                        </Text>
                        <If when={p().note?.trim()}>
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(theme()),
                              color: theme().colors.secondary,
                            }}
                          >
                            {p().note!.trim()}
                          </Text>
                        </If>
                        <Text
                          style={{
                            ...resolveSecondaryTextStyle(theme()),
                            color: theme().colors.muted,
                          }}
                        >
                          {[
                            formatShareScopeSummary(p().scopeSummary),
                            p().grantExpiresAtMs || !p().tokenLimit
                              ? formatShareExpiry(p().grantExpiresAtMs)
                              : '',
                            p().tokenLimit
                              ? tr('{count} tokens', { count: formatTokenCount(p().tokenLimit!) })
                              : '',
                          ]
                            .filter(Boolean)
                            .join(' · ')}
                        </Text>
                      </View>

                      <If when={p().alsoInSameServer}>
                        <InlineCallout
                          tone="info"
                          message={tr(
                            'This device is already connected on the same server. Connecting will still work, and duplicate models are deduplicated automatically.',
                          )}
                        />
                      </If>
                      <If when={p().isSelf}>
                        <InlineCallout
                          tone="danger"
                          message={tr('This link was created on this server.')}
                        />
                      </If>
                      <If when={p().expired}>
                        <InlineCallout
                          tone="danger"
                          message={tr(
                            'This share link has expired. Ask the owner to reissue a new link.',
                          )}
                        />
                      </If>
                      <If when={mismatch()}>
                        <InlineCallout
                          tone="danger"
                          message={tr('This link belongs to a different share.')}
                        />
                      </If>
                    </View>
                  )}
                </If>

                <If when={dialog().connectError}>
                  <InlineCallout tone="danger" message={dialog().connectError!} />
                </If>
              </View>
              <DialogFooter>
                <SettingsButton
                  label={tr('Cancel')}
                  tone="quiet"
                  disabled={dialog().connecting}
                  onPress={shares.closeConnect}
                />
                <SettingsButton
                  label={dialog().targetSourceId ? tr('Update link') : tr('Connect')}
                  tone="primary"
                  disabled={blocked()}
                  onPress={() => void shares.submitConnect()}
                />
              </DialogFooter>
            </ModalDialog>
          );
        }}
      </If>

      <If when={removalTarget()?.kind === 'revoke-share'}>
        {() => {
          const current = () => {
            const target = removalTarget();
            return target && target.kind === 'revoke-share' ? target.share : null;
          };
          const name = () =>
            current()?.consumerName.trim() || current()?.note.trim() || tr('this share');
          return (
            <SettingsConfirm
              title={tr('Revoke share?')}
              body={tr(
                'Access for {name} will stop immediately and in-flight requests will be cancelled.',
                { name: name() },
              )}
              confirm={tr('Revoke')}
              destructive
              disabled={shares.operationBlocked()}
              onConfirm={() => void shares.executeRemove()}
              onCancel={shares.cancelRemove}
            />
          );
        }}
      </If>

      <If when={removalTarget()?.kind === 'remove-source'}>
        {() => {
          const providerName = () => {
            const target = removalTarget();
            return target && target.kind === 'remove-source' ? target.source.providerName : '';
          };
          return (
            <SettingsConfirm
              title={tr('Disconnect shared models?')}
              body={tr('Models shared from {name} will be removed from this device.', {
                name: providerName(),
              })}
              confirm={tr('Disconnect')}
              destructive
              disabled={shares.operationBlocked()}
              onConfirm={() => void shares.executeRemove()}
              onCancel={shares.cancelRemove}
            />
          );
        }}
      </If>
    </>
  );
}
