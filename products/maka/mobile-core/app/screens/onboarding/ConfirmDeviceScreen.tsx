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

import { ConnectionDiagnostics } from '../ConnectionDiagnostics';
import {
  type InputRef,
  keyboardFrame,
  platform,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
} from 'nsh';
import { Input, NavPage } from 'nsh/base';

import { pathLabel } from '../../bridge';
import { tr } from '../../locale';
import {
  cancelActivePairing,
  confirmPendingPairing,
  currentDeviceLabel,
  currentPairingError,
  currentPendingTicket,
  isPairingBusy,
  setDeviceLabel,
} from '../../state/hostPool';
import { createTextCopy } from '../../copyText';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, Icon, InsetGroup, ScreenHeader } from '../../ui';

export function ConfirmDeviceScreen(props: { onCancelled: () => void; onConfirmed: () => void }) {
  const insets = safeAreaInsets();
  const ios = platform.os === 'ios';
  let deviceNameInput: InputRef | undefined;
  const copy = createTextCopy();
  const ticket = currentPendingTicket;
  const originalDeviceName = currentDeviceLabel();
  const deviceName = signal(originalDeviceName);
  const editedName = signal<string | null>(null);
  const computerName = () => editedName() ?? ticket()?.hostName ?? '';
  const nameInputStyle = () => ({
    minHeight: 46,
    paddingHorizontal: 16,
    ...type.body,
    color: token('foreground'),
    backgroundColor: 'transparent',
  });

  const cancel = () => {
    if (isPairingBusy() || !ticket()) return;
    props.onCancelled();
    void cancelActivePairing();
  };

  const handleConfirm = async () => {
    if (isPairingBusy()) return;
    setDeviceLabel(deviceName());
    const ok = await confirmPendingPairing(editedName());
    if (ok) props.onConfirmed();
    else setDeviceLabel(originalDeviceName);
  };

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Confirm Computer')}
      headerShadowVisible={false}
      popOnBack={!isPairingBusy()}
      headerBackVisible={!isPairingBusy()}
      onDismiss={cancel}
      header={
        <ScreenHeader title={tr('Confirm Computer')} backLabel={tr('Cancel')} onBack={cancel} />
      }
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: 16,
            paddingLeft: insets().left,
            paddingRight: insets().right,
            paddingBottom: 16,
          }}
        >
          <If when={ticket()}>
            <View
              style={{
                paddingHorizontal: spacing.pageX,
                marginBottom: 16,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 12,
              }}
            >
              <Icon name="laptop" color={token('primary')} size={28} />
              <View style={{ flex: 1, gap: 2 }}>
                <Text style={{ ...type.headline, color: token('foreground') }}>
                  {ticket()!.hostName || tr('Computer')}
                </Text>
                <Text style={{ ...type.subheadline, color: token('muted-foreground') }}>
                  {[ticket()!.platform, pathLabel(ticket()!.pathSummary)]
                    .filter(Boolean)
                    .join(' · ')}
                </Text>
              </View>
            </View>
            <InsetGroup
              header={tr('Verification code')}
              footer={tr('Continue only if this code matches the one displayed on your computer.')}
            >
              <View
                role="button"
                accessibilityLabel={[tr('Copy'), tr('Verification code'), ticket()?.sasCode].join(
                  ' · ',
                )}
                onPress={() => {
                  const code = ticket()?.sasCode;
                  if (!code) return;
                  void copy(code, tr('Verification code copied'));
                }}
                class="active:bg-row-pressed"
                style={{
                  paddingVertical: 14,
                  paddingHorizontal: 16,
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 6,
                }}
              >
                <Text
                  style={{
                    ...type.sasCode,
                    fontVariant: ['tabular-nums'],
                    color: token('foreground'),
                    textAlign: 'center',
                  }}
                >
                  {ticket()!.sasCode}
                </Text>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
                  <Icon name="copy" color={token('primary')} size={13} />
                  <Text style={{ ...type.caption, color: token('primary') }}>{tr('Copy')}</Text>
                </View>
              </View>
            </InsetGroup>

            <InsetGroup header={tr('Computer name')}>
              <Input
                accessibilityLabel={tr('Computer name')}
                value={computerName()}
                returnKeyType={ios ? 'next' : undefined}
                submitBehavior={ios ? 'submit' : undefined}
                onSubmit={ios ? () => deviceNameInput?.focus() : undefined}
                disabled={isPairingBusy()}
                onChange={({ value }) => editedName.set(value)}
                style={nameInputStyle()}
              />
            </InsetGroup>

            <InsetGroup header={tr('This iPhone')}>
              <Input
                accessibilityLabel={tr('Device name')}
                ref={(ref) => (deviceNameInput = ref)}
                value={deviceName()}
                returnKeyType={ios ? 'done' : undefined}
                placeholder={tr('iPhone')}
                disabled={isPairingBusy()}
                onChange={({ value }) => deviceName.set(value)}
                style={nameInputStyle()}
              />
            </InsetGroup>

            <If when={currentPairingError()}>
              <BannerNotice tone="destructive" title={currentPairingError()!} />
              <ConnectionDiagnostics />
            </If>
          </If>
        </Scroll>
        <If when={ticket()}>
          <View
            style={{
              paddingLeft: Math.max(spacing.pageX, insets().left),
              paddingRight: Math.max(spacing.pageX, insets().right),
              paddingTop: 10,
              marginBottom:
                ios && keyboardFrame().height ? 'env(keyboard-inset-height)' : undefined,
              paddingBottom: ios && keyboardFrame().height ? 12 : Math.max(insets().bottom, 12),
            }}
          >
            <ActionButton
              title={isPairingBusy() ? tr('Connecting…') : tr('Confirm & Connect')}
              disabled={isPairingBusy()}
              onPress={() => void handleConfirm()}
            />
          </View>
        </If>
      </View>
    </NavPage>
  );
}
