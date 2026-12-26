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

import { platform, signal, Text, View } from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import { Icon } from '../../products/maka/workbench/app/Icon';
import { tr } from '../../products/maka/workbench/app/locale';
import { SettingsAnchor } from '../../products/maka/workbench/app/SettingsAnchor';
import {
  SettingsButton,
  SettingsRow,
  SettingsSection,
  SettingsSwitchControl,
} from '../../products/maka/workbench/app/SettingsPage';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  dropdownMotionProps,
  floatingStyle,
  fontWeights,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
} from '../../products/maka/workbench/app/ui';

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
  if (!account.enabled) {
    return { label: labels.disabled, color: C.muted };
  }
  switch (account.status) {
    case 'connected':
      return { label: labels.connected, color: C.success };
    case 'connecting':
      return { label: labels.connecting, color: C.secondary };
    case 'reconnecting':
      return { label: labels.reconnecting, color: C.secondary };
    case 'awaiting_login':
      return { label: labels.awaitingLogin, color: C.secondary };
    case 'stopped':
      return {
        label: account.credentialConfigured === false ? labels.awaitingLogin : labels.stopped,
        color: C.muted,
      };
    case 'error':
      return { label: labels.error, color: C.danger };
    default:
      return { label: labels.unknown(account.status), color: C.secondary };
  }
}

export function ChannelTestBanner(props: {
  message: () => { ok: boolean; text: string } | null;
  connectedLabel: string;
  errorLabel: string;
}) {
  return (
    <If when={props.message() !== null}>
      <SettingsSection>
        <SettingsRow
          label={props.message()!.text}
          detail={
            <Text
              style={{
                ...captionTextStyle,
                fontWeight: fontWeights.medium,
                color: props.message()!.ok ? C.success : C.danger,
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
  const terminal = platform.idiom === 'terminal';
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
          {...dropdownMotionProps('bottom', 'end')}
          popupStyle={floatingStyle()}
          trigger={
            <Button
              accessibilityLabel={props.moreLabel ?? tr('More')}
              disabled={props.busy()}
              style={{
                width: terminal ? 32 : 28,
                height: terminal ? 16 : 28,
                borderRadius: radius(8),
                alignItems: 'center',
                justifyContent: 'center',
              }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <Icon name="more" size={terminal ? 16 : 14} color={C.secondary} />
            </Button>
          }
        >
          <If when={Boolean(props.onTest && props.testLabel)}>
            <MenuItem
              accessibilityLabel={props.testLabel?.() ?? ''}
              disabled={isTestDisabled()}
              onSelect={() => props.onTest?.()}
              style={menuRowStyle()}
              hoverStyle={menuRowHoverStyle()}
              focusStyle={menuRowHoverStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <Text style={{ ...captionTextStyle, color: isTestDisabled() ? C.muted : C.text }}>
                {props.testLabel?.() ?? ''}
              </Text>
            </MenuItem>
          </If>
          <MenuItem
            accessibilityLabel={props.toggleLabel()}
            disabled={props.busy()}
            onSelect={props.onToggle}
            style={menuRowStyle()}
            hoverStyle={menuRowHoverStyle()}
            focusStyle={menuRowHoverStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Text style={{ ...captionTextStyle, color: props.busy() ? C.muted : C.text }}>
              {props.toggleLabel()}
            </Text>
          </MenuItem>
          <View style={[menuSeparatorStyle(), { pointerEvents: 'none' }]} />
          <MenuItem
            accessibilityLabel={props.removeLabel}
            disabled={props.busy()}
            onSelect={props.onRequestRemove}
            style={menuRowStyle()}
            hoverStyle={menuRowHoverStyle()}
            focusStyle={menuRowHoverStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Text style={{ ...captionTextStyle, color: props.busy() ? C.muted : C.danger }}>
              {props.removeLabel}
            </Text>
          </MenuItem>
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
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: approved() ? C.success : C.muted,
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
                              ...captionTextStyle,
                              fontWeight: fontWeights.medium,
                              color: C.text,
                            }}
                          >
                            {props.proactiveLabel}
                          </Text>
                          <Text style={{ ...captionTextStyle, color: C.muted }}>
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
