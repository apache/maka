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

import { keyboardFrame, effect, Scroll, signal, Text, View, token } from 'nsh';
import { Input, Sheet, type SheetDetent } from 'nsh/base';
import { tr } from '../../locale';
import {
  cancelActivePairing,
  closeAdvancedConnectSheet,
  connectManualWebSocket,
  currentIncomingPairUri,
  currentPairingError,
  isAdvancedSheetOpen,
  isPairingBusy,
  startPairingFromUri,
} from '../../state/hostPool';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupDivider, Icon, InsetGroup } from '../../ui';
import { LinkPaste } from '../../ui/LinkPaste';
import { confirmDiscard, SheetHeader, sheetInsets } from '../../ui/SheetHeader';

export function AdvancedConnectSheet(props: { onTicketReady: () => void; ready?: () => boolean }) {
  const layout = sheetInsets();
  const uri = signal('');
  const relayUrl = signal('');
  const relayToken = signal('');
  const showAdvanced = signal(false);
  const detent = signal<SheetDetent>('large');

  const direct = signal(false);
  const wsEndpoint = signal('');
  const wsRootId = signal('');
  const wsBearer = signal('');
  const wsClientInstance = signal('');

  const canPair = () =>
    !isPairingBusy() &&
    !!uri().trim() &&
    (!showAdvanced() || !!relayUrl().trim() === !!relayToken().trim());
  const handleBeginPairing = async () => {
    if (!canPair()) return;
    direct.set(false);
    const ticket = showAdvanced()
      ? await startPairingFromUri(uri(), relayUrl(), relayToken())
      : await startPairingFromUri(uri());
    if (ticket) {
      props.onTicketReady();
    }
  };

  const handleConnectWs = async () => {
    if (isPairingBusy()) return;
    direct.set(true);
    await connectManualWebSocket(wsEndpoint(), wsRootId(), wsBearer(), wsClientInstance());
  };

  const dirty = () =>
    uri().trim() !== (currentIncomingPairUri() ?? '') ||
    !!(
      relayUrl() ||
      relayToken() ||
      wsEndpoint() ||
      wsRootId() ||
      wsBearer() ||
      wsClientInstance()
    );
  const canDismiss = () => !isPairingBusy() && !dirty();
  effect(() => {
    if (isAdvancedSheetOpen()) {
      const incoming = currentIncomingPairUri();
      if (incoming) uri.set(incoming);
      return;
    }
    direct.set(false);
    showAdvanced.set(false);
    detent.set('large');
    uri.set('');
    relayUrl.set('');
    relayToken.set('');
    wsEndpoint.set('');
    wsRootId.set('');
    wsBearer.set('');
    wsClientInstance.set('');
  });
  const close = () => {
    if (currentPairingError() || currentIncomingPairUri()) void cancelActivePairing();
    closeAdvancedConnectSheet();
  };
  const cancel = async () => {
    if (isPairingBusy()) {
      await cancelActivePairing();
      return;
    }
    if (!dirty() || (await confirmDiscard())) close();
  };

  return (
    // Wait until a parent full-screen modal finishes presenting so UIKit does not race nested modal order.
    <Sheet
      open={isAdvancedSheetOpen() && (props.ready?.() ?? true)}
      accessibilityLabel={tr('Pair with Link')}
      detents={['medium', 'large']}
      detent={detent()}
      onDetentChange={(e) => detent.set(e.detent)}
      grabber={keyboardFrame().height === 0}
      grabberAccessibilityLabel={tr('Adjust sheet height')}
      closeOnSwipe={canDismiss()}
      closeOnEscape={canDismiss()}
      closeOnBackdropPress={canDismiss()}
      onOpenChange={({ open }) => {
        if (!open && canDismiss()) close();
      }}
      backdropStyle={{ backgroundColor: token('scrim') }}
      popupStyle={{
        ...layout.extraGutters(),
        ...layout.keyboardBounds(),
        backgroundColor: token('grouped-bg'),
        borderTopLeftRadius: 20,
        borderTopRightRadius: 20,
        borderCurve: 'continuous',
        paddingTop: 4,
      }}
      grabberStyle={{
        width: spacing.rowMinHeight,
        height: spacing.rowMinHeight,
        alignSelf: 'center',
        alignItems: 'center',
        justifyContent: 'center',
      }}
      grabberContent={
        <View
          accessible={false}
          style={{
            pointerEvents: 'none',
            width: 36,
            height: 5,
            borderRadius: 3,
            backgroundColor: token('tertiary-foreground'),
          }}
        />
      }
    >
      <SheetHeader
        title={tr('Pair with Link')}
        action={tr('Cancel')}
        leadingAction
        onPress={() => void cancel()}
      />

      <Scroll
        testID="advanced-connect-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: layout.bottomPadding() }}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
      >
        <InsetGroup
          elevated
          header={tr('Pairing link')}
          footer={tr(
            'Copy a pairing link from Maka Settings on your computer, then paste it here.',
          )}
        >
          <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 8 }}>
            <Input
              disabled={isPairingBusy()}
              autoCapitalize="none"
              autoCorrect={false}
              autoComplete="off"
              accessibilityLabel={tr('Pairing URI input')}
              keyboardType="url"
              returnKeyType="go"
              onSubmit={() => void handleBeginPairing()}
              value={uri()}
              placeholder="maka://pair/v1?payload=…"
              onChange={({ value }) => uri.set(value)}
              style={{
                minHeight: spacing.rowMinHeight,
                ...type.mono,
                color: token('foreground'),
                placeholderColor: token('muted-foreground'),
                backgroundColor: 'transparent',
              }}
            />
          </View>
          <View style={{ paddingHorizontal: spacing.pageX }}>
            <LinkPaste link={uri} disabled={!isAdvancedSheetOpen() || isPairingBusy()} />
          </View>
        </InsetGroup>

        <InsetGroup elevated>
          <View
            role="button"
            accessibilityLabel={tr('Custom relay or WebSocket')}
            accessibilityState={{ expanded: showAdvanced() }}
            disabled={isPairingBusy()}
            onPress={() => {
              hapticSelection();
              const next = !showAdvanced();
              showAdvanced.set(next);
              if (next) detent.set('large');
            }}
            class="active:bg-row-pressed"
            style={{
              minHeight: 46,
              paddingHorizontal: 16,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
            }}
          >
            <Text style={{ flexShrink: 1, ...type.body, color: token('foreground') }}>
              {tr('Custom relay or WebSocket')}
            </Text>
            <Icon
              name={showAdvanced() ? 'chevronDown' : 'chevronRight'}
              color={token('tertiary-foreground')}
              size={16}
            />
          </View>

          <If when={showAdvanced()}>
            <GroupDivider inset={16} />
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Relay URL')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Relay URL')}
                keyboardType="url"
                value={relayUrl()}
                placeholder="https://relay.example.com"
                onChange={({ value }) => relayUrl.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.body,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
            <GroupDivider inset={16} />
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Relay Bearer token')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Relay Bearer token')}
                value={relayToken()}
                placeholder={relayUrl().trim() ? tr('Required token') : tr('Optional token')}
                masked
                onChange={({ value }) => relayToken.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.body,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
          </If>
        </InsetGroup>

        <If when={!direct() && currentPairingError()}>
          <BannerNotice tone="destructive" title={currentPairingError()!} />
        </If>
        <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 24 }}>
          <ActionButton
            variant="glassPrimary"
            title={isPairingBusy() && !direct() ? tr('Connecting…') : tr('Connect and compare')}
            accessibilityLabel={tr('Connect and compare')}
            disabled={!canPair()}
            onPress={() => void handleBeginPairing()}
          />
        </View>

        <If when={showAdvanced()}>
          <InsetGroup elevated header={tr('Direct WebSocket')}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Endpoint URL')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('WebSocket endpoint')}
                keyboardType="url"
                value={wsEndpoint()}
                placeholder="wss://host.local:8443"
                onChange={({ value }) => wsEndpoint.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.mono,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
            <GroupDivider inset={16} />
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Root ID')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Root ID')}
                value={wsRootId()}
                placeholder="root-id"
                onChange={({ value }) => wsRootId.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.mono,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
            <GroupDivider inset={16} />
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Bearer token')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Bearer token')}
                value={wsBearer()}
                placeholder={tr('Required token')}
                masked
                onChange={({ value }) => wsBearer.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.mono,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
            <GroupDivider inset={16} />
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Client instance (optional)')}
              </Text>
              <Input
                disabled={isPairingBusy()}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Client instance')}
                value={wsClientInstance()}
                placeholder={tr('Defaults to device Peer ID')}
                onChange={({ value }) => wsClientInstance.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...type.mono,
                  color: token('foreground'),
                  backgroundColor: 'transparent',
                }}
              />
            </View>
          </InsetGroup>

          <If when={direct() && currentPairingError()}>
            <BannerNotice tone="destructive" title={currentPairingError()!} />
          </If>
          <View style={{ paddingHorizontal: spacing.pageX }}>
            <ActionButton
              title={isPairingBusy() && direct() ? tr('Connecting…') : tr('Connect via WebSocket')}
              variant="glassSecondary"
              disabled={
                isPairingBusy() || !wsEndpoint().trim() || !wsRootId().trim() || !wsBearer().trim()
              }
              onPress={() => void handleConnectWs()}
            />
          </View>
        </If>
      </Scroll>
    </Sheet>
  );
}
