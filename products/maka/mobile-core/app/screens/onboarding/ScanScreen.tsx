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

import { recordStep } from '../../state/connectionDiagnostics';
import {
  effect,
  lifecycle,
  platform,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
  windowSize,
} from 'nsh';
import { NavPage } from 'nsh/base';
import { AppSettings } from 'nsh/mobile';
import { CodeScanner } from '../../CodeScanner';
import {
  parseServerInviteLink,
  type ServerInvite,
} from '../../../../../../plugins/shared/makaServer';
import { tr } from '../../locale';
import {
  cancelActivePairing,
  currentPendingTicket,
  currentPairingError,
  isPairingBusy,
  isAdvancedSheetOpen,
  isValidPairUri,
  openAdvancedConnectSheet,
  startPairingFromUri,
} from '../../state/hostPool';
import { hapticNotification, hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { Button, ActionButton, Icon, ScreenHeader } from '../../ui';
import { glassSurfaceStyle, useLiquidGlass } from '../../ui/Glass';

type ScannerState = 'initializing' | 'ready' | 'denied' | 'restricted' | 'unavailable' | 'error';

function ReticleCorner(props: {
  top?: number;
  bottom?: number;
  left?: number;
  right?: number;
  borderTopWidth?: number;
  borderBottomWidth?: number;
  borderLeftWidth?: number;
  borderRightWidth?: number;
  borderTopLeftRadius?: number;
  borderTopRightRadius?: number;
  borderBottomLeftRadius?: number;
  borderBottomRightRadius?: number;
}) {
  return (
    <View
      accessibilityElementsHidden
      style={{
        position: 'absolute',
        width: 28,
        height: 28,
        borderColor: token('scanner-fg'),
        ...props,
      }}
    />
  );
}

export function ScanScreen(props: {
  mode: 'pair' | 'server';
  onBack(): void;
  onOpenLog(): void;
  onTicketReady?(): void;
  onPasteInvitation?(): void;
  onServerInvite(invitation: ServerInvite): void;
}) {
  const insets = safeAreaInsets();
  const short = () => windowSize().height <= 430;
  const reticleSize = () => (short() ? 148 : Math.min(244, windowSize().width - 64));
  const status = signal<ScannerState>(platform.os === 'ios' ? 'initializing' : 'unavailable');
  const torch = signal(false);
  const active = () =>
    !isAdvancedSheetOpen() && !currentPendingTicket() && lifecycle() === 'active';
  const settingsError = signal<string | null>(null);
  const scanError = signal<string | null>(null);
  const canOpenSettings = signal(false);
  const serverMode = () => props.mode === 'server';
  const pasteLabel = () => tr('Paste link');
  const openPaste = () => {
    if (isPairingBusy()) return;
    if (serverMode()) {
      if (props.onPasteInvitation) props.onPasteInvitation();
      else props.onBack();
    } else {
      openAdvancedConnectSheet();
    }
  };

  void AppSettings.available().then(
    (available) => canOpenSettings.set(available),
    (cause) => console.warn('Could not check settings availability', cause),
  );

  const openSettings = async () => {
    settingsError.set(null);
    try {
      if ((await AppSettings.open()).opened) return;
    } catch (cause) {
      console.warn('Could not open settings', cause);
    }
    settingsError.set(tr('Could not read or update settings.'));
  };
  const leave = () => {
    if (isPairingBusy() || currentPairingError()) void cancelActivePairing();
  };
  const back = () => {
    leave();
    props.onBack();
  };
  let cameraStarted = Date.now();
  const handleScan = async (raw: string) => {
    if (!active() || scanError() || isPairingBusy()) return;
    const started = Date.now();
    const scan = (valid: boolean) =>
      recordStep({
        source: 'scan',
        stage: 'qr',
        outcome: valid ? 'ok' : 'invalid',
        ms: Math.max(0, Date.now() - started),
      });
    if (raw.trim().startsWith('maka://server/')) {
      let invitation: ServerInvite;
      try {
        invitation = parseServerInviteLink(raw);
      } catch {
        scan(false);
        hapticNotification('warning');
        scanError.set(tr('This QR code is not a valid Maka Server invitation.'));
        return;
      }
      hapticNotification('success');
      scan(true);
      props.onServerInvite(invitation);
      return;
    }
    if (serverMode() || !props.onTicketReady || !isValidPairUri(raw)) {
      scan(false);
      hapticNotification('warning');
      scanError.set(
        serverMode()
          ? tr('This QR code is not a valid Maka Server invitation.')
          : tr('This QR code is not a Maka pairing link.'),
      );
      return;
    }
    scan(true);
    const ticket = await startPairingFromUri(raw);
    if (ticket) {
      hapticNotification('success');
      props.onTicketReady();
    } else {
      scanError.set(currentPairingError() ?? tr('Pairing link expired or invalid.'));
    }
  };

  const restart = () => {
    cameraStarted = Date.now();
    status.set(platform.os === 'ios' ? 'initializing' : 'unavailable');
    scanError.set(null);
    settingsError.set(null);
  };
  const isDenied = () => status() === 'denied' || status() === 'restricted';
  let resumed = lifecycle() === 'active';
  effect(() => {
    const foreground = lifecycle() === 'active';
    if (foreground && !resumed && (isDenied() || status() === 'error')) restart();
    resumed = foreground;
  });
  const isUnavailable = () => status() === 'unavailable';
  const offerSettings = () => status() === 'denied' && canOpenSettings();
  const showCamera = () => !isUnavailable() && !isDenied();
  const cameraMounted = () => showCamera() && status() !== 'error';

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Scan QR Code')}
      hidesBottomBarWhenPushed
      onDismiss={leave}
      headerVisible={!showCamera()}
      headerShadowVisible={false}
      statusBar={showCamera() ? { foreground: 'light' } : undefined}
      header={
        showCamera() ? undefined : (
          <ScreenHeader title={tr('Scan QR Code')} backLabel={tr('Back')} onBack={back} />
        )
      }
    >
      <View
        style={{
          flex: 1,
          backgroundColor: showCamera() ? token('scanner-bg') : token('grouped-bg'),
        }}
      >
        <If when={cameraMounted()}>
          <CodeScanner
            active={active()}
            torch={torch()}
            paused={!!scanError() || isPairingBusy()}
            onScan={({ value }) => {
              void handleScan(value);
            }}
            onStatus={({ state }) => {
              if (state === 'initializing' || state === 'ready') status.set(state);
            }}
            onError={({ code, message }) => {
              recordStep({
                source: 'scan',
                stage: 'camera',
                outcome: code === 'denied' || code === 'restricted' ? 'accessDenied' : 'failed',
                ms: Math.max(0, Date.now() - cameraStarted),
              });
              if (code === 'unavailable') status.set('unavailable');
              else if (code === 'denied') status.set('denied');
              else if (code === 'restricted') status.set('restricted');
              else {
                status.set('error');
                console.warn('Could not start the camera', message);
                scanError.set(tr('Camera could not start.'));
              }
            }}
            style={{
              position: 'absolute',
              left: 0,
              top: 0,
              right: 0,
              bottom: 0,
            }}
          />
        </If>

        <If
          when={showCamera()}
          else={
            <Scroll
              style={{ flex: 1 }}
              contentStyle={{
                flexGrow: 1,
                alignItems: 'center',
                justifyContent: 'center',
                paddingTop: 16,
                paddingBottom: Math.max(insets().bottom, 12),
                paddingLeft: Math.max(spacing.pageX, insets().left),
                paddingRight: Math.max(spacing.pageX, insets().right),
              }}
            >
              <View
                style={{
                  width: '100%',
                  maxWidth: 320,
                  padding: 24,
                  borderRadius: 18,
                  borderCurve: 'continuous',
                  backgroundColor: token('surface'),
                  alignItems: 'center',
                  gap: 12,
                }}
              >
                <View
                  style={{
                    width: 52,
                    height: 52,
                    borderRadius: 14,
                    borderCurve: 'continuous',
                    backgroundColor: token(isUnavailable() ? 'primary-tint' : 'warning-tint'),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name="camera"
                    color={token(isUnavailable() ? 'primary' : 'warning')}
                    size={24}
                  />
                </View>
                <Text style={{ ...type.headline, color: token('foreground'), textAlign: 'center' }}>
                  {isUnavailable()
                    ? tr('Camera unavailable on this device')
                    : tr('Camera access required')}
                </Text>
                <If when={status() !== 'restricted'}>
                  <Text
                    style={{
                      ...type.subheadline,
                      color: token('muted-foreground'),
                      textAlign: 'center',
                    }}
                  >
                    {serverMode()
                      ? isUnavailable()
                        ? tr(
                            'This device has no camera. Paste a Maka Server invitation link instead.',
                          )
                        : tr(
                            'Allow Maka to use the camera in iOS Settings to scan a Maka Server QR code, or paste an invitation link.',
                          )
                      : isUnavailable()
                        ? tr(
                            'This device has no camera. Paste a link copied from Settings → Remote Access on your computer instead.',
                          )
                        : tr(
                            'Allow Maka to use the camera in iOS Settings to scan your computer’s QR code, or paste a pairing link.',
                          )}
                  </Text>
                </If>
                <View style={{ width: '100%', gap: 8, marginTop: 6 }}>
                  <If when={platform.os === 'ios'}>
                    <ActionButton
                      title={tr('Diagnostics')}
                      variant="quiet"
                      onPress={props.onOpenLog}
                    />
                  </If>
                  <If when={settingsError()}>
                    <Text style={{ ...type.footnote, color: token('destructive') }}>
                      {settingsError()}
                    </Text>
                  </If>
                  <If when={offerSettings()}>
                    <ActionButton
                      title={tr('Open Settings')}
                      variant="glassPrimary"
                      onPress={() => void openSettings()}
                    />
                  </If>
                  <ActionButton
                    title={pasteLabel()}
                    icon={isUnavailable() ? 'link' : undefined}
                    variant={offerSettings() ? 'glassSecondary' : 'glassPrimary'}
                    onPress={openPaste}
                  />
                </View>
              </View>
            </Scroll>
          }
        >
          <View
            style={{
              flex: 1,
              paddingTop: insets().top + 8,
              paddingBottom: insets().bottom + 8,
              paddingLeft: Math.max(spacing.pageX, insets().left),
              paddingRight: Math.max(spacing.pageX, insets().right),
              gap: 8,
              pointerEvents: 'box-none',
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                justifyContent: 'space-between',
                minHeight: 44,
                pointerEvents: 'box-none',
              }}
            >
              <ScannerButton
                icon="chevronLeft"
                label={isPairingBusy() ? tr('Cancel') : tr('Back')}
                onPress={back}
              />
              <If when={status() === 'ready'}>
                <ScannerButton
                  icon="torch"
                  label={torch() ? tr('Turn off flashlight') : tr('Turn on flashlight')}
                  selected={torch()}
                  onPress={() => {
                    hapticSelection();
                    torch.update((on) => !on);
                  }}
                />
              </If>
            </View>

            <Scroll
              style={{ flex: 1, minHeight: 0 }}
              contentStyle={{
                flexGrow: 1,
                flexDirection: short() ? 'row' : 'column',
                alignItems: 'center',
                justifyContent: 'center',
                gap: short() ? 24 : 16,
              }}
            >
              <If
                when={scanError()}
                else={
                  <>
                    <View style={{ width: reticleSize(), height: reticleSize(), flexShrink: 0 }}>
                      <ReticleCorner
                        top={0}
                        left={0}
                        borderTopWidth={3.5}
                        borderLeftWidth={3.5}
                        borderTopLeftRadius={14}
                      />
                      <ReticleCorner
                        top={0}
                        right={0}
                        borderTopWidth={3.5}
                        borderRightWidth={3.5}
                        borderTopRightRadius={14}
                      />
                      <ReticleCorner
                        bottom={0}
                        left={0}
                        borderBottomWidth={3.5}
                        borderLeftWidth={3.5}
                        borderBottomLeftRadius={14}
                      />
                      <ReticleCorner
                        bottom={0}
                        right={0}
                        borderBottomWidth={3.5}
                        borderRightWidth={3.5}
                        borderBottomRightRadius={14}
                      />
                    </View>
                    <View
                      style={{
                        ...scannerGlassStyle(16),
                        flexShrink: 1,
                        maxWidth: 280,
                        paddingHorizontal: 14,
                        paddingVertical: 10,
                      }}
                    >
                      <Text
                        style={{
                          ...type.subheadline,
                          color: token('glass-foreground'),
                          textAlign: 'center',
                        }}
                      >
                        {isPairingBusy()
                          ? tr('Checking pairing invite…')
                          : status() === 'initializing'
                            ? tr('Loading…')
                            : serverMode()
                              ? tr('Maka Server') + ' · ' + tr('Scan QR Code')
                              : tr(
                                  'Open Settings → Remote Access on your computer and scan the QR code.',
                                )}
                      </Text>
                    </View>
                  </>
                }
              >
                <View
                  style={{
                    ...scannerGlassStyle(20),
                    padding: 12,
                    alignItems: 'center',
                    gap: 8,
                    maxWidth: 300,
                  }}
                >
                  <Text
                    style={{
                      ...type.footnote,
                      color: token('glass-foreground'),
                      textAlign: 'center',
                    }}
                  >
                    {scanError()}
                  </Text>
                  <If when={platform.os === 'ios'}>
                    <ActionButton
                      title={tr('Diagnostics')}
                      variant="glassQuiet"
                      compact
                      onPress={props.onOpenLog}
                    />
                  </If>
                  <ActionButton
                    title={tr('Scan again')}
                    variant="glassPrimary"
                    compact
                    minHeight={spacing.rowMinHeight}
                    onPress={() => {
                      if (status() === 'ready') {
                        scanError.set(null);
                      } else restart();
                    }}
                  />
                </View>
              </If>
            </Scroll>

            <If when={!isPairingBusy()}>
              <View style={{ alignItems: 'center', pointerEvents: 'box-none' }}>
                <ScannerButton
                  icon="link"
                  label={pasteLabel()}
                  showLabel
                  onPress={() => {
                    hapticSelection();
                    openPaste();
                  }}
                />
              </View>
            </If>
          </View>
        </If>
      </View>
    </NavPage>
  );
}

function scannerGlassStyle(radius: number, interactive = false) {
  if (useLiquidGlass()) return glassSurfaceStyle(radius, { interactive });
  return {
    ...glassSurfaceStyle(radius, { interactive }),
    backgroundColor: token('scanner-glass-bg'),
  };
}

function ScannerButton(props: {
  icon: 'chevronLeft' | 'torch' | 'link';
  label: string;
  showLabel?: boolean;
  selected?: boolean;
  onPress: () => void;
}) {
  const color = () => token(props.selected ? 'glass-accent' : 'glass-foreground');
  return (
    <Button
      accessibilityLabel={props.label}
      accessibilityState={{ pressed: props.selected }}
      onPress={props.onPress}
      activeStyle={
        useLiquidGlass() ? undefined : { backgroundColor: token('glass-action-pressed-bg') }
      }
      style={{
        ...scannerGlassStyle(22, true),
        ...(!useLiquidGlass() && props.selected && { backgroundColor: token('glass-action-bg') }),
        minHeight: spacing.rowMinHeight,
        minWidth: spacing.rowMinHeight,
        paddingHorizontal: props.showLabel ? 16 : 0,
        paddingVertical: props.showLabel ? 8 : 0,
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'center',
        gap: 8,
      }}
    >
      <Icon name={props.icon} color={color()} size={20} />
      <If when={props.showLabel}>
        <Text
          style={{ ...type.subheadlineMedium, color: color(), flexShrink: 1, textAlign: 'center' }}
        >
          {props.label}
        </Text>
      </If>
    </Button>
  );
}
