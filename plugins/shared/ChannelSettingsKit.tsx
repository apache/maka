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

import { signal, Text, View } from 'nsh';
import {
  FONT_WEIGHTS,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { tr } from '../../products/maka/workbench/app/locale';
import { SettingsAnchor } from '../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsSwitchControl,
} from '../../products/maka/workbench/app/SettingsPage';

export interface ChannelStatusAccount {
  readonly enabled: boolean;
  readonly status: string;
  readonly credentialConfigured?: boolean;
}

export interface ChannelStatusLabels {
  readonly disabled: string;
  readonly connected: string;
  readonly connecting: string;
  readonly reconnecting: string;
  readonly awaitingLogin: string;
  readonly stopped: string;
  readonly error: string;
  readonly unknown: (status: string) => string;
}

export function channelStatusMeta(
  account: ChannelStatusAccount,
  labels: ChannelStatusLabels,
): { label: string; color: string } {
  const theme = useResolvedTheme();
  const groupFg = theme.surfaces.group.foregrounds;
  if (!account.enabled) {
    return { label: labels.disabled, color: groupFg.muted };
  }
  switch (account.status) {
    case 'connected':
      return {
        label: labels.connected,
        color: resolveSurfaceStatusForeground(theme, 'group', 'success'),
      };
    case 'connecting':
      return { label: labels.connecting, color: groupFg.secondary };
    case 'reconnecting':
      return { label: labels.reconnecting, color: groupFg.secondary };
    case 'awaiting_login':
      return { label: labels.awaitingLogin, color: groupFg.secondary };
    case 'stopped':
      return {
        label: account.credentialConfigured === false ? labels.awaitingLogin : labels.stopped,
        color: groupFg.muted,
      };
    case 'error':
      return {
        label: labels.error,
        color: resolveSurfaceStatusForeground(theme, 'group', 'danger'),
      };
    default:
      return { label: labels.unknown(account.status), color: groupFg.secondary };
  }
}

export function ChannelTestBanner(props: {
  message: () => { ok: boolean; text: string } | null;
  connectedLabel: string;
  errorLabel: string;
}) {
  const theme = () => useResolvedTheme();
  return (
    <If when={props.message() !== null}>
      <SettingsSection>
        <SettingsRow
          label={props.message()!.text}
          detail={
            <Text
              style={{
                fontSize: theme().typography.fontSizes.secondary,
                lineHeight: proportionalLineHeight(
                  theme().typography.fontSizes.secondary,
                  theme().terminal,
                ),
                fontWeight: FONT_WEIGHTS.medium,
                color: resolveSurfaceStatusForeground(
                  theme(),
                  'group',
                  props.message()!.ok ? 'success' : 'danger',
                ),
              }}
            >
              {props.message()!.ok ? props.connectedLabel : props.errorLabel}
            </Text>
          }
        />
      </SettingsSection>
    </If>
  );
}

export function ChannelAccountActions(props: {
  confirming: () => boolean;
  busy: () => boolean;
  primaryLabel: string;
  primaryDisabled?: () => boolean;
  onPrimary: () => void;
  testLabel?: () => string;
  testDisabled?: () => boolean;
  onTest?: () => void;
  toggleLabel: () => string;
  onToggle: () => void;
  removeLabel: string;
  confirmRemoveLabel: string;
  cancelRemoveLabel: string;
  onRequestRemove: () => void;
  onConfirmRemove: () => void;
  onCancelRemove: () => void;
  moreLabel?: string;
}) {
  const theme = () => useResolvedTheme();
  const menuOpen = signal(false);
  const isTestDisabled = () => (props.testDisabled ? props.testDisabled() : props.busy());
  return (
    <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
      <If when={!props.confirming()}>
        <SettingsButton
          label={props.primaryLabel}
          disabled={props.primaryDisabled ? props.primaryDisabled() : props.busy()}
          onPress={props.onPrimary}
        />
        <Menu
          align="end"
          offset={6}
          margin={8}
          onOpenChange={({ open }) => menuOpen.set(open)}
          trigger={
            <IconButton
              icon="more"
              label={props.moreLabel ?? tr('More')}
              tooltip={menuOpen() ? false : undefined}
              emphasis="quiet"
              surface="group"
              size="md"
              iconSize={theme().terminal ? 16 : 14}
              style={theme().terminal ? { width: 32, minHeight: 16, height: 16 } : undefined}
              disabled={props.busy()}
            />
          }
        >
          <If when={Boolean(props.onTest && props.testLabel)}>
            <MenuItem
              label={props.testLabel?.() ?? ''}
              disabled={isTestDisabled()}
              onSelect={() => props.onTest?.()}
            />
          </If>
          <MenuItem label={props.toggleLabel()} disabled={props.busy()} onSelect={props.onToggle} />
          <MenuSeparator />
          <MenuItem
            label={props.removeLabel}
            destructive
            disabled={props.busy()}
            onSelect={props.onRequestRemove}
          />
        </Menu>
      </If>
      <If when={props.confirming()}>
        <SettingsButton
          label={props.confirmRemoveLabel}
          tone="danger"
          disabled={props.busy()}
          onPress={props.onConfirmRemove}
        />
        <SettingsButton label={props.cancelRemoveLabel} onPress={props.onCancelRemove} />
      </If>
    </View>
  );
}

export interface ChannelPairingItem<Account, Pairing> {
  readonly key: string;
  readonly account: Account;
  readonly pairing: Pairing & {
    readonly senderId: string;
    readonly conversationId: string;
    readonly decision: string;
    readonly proactiveEnabled?: boolean;
  };
}

export function ChannelPairingsSections<
  Account,
  Pairing extends {
    readonly senderId: string;
    readonly conversationId: string;
    readonly decision: string;
    readonly proactiveEnabled?: boolean;
  },
>(props: {
  anchorId: string;
  pending: () => readonly ChannelPairingItem<Account, Pairing>[];
  reviewed: () => readonly ChannelPairingItem<Account, Pairing>[];
  loading?: () => boolean;
  busy: () => boolean;
  pendingTitle: string;
  pendingNote?: string;
  reviewedTitle: string;
  emptyLabel?: string;
  senderLabel: (entry: ChannelPairingItem<Account, Pairing>) => string;
  accountMeta: (entry: ChannelPairingItem<Account, Pairing>) => string;
  approveLabel: string;
  denyLabel: string;
  revokeLabel: string;
  approvedBadge: string;
  deniedBadge: string;
  proactiveLabel: string;
  proactiveNote: string;
  proactiveAccessibility: (entry: ChannelPairingItem<Account, Pairing>) => string;
  onDecide: (account: Account, pairing: Pairing, decision: 'approved' | 'denied') => void;
  onToggleProactive: (account: Account, pairing: Pairing, enabled: boolean) => void;
}) {
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: theme().typography.fontSizes.secondary,
    lineHeight: proportionalLineHeight(theme().typography.fontSizes.secondary, theme().terminal),
  });
  const revealed = signal(false);
  return (
    <SettingsAnchor id={props.anchorId} onReveal={() => revealed.set(true)}>
      <If
        when={
          revealed() &&
          !props.loading?.() &&
          props.pending().length === 0 &&
          props.reviewed().length === 0 &&
          Boolean(props.emptyLabel)
        }
      >
        <SettingsSection title={props.pendingTitle} note={props.pendingNote}>
          <SettingsRow label={props.emptyLabel!} tone="muted" />
        </SettingsSection>
      </If>
      <If when={props.pending().length > 0}>
        <SettingsSection title={props.pendingTitle} note={props.pendingNote}>
          <Each<ChannelPairingItem<Account, Pairing>> of={props.pending()} key={(row) => row.key}>
            {(entry) => (
              <SettingsRow
                strongLabel
                label={props.senderLabel(entry())}
                description={props.accountMeta(entry())}
                trailing={
                  <View class="flex-row items-center gap-2" style={{ flexShrink: 0 }}>
                    <SettingsButton
                      label={props.approveLabel}
                      disabled={props.busy()}
                      onPress={() => props.onDecide(entry().account, entry().pairing, 'approved')}
                    />
                    <SettingsButton
                      label={props.denyLabel}
                      tone="danger"
                      disabled={props.busy()}
                      onPress={() => props.onDecide(entry().account, entry().pairing, 'denied')}
                    />
                  </View>
                }
              />
            )}
          </Each>
        </SettingsSection>
      </If>

      <If when={props.reviewed().length > 0}>
        <SettingsSection title={props.reviewedTitle}>
          <Each<ChannelPairingItem<Account, Pairing>> of={props.reviewed()} key={(row) => row.key}>
            {(entry) => {
              const approved = () => entry().pairing.decision === 'approved';
              return (
                <SettingsRow
                  label={props.senderLabel(entry())}
                  description={props.accountMeta(entry())}
                  detail={
                    <Text
                      style={{
                        ...captionStyle(),
                        fontWeight: FONT_WEIGHTS.medium,
                        color: approved()
                          ? resolveSurfaceStatusForeground(theme(), 'group', 'success')
                          : theme().surfaces.group.foregrounds.muted,
                      }}
                    >
                      {approved() ? props.approvedBadge : props.deniedBadge}
                    </Text>
                  }
                  below={
                    <If when={approved()}>
                      <View
                        style={{
                          flexDirection: 'row',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                          columnGap: 12,
                          rowGap: 6,
                          paddingTop: 8,
                        }}
                      >
                        <View style={{ flex: 1, minWidth: 180, gap: 2 }}>
                          <Text
                            style={{
                              ...captionStyle(),
                              fontWeight: FONT_WEIGHTS.medium,
                              color: theme().surfaces.group.foregrounds.text,
                            }}
                          >
                            {props.proactiveLabel}
                          </Text>
                          <Text
                            style={{
                              ...captionStyle(),
                              color: theme().surfaces.group.foregrounds.muted,
                            }}
                          >
                            {props.proactiveNote}
                          </Text>
                        </View>
                        <SettingsSwitchControl
                          accessibilityLabel={props.proactiveAccessibility(entry())}
                          checked={entry().pairing.proactiveEnabled === true}
                          disabled={props.busy()}
                          onChange={() =>
                            props.onToggleProactive(
                              entry().account,
                              entry().pairing,
                              entry().pairing.proactiveEnabled !== true,
                            )
                          }
                        />
                      </View>
                    </If>
                  }
                  trailing={
                    <SettingsButton
                      label={approved() ? props.revokeLabel : props.approveLabel}
                      tone={approved() ? 'danger' : undefined}
                      disabled={props.busy()}
                      onPress={() =>
                        props.onDecide(
                          entry().account,
                          entry().pairing,
                          approved() ? 'denied' : 'approved',
                        )
                      }
                    />
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>
    </SettingsAnchor>
  );
}
