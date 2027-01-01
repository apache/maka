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

import {
  keyboardFrame,
  computed,
  effect,
  type InputRef,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  token,
} from 'nsh';
import {
  createNavStack,
  Dialog,
  Input,
  NavPage,
  NavStack,
  Sheet,
  type SheetDetent,
} from 'nsh/base';
import type { ServerInvite } from '../../../../../../plugins/shared/makaServer';
import { tr } from '../../locale';
import { classifyConnectLink } from '../../state/connectLink';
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
  const link = computed(() => classifyConnectLink(uri()));
  const localError = signal<string | null>(null);
  const relayUrl = signal('');
  const relayToken = signal('');
  let relayTokenInput: InputRef | undefined;
  const showAdvanced = signal(false);
  const detent = signal<SheetDetent>('large');

  const direct = signal(false);
  const wsEndpoint = signal('');
  const wsRootId = signal('');
  let wsRootIdInput: InputRef | undefined;
  const wsBearer = signal('');
  let wsBearerInput: InputRef | undefined;
  const wsClientInstance = signal('');
  let wsClientInstanceInput: InputRef | undefined;

  const canSubmit = () =>
    !isPairingBusy() &&
    (!showAdvanced() || !!relayUrl().trim() === !!relayToken().trim() || link().kind !== 'pair');
  const handleConnectLink = async () => {
    if (!canSubmit()) return;
    direct.set(false);
    localError.set(null);
    const route = link();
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
    const ticket = showAdvanced()
      ? await startPairingFromUri(route.uri, relayUrl(), relayToken())
      : await startPairingFromUri(route.uri);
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
    localError.set(null);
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

  // Wait until the parent modal has finished presenting before asking UIKit for another sheet.
  const open = () => isAdvancedSheetOpen() && (props.ready?.() ?? true);
  if (platform.os === 'ios') {
    const nav = createNavStack(['connect']);
    return (
      <Dialog
        open={open()}
        accessibilityLabel={tr('Connect with Link')}
        presentation="pageSheet"
        detents={['large']}
        grabber
        animation={reduceMotion() ? 'none' : 'slide'}
        closeOnSwipe={canDismiss()}
        closeOnEscape={canDismiss()}
        closeOnBackdropPress={canDismiss()}
        onCancel={() => {
          if (dirty() && !isPairingBusy()) void cancel();
        }}
        onOpenChange={({ open }) => {
          if (!open) close();
        }}
        style={{ flex: 1 }}
      >
        <NavStack state={nav} style={{ flex: 1 }}>
          {() => (
            <NavPage
              title={tr('Connect with Link')}
              style={{ flex: 1, backgroundColor: token('grouped-bg') }}
              ios={{
                headerLeftItems: [
                  {
                    key: 'cancel',
                    systemItem: 'cancel',
                    label: tr('Cancel'),
                    onPress: () => void cancel(),
                  },
                ],
              }}
            >
              {form()}
            </NavPage>
          )}
        </NavStack>
      </Dialog>
    );
  }
  return (
    <Sheet
      open={open()}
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
        leadingAction
        onPress={() => void cancel()}
      />

      {form()}
    </Sheet>
  );

  function form() {
    return (
      <Scroll
        testID="advanced-connect-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{
          paddingTop: platform.os === 'ios' ? 16 : 0,
          paddingBottom:
            platform.os === 'ios'
              ? 'calc(env(safe-area-inset-bottom) + 28px)'
              : Math.max(layout.bottomPadding(), 28),
        }}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
      >
        <InsetGroup elevated header={tr('Invitation or pairing link')}>
          <View style={{ paddingHorizontal: 16, paddingVertical: 8 }}>
            <Input
              disabled={isPairingBusy()}
              autoCapitalize="none"
              autoCorrect={false}
              autoComplete="off"
              accessibilityLabel={tr('Invitation or pairing link')}
              keyboardType="url"
              returnKeyType="go"
              onSubmit={() => void handleConnectLink()}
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

        <If when={!direct() && (localError() || currentPairingError())}>
          <BannerNotice tone="destructive" title={(localError() || currentPairingError())!} />
        </If>
        <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 16 }}>
          <ActionButton
            variant="glassPrimary"
            title={isPairingBusy() && !direct() ? tr('Connecting…') : tr('Connect')}
            accessibilityLabel={tr('Connect')}
            disabled={!canSubmit() || link().kind === 'empty'}
            onPress={() => void handleConnectLink()}
          />
        </View>

        <InsetGroup elevated>
          <View
            role="button"
            accessibilityLabel={tr('Advanced connection')}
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
                disabled={isPairingBusy()}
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
                disabled={isPairingBusy()}
                returnKeyType={platform.os === 'ios' ? 'next' : undefined}
                submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
                onSubmit={platform.os === 'ios' ? () => relayTokenInput?.focus() : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete={platform.os === 'ios' ? 'url' : 'off'}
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
                returnKeyType={platform.os === 'ios' ? 'done' : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Relay Bearer token')}
                ref={(ref) => (relayTokenInput = ref)}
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
          </InsetGroup>

          <If when={relayUrl().trim() || relayToken().trim()}>
            <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 16 }}>
              <ActionButton
                title={
                  isPairingBusy() && !direct() ? tr('Connecting…') : tr('Connect with custom relay')
                }
                variant="glassSecondary"
                disabled={!canSubmit() || link().kind !== 'pair'}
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
                disabled={isPairingBusy()}
                returnKeyType={platform.os === 'ios' ? 'next' : undefined}
                submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
                onSubmit={platform.os === 'ios' ? () => wsRootIdInput?.focus() : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete={platform.os === 'ios' ? 'url' : 'off'}
                accessibilityLabel={tr('WebSocket endpoint')}
                keyboardType="url"
                value={wsEndpoint()}
                placeholder="wss://host.local:8443"
                onChange={({ value }) => wsEndpoint.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...(platform.os === 'ios' ? type.body : type.mono),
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
                returnKeyType={platform.os === 'ios' ? 'next' : undefined}
                submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
                onSubmit={platform.os === 'ios' ? () => wsBearerInput?.focus() : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Root ID')}
                ref={(ref) => (wsRootIdInput = ref)}
                value={wsRootId()}
                placeholder="root-id"
                onChange={({ value }) => wsRootId.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...(platform.os === 'ios' ? type.body : type.mono),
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
                returnKeyType={platform.os === 'ios' ? 'next' : undefined}
                submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
                onSubmit={platform.os === 'ios' ? () => wsClientInstanceInput?.focus() : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Bearer token')}
                ref={(ref) => (wsBearerInput = ref)}
                value={wsBearer()}
                placeholder={tr('Required token')}
                masked
                onChange={({ value }) => wsBearer.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...(platform.os === 'ios' ? type.body : type.mono),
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
                returnKeyType={platform.os === 'ios' ? 'done' : undefined}
                autoCapitalize="none"
                autoCorrect={false}
                autoComplete="off"
                accessibilityLabel={tr('Client instance')}
                ref={(ref) => (wsClientInstanceInput = ref)}
                value={wsClientInstance()}
                placeholder={tr('Defaults to device Peer ID')}
                onChange={({ value }) => wsClientInstance.set(value)}
                style={{
                  minHeight: spacing.rowMinHeight,
                  ...(platform.os === 'ios' ? type.body : type.mono),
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
    );
  }
}
