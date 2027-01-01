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
  type InputRef,
  platform,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
  type JSX,
} from 'nsh';
import { AlertDialog, Input, NavPage } from 'nsh/base';
import { hasAgentEndpoint, pathLabel } from '../../bridge';
import { tr } from '../../locale';
import {
  activeHostInfo,
  hostPath,
  checkHostConnection,
  connectSavedHost,
  devicePeerId,
  disconnectSavedHost,
  hostById,
  hostCheckMessage,
  hostConnectionState,
  hostConnectionErrorDetail,
  hostReconnectNotice,
  hostStatusKind,
  hostStatusText,
  removeSavedHost,
  hostConnectionProgress,
  renameSavedHost,
} from '../../state/hostPool';
import { createTextCopy } from '../../copyText';
import { hapticSelection } from '../../state/preferences';
import { type } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  GroupDivider,
  GroupRow,
  InsetGroup,
  ScreenHeader,
  StatusDot,
} from '../../ui';
import { confirmDiscard } from '../../ui/SheetHeader';
import { hostSourceLabels } from './hostDisplay';

export function DeviceDetailScreen(props: {
  rootId: string;
  onBack: () => void;
  onOpenLog(): void;
  onOpenNotes: (rootId: string) => void;
  onOpenAutomations: (rootId: string) => void;
  settings?: JSX.Element;
}) {
  const insets = safeAreaInsets();
  const showRelayAuth = signal(false);
  const relayToken = signal('');
  let relayTokenInput: InputRef | undefined;
  const relayUrl = signal('');
  const showDiagnostics = signal(false);
  type Operation = 'check' | 'reconnect' | 'disconnect' | 'unpair' | 'rename';
  const operation = signal<Operation | null>(null);
  const busy = () => operation() !== null;
  const editedName = signal<string | null>(null);
  const nameComposing = signal(false);
  const savingName = () => operation() === 'rename';

  const host = () => hostById(props.rootId);
  const relays = () => host()?.relays ?? [];
  const computerName = () => editedName() ?? host()?.hostName ?? '';
  const canRename = () => {
    const current = host();
    return current !== undefined && !current.ephemeral && !current.mirrored;
  };
  const canUnpair = () => host()?.paired && !host()?.ephemeral;
  const hasNameEdit = () => {
    const draft = editedName();
    return canRename() && draft !== null && draft.trim() !== host()!.hostName.trim();
  };
  const back = async () => {
    if (savingName()) return;
    if (!hasNameEdit() || (await confirmDiscard())) props.onBack();
  };
  const conn = () => activeHostInfo(props.rootId);
  const connState = () => hostConnectionState(props.rootId);
  const reconnecting = () => hostReconnectNotice(props.rootId);
  const connectionError = () => {
    const state = connState();
    return state.status === 'error' && !reconnecting()
      ? hostConnectionErrorDetail(state.error, state.serverConnectFailure)
      : undefined;
  };

  const subtitle = () => {
    const info = conn();
    if (info) return tr('Connected') + ' · ' + pathLabel(hostPath(info.rootId), info.transport);
    return hostStatusText(props.rootId);
  };

  const copy = createTextCopy();
  const copyText = (value: string, label: string) =>
    void copy(value, tr('{label} copied', { label }));

  const run = async (kind: Operation, action: () => Promise<unknown>) => {
    if (busy()) return;
    operation.set(kind);
    try {
      await action();
    } finally {
      operation.set(null);
    }
  };

  const handleConnect = (withRelayToken = false) =>
    run('reconnect', async () => {
      if (hostConnectionProgress(props.rootId)) return;
      const resolvedRelayUrl = relayUrl().trim() || relays()[0]?.url || '';
      const ok = await connectSavedHost(
        props.rootId,
        withRelayToken ? resolvedRelayUrl : undefined,
        withRelayToken ? relayToken() : undefined,
      );
      if (ok && withRelayToken) {
        relayToken.set('');
        showRelayAuth.set(false);
      }
    });

  const handleRename = () => {
    if (nameComposing() || !hasNameEdit()) return;
    return run('rename', async () => {
      if (await renameSavedHost(props.rootId, computerName())) editedName.set(null);
    });
  };

  const confirmDisconnect = async (kind: 'disconnect' | 'unpair') => {
    const current = host();
    const unpair = kind === 'unpair';
    if (!current || (unpair && !canUnpair())) return;
    const name = current.hostName;
    const { action } = await AlertDialog.show({
      title: unpair ? tr('Unpair {name}?', { name }) : tr('Disconnect from {name}?', { name }),
      description: unpair
        ? tr(
            'This iPhone will disconnect from this computer and forget its pairing credentials. You can pair it again anytime.',
          )
        : undefined,
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: kind, label: unpair ? tr('Unpair') : tr('Disconnect'), role: 'destructive' },
      ],
    });
    if (action !== kind || host()?.peerId !== current.peerId) return;
    await run(kind, async () => {
      if (unpair) {
        if (canUnpair() && (await removeSavedHost(current.rootId))) props.onBack();
      } else if ((await disconnectSavedHost(current.rootId)) && current.ephemeral) {
        props.onBack();
      }
    });
  };

  return (
    <NavPage
      style={{ flex: 1 }}
      title={host()?.hostName ?? tr('Computer')}
      headerBackTitle={host()?.hostName}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      popOnBack={!hasNameEdit() && !savingName()}
      onBackPress={() => {
        if (hasNameEdit()) void back();
      }}
      ios={{
        headerRightItems: hasNameEdit()
          ? [
              {
                key: 'save',
                label: tr('Save'),
                disabled: busy() || nameComposing(),
                onPress: () => void handleRename(),
              },
            ]
          : [],
      }}
      header={
        <ScreenHeader
          title={host()?.hostName ?? tr('Computer')}
          backLabel={tr('Settings')}
          onBack={() => void back()}
        />
      }
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          style={{ flex: 1 }}
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: 20,
            paddingBottom: Math.max(insets().bottom, 20) + 28,
          }}
        >
          <If
            when={host()}
            else={
              <BannerNotice
                title={tr('Connection is unavailable')}
                actionLabel={tr('Back')}
                onAction={props.onBack}
              />
            }
          >
            <InsetGroup>
              <GroupRow
                title={subtitle()}
                subtitle={
                  connectionError() ?? reconnecting()?.error ?? host()?.platform ?? undefined
                }
                leading={<StatusDot kind={hostStatusKind(props.rootId)} />}
                divider={!host()?.ephemeral}
                dividerInset={16}
              />
              <If when={!host()?.ephemeral}>
                <GroupRow
                  title={tr('Source')}
                  subtitle={hostSourceLabels(host()!)
                    .map((label) => tr(label))
                    .join(' · ')}
                  multiline
                  divider={!conn()}
                />
              </If>
              <If when={!conn() && !host()?.ephemeral}>
                <GroupRow
                  title={
                    operation() === 'reconnect' || hostConnectionProgress(props.rootId)
                      ? tr('Reconnecting…')
                      : tr('Reconnect')
                  }
                  tone="primary"
                  disabled={busy() || !!hostConnectionProgress(props.rootId)}
                  divider={!host()?.mirrored}
                  onPress={() => void handleConnect()}
                />
                <If when={!host()?.mirrored}>
                  <GroupRow
                    title={tr('Reconnect with relay token')}
                    accessibilityLabel={tr('Relay Bearer for {name}', {
                      name: host()!.hostName,
                    })}
                    chevron={!showRelayAuth()}
                    onPress={() => {
                      hapticSelection();
                      showRelayAuth.update((v) => !v);
                    }}
                  />
                  <If when={showRelayAuth()}>
                    <GroupDivider inset={16} />
                    <View style={{ padding: 16, gap: 12 }}>
                      <View style={{ gap: 4 }}>
                        <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                          {tr('Relay URL (optional)')}
                        </Text>
                        <Input
                          accessibilityLabel={tr('Saved Host relay URL')}
                          value={relayUrl()}
                          autoCorrect={platform.os === 'ios' ? false : undefined}
                          autoCapitalize={platform.os === 'ios' ? 'none' : undefined}
                          autoComplete={platform.os === 'ios' ? 'url' : undefined}
                          returnKeyType={platform.os === 'ios' ? 'next' : undefined}
                          submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
                          onSubmit={
                            platform.os === 'ios' ? () => relayTokenInput?.focus() : undefined
                          }
                          keyboardType={platform.os === 'ios' ? 'url' : undefined}
                          placeholder={relays()[0]?.url ?? 'https://relay.example.com'}
                          onChange={({ value }) => relayUrl.set(value)}
                          style={{
                            minHeight: 44,
                            ...(platform.os === 'ios'
                              ? { backgroundColor: 'transparent' }
                              : {
                                  paddingHorizontal: 10,
                                  borderRadius: 8,
                                  backgroundColor: token('grouped-bg'),
                                }),
                            ...type.body,
                            color: token('foreground'),
                          }}
                        />
                      </View>
                      <If when={platform.os === 'ios'}>
                        <GroupDivider inset={0} />
                      </If>
                      <View style={{ gap: 4 }}>
                        <Text style={{ ...type.caption, color: token('muted-foreground') }}>
                          {tr('Relay Bearer token')}
                        </Text>
                        <Input
                          accessibilityLabel={tr('Saved Host relay Bearer token')}
                          ref={(ref) => (relayTokenInput = ref)}
                          value={relayToken()}
                          autoCorrect={platform.os === 'ios' ? false : undefined}
                          autoCapitalize={platform.os === 'ios' ? 'none' : undefined}
                          autoComplete={platform.os === 'ios' ? 'off' : undefined}
                          returnKeyType={platform.os === 'ios' ? 'done' : undefined}
                          placeholder={tr('Paste relay token')}
                          masked
                          onChange={({ value }) => relayToken.set(value)}
                          style={{
                            minHeight: 44,
                            ...(platform.os === 'ios'
                              ? { backgroundColor: 'transparent' }
                              : {
                                  paddingHorizontal: 10,
                                  borderRadius: 8,
                                  backgroundColor: token('grouped-bg'),
                                }),
                            ...type.body,
                            color: token('foreground'),
                          }}
                        />
                      </View>
                      <ActionButton
                        title={tr('Connect with Bearer token')}
                        accessibilityLabel={tr('Connect with Bearer token')}
                        disabled={
                          busy() || !!hostConnectionProgress(props.rootId) || !relayToken().trim()
                        }
                        compact
                        onPress={() => void handleConnect(true)}
                      />
                    </View>
                  </If>
                </If>
              </If>
            </InsetGroup>
            <If when={conn()?.endpoints.includes('notes')}>
              <InsetGroup>
                <GroupRow
                  title={tr('Notes')}
                  value={tr('Read-only')}
                  chevron
                  onPress={() => {
                    const current = conn();
                    if (current) props.onOpenNotes(current.rootId);
                  }}
                />
              </InsetGroup>
            </If>
            <If when={hasAgentEndpoint(conn())}>
              <InsetGroup>
                <GroupRow
                  title={tr('Automations')}
                  chevron
                  onPress={() => props.onOpenAutomations(props.rootId)}
                />
              </InsetGroup>
            </If>
            {props.settings}
            <If when={canRename()}>
              <InsetGroup header={tr('Computer name')}>
                <View style={{ flexDirection: 'row', alignItems: 'center', paddingHorizontal: 16 }}>
                  <Input
                    accessibilityLabel={tr('Computer name')}
                    value={computerName()}
                    disabled={busy()}
                    returnKeyType="done"
                    onCompositionChange={
                      platform.os === 'ios'
                        ? ({ composing }) => nameComposing.set(composing)
                        : undefined
                    }
                    onChange={({ value }) => editedName.set(value)}
                    onSubmit={() => void handleRename()}
                    style={{
                      flex: 1,
                      minWidth: 0,
                      minHeight: 46,
                      ...type.body,
                      color: token('foreground'),
                      backgroundColor: 'transparent',
                    }}
                  />
                  <If when={platform.os !== 'ios' && hasNameEdit()}>
                    <ActionButton
                      title={tr('Save')}
                      compact
                      variant="quiet"
                      disabled={busy()}
                      onPress={() => void handleRename()}
                    />
                  </If>
                </View>
              </InsetGroup>
            </If>

            <If when={conn()}>
              <If when={hostCheckMessage(props.rootId)}>
                <BannerNotice tone="info" title={hostCheckMessage(props.rootId)!} />
              </If>
              <InsetGroup header={tr('Connection')}>
                <GroupRow
                  title={tr('Check connection')}
                  tone="primary"
                  disabled={busy()}
                  divider
                  onPress={() => void run('check', () => checkHostConnection(props.rootId))}
                />
                <If when={props.settings && !host()?.ephemeral && !host()?.mirrored}>
                  <GroupRow
                    title={operation() === 'reconnect' ? tr('Reconnecting…') : tr('Reconnect')}
                    tone="primary"
                    disabled={busy()}
                    divider
                    onPress={() => void handleConnect()}
                  />
                </If>
                <GroupRow
                  title={tr('Disconnect')}
                  disabled={busy()}
                  onPress={() => void confirmDisconnect('disconnect')}
                />
              </InsetGroup>
            </If>
            <InsetGroup header={tr('Diagnostics')}>
              <If when={platform.os === 'ios'}>
                <GroupRow
                  title={tr('All connection records')}
                  chevron
                  divider
                  onPress={props.onOpenLog}
                />
              </If>
              <GroupRow
                title={tr('Connection details')}
                value={showDiagnostics() ? tr('Hide') : tr('Show')}
                divider={showDiagnostics()}
                onPress={() => {
                  hapticSelection();
                  showDiagnostics.update((v) => !v);
                }}
              />
              <If when={showDiagnostics()}>
                <GroupRow
                  title={tr('Root ID')}
                  subtitle={host()!.rootId}
                  multiline
                  divider
                  onPress={() => copyText(host()!.rootId, tr('Root ID'))}
                />
                <If when={host()!.peerId}>
                  <GroupRow
                    title={tr('Host Peer ID')}
                    subtitle={host()!.peerId}
                    divider
                    onPress={() => copyText(host()!.peerId, tr('Host Peer ID'))}
                  />
                </If>
                <If when={devicePeerId()}>
                  <GroupRow
                    title={tr('This iPhone Peer ID')}
                    subtitle={devicePeerId()}
                    divider={
                      (conn()?.endpoints.length ?? host()!.endpoints.length) > 0 ||
                      relays().length > 0
                    }
                    onPress={() => copyText(devicePeerId(), tr('This iPhone Peer ID'))}
                  />
                </If>
                <If when={(conn()?.endpoints.length ?? host()!.endpoints.length) > 0}>
                  <GroupRow
                    title={tr('Endpoints')}
                    subtitle={(conn()?.endpoints ?? host()!.endpoints).join(', ')}
                    divider={relays().length > 0}
                  />
                </If>
                <Each of={relays()} key={(relay) => relay.url}>
                  {(relay) => {
                    const discovery = () => {
                      const port = relay().quicPort;
                      return port == null
                        ? tr('Without a discovery port, direct connections may be harder.')
                        : tr('Direct connection discovery · Port {port}', { port });
                    };
                    return (
                      <GroupRow
                        title={relay().url}
                        subtitle={discovery()}
                        divider={relay().url !== relays().at(-1)?.url}
                      />
                    );
                  }}
                </Each>
              </If>
            </InsetGroup>
            <If when={canUnpair()}>
              <InsetGroup>
                <GroupRow
                  title={tr('Unpair')}
                  tone="destructive"
                  disabled={busy()}
                  onPress={() => void confirmDisconnect('unpair')}
                />
              </InsetGroup>
            </If>
          </If>
        </Scroll>
      </View>
    </NavPage>
  );
}
