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
import type { ServerInvite } from '../../../../../../plugins/shared/makaServer';
import { tr } from '../../locale';
import { classifyConnectLink } from '../../state/connectLink';
import {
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
import { ActionButton, BannerNotice, GroupDivider, GroupRow, Icon, InsetGroup } from '../../ui';
import { LinkPaste } from '../../ui/LinkPaste';
import { confirmDiscard, SheetHeader, sheetInsets } from '../../ui/SheetHeader';

export function AdvancedConnectSheet(props: {
  onTicketReady: () => void;
  onServerInvite?: (invitation: ServerInvite) => void;
  onManualServer?: () => void;
  ready?: () => boolean;
}) {
  const layout = sheetInsets();
  const uri = signal('');
  const localError = signal<string | null>(null);
  const relayUrl = signal('');
  const relayToken = signal('');
  const showAdvanced = signal(false);
  const detent = signal<SheetDetent>('medium');

  // Direct WebSocket fields (tucked inside collapsible advanced section).
  const wsEndpoint = signal('');
  const wsRootId = signal('');
  const wsBearer = signal('');
  const wsClientInstance = signal('');

  effect(() => {
    const incoming = currentIncomingPairUri();
    if (incoming) {
      uri.set(incoming);
      localError.set(null);
    }
  });

  const handleConnectLink = async () => {
    localError.set(null);
    const route = classifyConnectLink(uri());
    if (route.kind === 'empty') {
      localError.set(tr('Paste the link copied from your computer.'));
      return;
    }
    if (route.kind === 'server') {
      if (props.onServerInvite) {
        close();
        props.onServerInvite(route.invitation);
        return;
      }
      localError.set(tr('This link is not a valid Maka Server invitation.'));
      return;
    }
    if (route.kind === 'invalid_server') {
      localError.set(tr('This link is not a valid Maka Server invitation.'));
      return;
    }
    if (route.kind === 'invalid') {
      localError.set(tr('This link is not a valid Maka invitation or pairing link.'));
      return;
    }
    const ticket = await startPairingFromUri(route.uri, relayUrl(), relayToken());
    if (ticket) {
      props.onTicketReady();
    }
  };

  const handleConnectWs = async () => {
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
  const close = () => {
    showAdvanced.set(false);
    detent.set('medium');
    localError.set(null);
    closeAdvancedConnectSheet();
    uri.set(currentIncomingPairUri() ?? '');
    relayUrl.set('');
    relayToken.set('');
    wsEndpoint.set('');
    wsRootId.set('');
    wsBearer.set('');
    wsClientInstance.set('');
  };
  const cancel = async () => {
    if (isPairingBusy() || (dirty() && !(await confirmDiscard()))) return;
    close();
  };

  return (
    // Wait until a parent full-screen modal finishes presenting so UIKit does not race nested modal order.
    <Sheet
      open={isAdvancedSheetOpen() && (props.ready?.() ?? true)}
      accessibilityLabel={tr('Connect with Link')}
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
        height: 28,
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
        title={tr('Connect with Link')}
        action={tr('Cancel')}
        disabled={isPairingBusy()}
        onPress={() => void cancel()}
      />

      <Scroll
        testID="advanced-connect-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: Math.max(layout.bottomPadding(), 28) }}
        keyboardShouldPersistTaps="handled"
      >
        <If when={localError() || currentPairingError()}>
          <BannerNotice tone="destructive" title={(localError() || currentPairingError())!} />
        </If>

        {/* Unified Invitation or Pairing Link Section */}
        <InsetGroup elevated header={tr('Invitation or pairing link')}>
          <View style={{ paddingHorizontal: 16, paddingVertical: 8 }}>
            <Input
              accessibilityLabel={tr('Invitation or pairing link')}
              autoCapitalize="none"
              autoCorrect={false}
              autoComplete="off"
              value={uri()}
              placeholder={tr('Paste the link copied from your computer')}
              onChange={({ value }) => {
                uri.set(value);
                if (localError()) localError.set(null);
              }}
              style={{
                minHeight: spacing.rowMinHeight,
                ...type.body,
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

        <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 16 }}>
          <ActionButton
            variant="glassPrimary"
            title={isPairingBusy() ? tr('Connecting…') : tr('Connect')}
            accessibilityLabel={tr('Connect')}
            disabled={isPairingBusy() || !uri().trim()}
            onPress={() => void handleConnectLink()}
          />
        </View>

        {/* Collapsible Advanced Connection Toggle */}
        <InsetGroup elevated>
          <View
            role="button"
            accessibilityLabel={tr('Advanced connection')}
            onPress={() => {
              hapticSelection();
              const next = !showAdvanced();
              showAdvanced.set(next);
              detent.set(next ? 'large' : 'medium');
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
            <Text style={{ ...type.body, color: token('foreground') }}>
              {tr('Advanced connection')}
            </Text>
            <Icon
              name={showAdvanced() ? 'chevronDown' : 'chevronRight'}
              color={token('tertiary-foreground')}
              size={16}
            />
          </View>
        </InsetGroup>

        <If when={showAdvanced()}>
          <If when={props.onManualServer}>
            <InsetGroup elevated header={tr('Maka Server')}>
              <GroupRow
                title={tr('Join Maka Server manually')}
                subtitle={tr('Enter server URL, invite code, and optional certificate pin')}
                chevron
                onPress={() => {
                  hapticSelection();
                  close();
                  props.onManualServer?.();
                }}
              />
            </InsetGroup>
          </If>

          <InsetGroup elevated header={tr('Custom relay')}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Relay URL')}
              </Text>
              <Input
                accessibilityLabel={tr('Relay URL')}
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
                accessibilityLabel={tr('Relay Bearer token')}
                value={relayToken()}
                placeholder={tr('Optional token')}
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
          </InsetGroup>

          <If when={relayUrl().trim() || relayToken().trim()}>
            <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 16 }}>
              <ActionButton
                title={isPairingBusy() ? tr('Connecting…') : tr('Connect with custom relay')}
                variant="glassSecondary"
                disabled={isPairingBusy() || !uri().trim()}
                onPress={() => void handleConnectLink()}
              />
            </View>
          </If>

          <InsetGroup elevated header={tr('Direct WebSocket')}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 10, gap: 4 }}>
              <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                {tr('Endpoint URL')}
              </Text>
              <Input
                accessibilityLabel={tr('WebSocket endpoint')}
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

          <View style={{ paddingHorizontal: spacing.pageX }}>
            <ActionButton
              title={tr('Connect via WebSocket')}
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
