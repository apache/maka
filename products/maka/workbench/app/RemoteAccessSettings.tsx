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

import { SettingsAnchor } from './SettingsAnchor';
import { Canvas, Text, View, platform, signal } from 'nsh';
import { SettingsSkeleton } from './Loading';
import { messageDateTime, tr } from './locale';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';
import { builtinDraftUsesHttps, type RemoteAccessSettingsOwner } from './remoteAccessSettingsState';
import { C, captionTextStyle, fontWeights, fontSizes } from './ui';

type Props = { owner: RemoteAccessSettingsOwner };
const shortPeerId = (id: string) => (id.length > 12 ? id.slice(0, 8) + '…' + id.slice(-4) : id);
const peerIdStyle = { ...captionTextStyle, fontFamily: 'monospace' };

export function RemoteAccessSettings({ owner }: Props) {
  return (
    <If
      when={platform.idiom !== 'terminal'}
      else={
        <SettingsBody>
          <SettingsProblem message={tr('Remote Access is available in Maka Desktop.')} />
        </SettingsBody>
      }
    >
      <RemoteAccessForm owner={owner} />
      <If when={owner.confirming() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Revoke access for {device}?', {
            device: owner.confirming()?.label || shortPeerId(owner.confirming()?.peerId ?? ''),
          })}
          body={tr('This disconnects the device immediately. To reconnect, pair it again.')}
          error={owner.actionError()}
          confirm={tr('Revoke')}
          destructive
          disabled={owner.busy()}
          onConfirm={owner.revoke}
          onCancel={owner.cancelRevoke}
        />
      </If>
      <If when={owner.discarding.asking()}>
        <SettingsDiscard
          name={tr('Remote Access')}
          onDiscard={owner.discarding.discard}
          onKeep={owner.discarding.keep}
        />
      </If>
    </If>
  );
}

function RemoteAccessForm({ owner }: Props) {
  const live = () => owner.status()!;
  const draft = () => owner.draft()!;
  const disabled = () => owner.busy() || live().cliOverride || !!owner.loadError();
  const statusLabel = () => {
    switch (live().status) {
      case 'connected':
        return tr('Connected');
      case 'starting':
        return tr('Connecting…');
      case 'error':
        return tr('Error');
      case 'disabled':
        return tr('Off');
    }
  };
  return (
    <If
      when={owner.status() && owner.draft()}
      else={
        <SettingsBody>
          <If when={owner.loadError()} else={<SettingsSkeleton padded={false} rows={3} />}>
            <SettingsProblem message={owner.loadError()} retry={owner.refresh} />
          </If>
        </SettingsBody>
      }
    >
      <SettingsBody
        footerShown={owner.anyDirty()}
        footer={
          <SettingsFormFooter
            section={tr('Remote Access')}
            discard={owner.discard}
            saveLabel={tr('Save')}
            save={owner.save}
            canSave={
              !owner.anyBusy() &&
              !owner.loadError() &&
              ((owner.dirty() && !live().cliOverride) ||
                (owner.builtinDirty() && !owner.builtinStatus()?.blockedReason))
            }
            busy={owner.anyBusy()}
          />
        }
      >
        <If when={owner.loadError()}>
          <SettingsProblem message={owner.loadError()} retry={owner.refresh} />
        </If>
        <SettingsAnchor id="connection-status">
          <SettingsSection title={tr('Connection status')}>
            <SettingsAnchor id="remote-access">
              <SettingsRow
                label={tr('Remote Access')}
                trailing={
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                      color:
                        live().status === 'error'
                          ? C.danger
                          : live().status === 'connected'
                            ? C.success
                            : C.muted,
                    }}
                  >
                    {statusLabel()}
                  </Text>
                }
              />
            </SettingsAnchor>
            <If when={live().error}>
              <SettingsRow
                label={tr('Relay')}
                description={live().error ?? undefined}
                tone="danger"
                trailing={
                  <If when={!live().cliOverride}>
                    <SettingsButton
                      label={tr('Retry')}
                      disabled={disabled()}
                      onPress={owner.retry}
                    />
                  </If>
                }
              />
            </If>
            <SettingsAnchor id="host-peer-id">
              <SettingsRow
                label={tr('Host Peer ID')}
                detail={
                  <Text style={{ ...peerIdStyle, color: C.muted }}>
                    {shortPeerId(live().peerId)}
                  </Text>
                }
                trailing={
                  <SettingsButton
                    label={owner.copied() === 'peer' ? tr('Copied') : tr('Copy')}
                    accessibilityLabel={tr('Copy Host Peer ID')}
                    onPress={() => owner.copy('peer', live().peerId)}
                  />
                }
              />
            </SettingsAnchor>
            <SettingsAnchor id="connected-relays">
              <SettingsRow
                label={tr('Connected relays')}
                description={live().connectedRelays.join(' · ') || tr('No relay connected')}
              />
            </SettingsAnchor>
          </SettingsSection>
        </SettingsAnchor>
        <BuiltinServerSection owner={owner} />
        <SettingsAnchor id="configuration">
          <SettingsSection
            title={tr('Configuration')}
            note={
              owner.builtinStatus()?.state === 'running'
                ? tr('Relay settings are managed by the built-in Maka Server.')
                : live().cliOverride
                  ? tr('Relay settings are controlled by Host launch flags.')
                  : undefined
            }
          >
            <SettingsAnchor
              id="enable-remote-access"
              includes={draft().enabled ? [] : ['relay-only-disable-direct-p2p', 'relays']}
            >
              <SettingsSwitch
                label={tr('Enable Remote Access')}
                checked={draft().enabled}
                disabled={disabled()}
                onPress={() => owner.setEnabled(!draft().enabled)}
              />
            </SettingsAnchor>
            <If when={draft().enabled}>
              <SettingsAnchor id="relay-only-disable-direct-p2p">
                <SettingsSwitch
                  label={tr('Relay only (disable direct P2P)')}
                  checked={draft().relayOnly}
                  disabled={disabled()}
                  onPress={() => owner.setRelayOnly(!draft().relayOnly)}
                />
              </SettingsAnchor>
              <SettingsAnchor id="relays">
                <SettingsRow
                  label={tr('Relays')}
                  trailing={
                    <SettingsButton
                      label={tr('Add relay')}
                      disabled={disabled()}
                      onPress={owner.addRelay}
                    />
                  }
                />
              </SettingsAnchor>
            </If>
          </SettingsSection>
        </SettingsAnchor>
        <If when={draft().enabled}>
          <Each of={draft().relays} key={(relay) => relay.id}>
            {(relay) => (
              <SettingsSection
                title={tr('Relay {number}', {
                  number: draft().relays.findIndex((item) => item.id === relay().id) + 1,
                })}
                trailing={
                  <SettingsButton
                    label={tr('Remove')}
                    disabled={disabled()}
                    onPress={() => owner.removeRelay(relay().id)}
                  />
                }
              >
                <SettingsInput
                  label={tr('Relay URL')}
                  placeholder="https://relay.example.org"
                  value={relay().url}
                  disabled={disabled()}
                  error={
                    relay().url && owner.urlError(relay())
                      ? tr('Enter an HTTP or HTTPS relay URL.')
                      : undefined
                  }
                  change={(url) => owner.editRelay(relay().id, { url })}
                />
                <SettingsInput
                  label={tr('QUIC port')}
                  placeholder={tr('Optional')}
                  value={relay().quicPort}
                  disabled={disabled()}
                  error={owner.portError(relay()) ? tr('Enter a port from 1 to 65535.') : undefined}
                  change={(quicPort) => owner.editRelay(relay().id, { quicPort })}
                />
                <SettingsInput
                  label={tr('TLS certificate SHA-256')}
                  placeholder={tr('Optional')}
                  value={relay().certSha256}
                  disabled={disabled()}
                  change={(certSha256) => owner.editRelay(relay().id, { certSha256 })}
                />
                <SettingsInput
                  label={tr('TLS CA certificate path')}
                  placeholder={tr('Optional')}
                  value={relay().caDerPath}
                  disabled={disabled()}
                  change={(caDerPath) => owner.editRelay(relay().id, { caDerPath })}
                />
                <SettingsSelect
                  label={tr('Relay Bearer token')}
                  value={owner.relayAuth(relay())}
                  disabled={disabled()}
                  choices={[
                    {
                      value: 'keep',
                      title: owner.hasSavedToken(relay()) ? tr('Keep saved token') : tr('No token'),
                    },
                    { value: 'replace', title: tr('Replace') },
                    ...(owner.hasSavedToken(relay())
                      ? [{ value: 'clear', title: tr('Clear') }]
                      : []),
                  ]}
                  change={(auth) =>
                    owner.editRelay(relay().id, {
                      auth: auth as 'keep' | 'clear' | 'replace',
                      token: '',
                    })
                  }
                />
                <If when={relay().auth === 'replace'}>
                  <SettingsInput
                    label={tr('New Bearer token')}
                    masked
                    value={relay().token}
                    disabled={disabled()}
                    change={(token) => owner.editRelay(relay().id, { token })}
                  />
                </If>
              </SettingsSection>
            )}
          </Each>
        </If>
        <If when={owner.actionError()}>
          <SettingsProblem message={owner.actionError()} />
        </If>
        <Pairing owner={owner} />
        <SettingsAnchor id="paired-devices">
          <SettingsSection title={tr('Paired devices')}>
            <If when={!owner.devices().length}>
              <SettingsRow label={tr('No paired devices')} />
            </If>
            <Each of={owner.devices()} key={(device) => device.peerId}>
              {(device) => (
                <SettingsRow
                  label={device().label || tr('Unnamed device')}
                  detail={
                    <>
                      <Text style={{ ...peerIdStyle, color: C.muted }}>
                        {shortPeerId(device().peerId)}
                      </Text>
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {[
                          device().createdAt &&
                            tr('Paired {time}', {
                              time: messageDateTime(Date.parse(device().createdAt)),
                            }),
                          device().lastActiveAt &&
                            tr('Last active {time}', {
                              time: messageDateTime(Date.parse(device().lastActiveAt!)),
                            }),
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </Text>
                    </>
                  }
                  trailing={
                    <SettingsButton
                      label={tr('Revoke')}
                      tone="danger"
                      disabled={owner.busy()}
                      onPress={() => owner.confirmRevoke(device())}
                    />
                  }
                />
              )}
            </Each>
          </SettingsSection>
        </SettingsAnchor>
      </SettingsBody>
    </If>
  );
}

function BuiltinServerSection({ owner }: Props) {
  const showAdvanced = signal(false);
  const live = () => owner.builtinStatus();
  const form = () => owner.builtinDraft();
  const blocked = () => Boolean(live()?.blockedReason);
  const disabled = () => owner.builtinBusy() || blocked();
  const usesHttps = () => {
    const f = form();
    return f ? builtinDraftUsesHttps(f) : false;
  };
  const blockedNote = () => {
    switch (live()?.blockedReason) {
      case 'externalServer':
        return tr('This computer is already joined to an external Maka Server.');
      case 'invalidMembership':
        return tr('Could not read Maka Server membership.');
      case 'cliOverride':
        return tr('Relay settings are controlled by Host launch flags.');
      default:
        return undefined;
    }
  };
  const stateLabel = () => {
    switch (live()?.state) {
      case 'running':
        return tr('Running');
      case 'error':
        return tr('Error');
      default:
        return tr('Off');
    }
  };
  const validPort = (raw: string) =>
    /^\d+$/.test(raw.trim()) && Number(raw) >= 1 && Number(raw) <= 65535;
  const samePort = () => {
    const f = form();
    return (
      !!f &&
      validPort(f.apiPort) &&
      validPort(f.relayPort) &&
      Number(f.apiPort) === Number(f.relayPort)
    );
  };
  return (
    <If when={live() && form()}>
      <SettingsAnchor id="maka-server">
        <SettingsSection
          title={tr('Maka Server')}
          note={
            blockedNote() ??
            tr(
              'Run a Maka Server inside this Desktop app so browsers and phones can connect directly without a CLI. It stops and updates together with Maka Desktop.',
            )
          }
          noteWarns={live()?.blockedReason === 'invalidMembership'}
        >
          <SettingsRow
            label={tr('Server status')}
            trailing={
              <Text
                style={{
                  ...captionTextStyle,
                  fontWeight: fontWeights.medium,
                  color:
                    live()!.state === 'running'
                      ? C.success
                      : live()!.state === 'error'
                        ? C.danger
                        : C.muted,
                }}
              >
                {stateLabel()}
              </Text>
            }
          />
          <SettingsAnchor id="expose-maka-server">
            <SettingsSwitch
              label={tr('Expose this computer as a Maka Server')}
              checked={form()!.enabled}
              disabled={disabled()}
              onPress={() => owner.setBuiltinEnabled(!form()!.enabled)}
            />
          </SettingsAnchor>
          <If when={form()!.enabled}>
            <SettingsSelect
              label={tr('Network access')}
              value={form()!.bindMode}
              disabled={disabled()}
              choices={[
                { value: 'localOnly', title: tr('This computer only (127.0.0.1)') },
                { value: 'network', title: tr('Local network / VPN (0.0.0.0)') },
                { value: 'custom', title: tr('Custom IP address') },
              ]}
              change={(value) =>
                owner.setBuiltinBindMode(value as 'localOnly' | 'network' | 'custom')
              }
            />
            <If when={form()!.bindMode === 'custom'}>
              <SettingsInput
                label={tr('Bind IP address')}
                description={tr(
                  'Listen on a specific interface IP such as a Tailscale or LAN address.',
                )}
                placeholder="100.64.0.5"
                value={form()!.bindIp}
                disabled={disabled()}
                error={
                  !form()!.bindIp.trim()
                    ? tr('Enter a bind IP address for custom network mode.')
                    : undefined
                }
                change={(bindIp) => owner.editBuiltin({ bindIp })}
              />
            </If>
            <SettingsInput
              label={tr('Web & API port')}
              placeholder="3341"
              value={form()!.apiPort}
              disabled={disabled()}
              error={
                !validPort(form()!.apiPort)
                  ? tr('Enter a port from 1 to 65535.')
                  : samePort()
                    ? tr('Web & API port and Relay port must be different.')
                    : undefined
              }
              change={owner.setBuiltinApiPort}
            />
            <SettingsInput
              label={tr('Relay port')}
              placeholder="3340"
              value={form()!.relayPort}
              disabled={disabled()}
              error={
                !validPort(form()!.relayPort)
                  ? tr('Enter a port from 1 to 65535.')
                  : samePort()
                    ? tr('Web & API port and Relay port must be different.')
                    : undefined
              }
              change={owner.setBuiltinRelayPort}
            />
            <If when={form()!.bindMode !== 'localOnly'}>
              <SettingsInput
                label={tr('Advertise host')}
                description={tr('Public hostname or IP shared in invite links and relay routes.')}
                placeholder={tr('Auto-detect LAN IP')}
                value={form()!.advertiseHost}
                disabled={disabled()}
                change={owner.setBuiltinAdvertiseHost}
              />
              <SettingsSelect
                label={tr('TLS & transport')}
                description={
                  form()!.tlsMode === 'http'
                    ? tr(
                        'Plain HTTP without TLS. Use only on encrypted private networks such as Tailscale or WireGuard, or behind a TLS reverse proxy.',
                      )
                    : form()!.tlsMode === 'custom'
                      ? tr('Serve HTTPS using your own PEM certificate and private key.')
                      : tr(
                          'Automatic HTTPS with a self-signed certificate managed in state directory.',
                        )
                }
                value={form()!.tlsMode}
                disabled={disabled()}
                choices={[
                  { value: 'auto', title: tr('Automatic HTTPS (self-signed)') },
                  { value: 'custom', title: tr('Custom TLS certificate (PEM)') },
                  { value: 'http', title: tr('Plain HTTP (no HTTPS)') },
                ]}
                change={(value) => owner.setBuiltinTlsMode(value as 'auto' | 'custom' | 'http')}
              />
              <If when={form()!.tlsMode === 'custom'}>
                <SettingsInput
                  label={tr('TLS certificate path')}
                  placeholder="/path/to/fullchain.pem"
                  value={form()!.tlsCertPath}
                  disabled={disabled()}
                  change={(tlsCertPath) => owner.editBuiltin({ tlsCertPath })}
                />
                <SettingsInput
                  label={tr('TLS private key path')}
                  placeholder="/path/to/privkey.pem"
                  value={form()!.tlsKeyPath}
                  disabled={disabled()}
                  change={(tlsKeyPath) => owner.editBuiltin({ tlsKeyPath })}
                />
              </If>
            </If>
            <SettingsRow
              label={tr('Advanced server options')}
              description={tr(
                'Web console, local mirror sync, QUIC discovery, custom SANs, relay auth, webhook, and data directory.',
              )}
              trailing={
                <SettingsButton
                  label={showAdvanced() ? tr('Hide') : tr('Show')}
                  tone="quiet"
                  onPress={() => showAdvanced.set(!showAdvanced())}
                />
              }
            />
            <If when={showAdvanced()}>
              <SettingsSwitch
                label={tr('Serve Web console')}
                description={tr(
                  'Expose the built-in browser console and live chat UI on the API port.',
                )}
                checked={form()!.webEnabled}
                disabled={disabled()}
                onPress={() => owner.editBuiltin({ webEnabled: !form()!.webEnabled })}
              />
              <SettingsSwitch
                label={tr('Mirror local conversations')}
                description={tr(
                  'Sync this computer’s conversations to the server’s offline mirror and search index.',
                )}
                checked={form()!.mirrorEnabled}
                disabled={disabled()}
                onPress={() => owner.editBuiltin({ mirrorEnabled: !form()!.mirrorEnabled })}
              />
              <SettingsInput
                label={tr('QUIC UDP port')}
                description={
                  usesHttps()
                    ? tr('Optional UDP port for QUIC address discovery.')
                    : tr('Requires HTTPS to be enabled.')
                }
                placeholder="3340"
                value={form()!.quicPort}
                disabled={disabled() || !usesHttps()}
                error={
                  usesHttps() && form()!.quicPort.trim() && !validPort(form()!.quicPort)
                    ? tr('Enter a QUIC UDP port from 1 to 65535.')
                    : undefined
                }
                change={(quicPort) => owner.editBuiltin({ quicPort })}
              />
              <If when={form()!.bindMode !== 'localOnly' && form()!.tlsMode === 'auto'}>
                <SettingsInput
                  label={tr('Extra TLS SANs')}
                  description={tr(
                    'Comma-separated extra hostnames or IP addresses included in the self-signed certificate.',
                  )}
                  placeholder="maka.local, 100.64.0.5"
                  value={form()!.tlsSans}
                  disabled={disabled()}
                  change={(tlsSans) => owner.editBuiltin({ tlsSans })}
                />
              </If>
              <SettingsSelect
                label={tr('Relay auth token')}
                description={
                  usesHttps()
                    ? tr('Optional Bearer token required by HTTPS relay clients.')
                    : tr('Requires HTTPS to be enabled.')
                }
                value={owner.builtinRelayAuth()}
                disabled={disabled() || !usesHttps()}
                choices={[
                  {
                    value: 'keep',
                    title: owner.builtinHasSavedRelayToken()
                      ? tr('Keep saved token')
                      : tr('No token'),
                  },
                  { value: 'replace', title: tr('Replace') },
                  ...(owner.builtinHasSavedRelayToken()
                    ? [{ value: 'clear', title: tr('Clear') }]
                    : []),
                ]}
                change={(relayAuthAction) =>
                  owner.editBuiltin({
                    relayAuthAction: relayAuthAction as 'keep' | 'replace' | 'clear',
                    relayAuthToken: '',
                  })
                }
              />
              <If when={usesHttps() && form()!.relayAuthAction === 'replace'}>
                <SettingsInput
                  label={tr('New Bearer token')}
                  placeholder={tr('Optional Bearer token')}
                  masked
                  value={form()!.relayAuthToken}
                  disabled={disabled()}
                  change={(relayAuthToken) => owner.editBuiltin({ relayAuthToken })}
                />
              </If>
              <SettingsInput
                label={tr('Additional web origins')}
                description={tr(
                  'Comma-separated http:// or https:// browser origins allowed by the Web gateway.',
                )}
                placeholder="https://maka.example.com"
                value={form()!.webOrigins}
                disabled={disabled()}
                change={(webOrigins) => owner.editBuiltin({ webOrigins })}
              />
              <SettingsInput
                label={tr('Notification webhook URL')}
                description={tr('Optional HTTP/HTTPS endpoint for JSON notification POSTs.')}
                placeholder="https://hooks.example.com/maka"
                value={form()!.notifyWebhook}
                disabled={disabled()}
                change={(notifyWebhook) => owner.editBuiltin({ notifyWebhook })}
              />
              <SettingsInput
                label={tr('Custom data directory')}
                description={tr(
                  'Leave empty to store server databases under this Root’s maka-server folder.',
                )}
                placeholder={tr('Default (<root>/maka-server)')}
                value={form()!.stateDir}
                disabled={disabled()}
                change={(stateDir) => owner.editBuiltin({ stateDir })}
              />
            </If>
          </If>
          <If when={owner.builtinError() || live()!.error}>
            <SettingsRow
              label={tr('Error')}
              description={owner.builtinError() || live()!.error || undefined}
              tone="danger"
            />
          </If>
          <If when={live()!.state === 'running' && live()!.webUrl}>
            <SettingsRow
              label={tr('Web console')}
              detail={<Text style={{ ...peerIdStyle, color: C.muted }}>{live()!.webUrl!}</Text>}
              trailing={
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                  <SettingsButton label={tr('Open')} onPress={() => owner.openBuiltinWebUrl()} />
                  <SettingsButton
                    label={tr('Storage')}
                    tone="quiet"
                    onPress={() => owner.openBuiltinWebUrl('storage')}
                  />
                  <SettingsButton
                    label={owner.copied() === 'webUrl' ? tr('Copied') : tr('Copy')}
                    onPress={() => void owner.copy('webUrl', live()!.webUrl!)}
                  />
                </View>
              }
            />
          </If>
          <If when={live()!.state === 'running' && !live()!.webUrl && live()!.serverUrl}>
            <SettingsRow
              label={tr('Server URL')}
              detail={<Text style={{ ...peerIdStyle, color: C.muted }}>{live()!.serverUrl!}</Text>}
              trailing={
                <SettingsButton
                  label={owner.copied() === 'serverUrl' ? tr('Copied') : tr('Copy')}
                  onPress={() => void owner.copy('serverUrl', live()!.serverUrl!)}
                />
              }
            />
          </If>
          <If when={live()!.state === 'running' && live()!.adminToken}>
            <SettingsRow
              label={tr('Admin token')}
              detail={<Text style={{ ...peerIdStyle, color: C.muted }}>••••••••••••••••</Text>}
              trailing={
                <SettingsButton
                  label={owner.copied() === 'adminToken' ? tr('Copied') : tr('Copy')}
                  onPress={() => void owner.copy('adminToken', live()!.adminToken!)}
                />
              }
            />
          </If>
          <If when={live()!.state === 'running' && live()!.certSha256}>
            <SettingsRow
              label={tr('TLS fingerprint')}
              detail={
                <Text style={{ ...peerIdStyle, color: C.muted }}>
                  {shortPeerId(live()!.certSha256!)}
                </Text>
              }
              trailing={
                <SettingsButton
                  label={owner.copied() === 'certSha256' ? tr('Copied') : tr('Copy')}
                  onPress={() => void owner.copy('certSha256', live()!.certSha256!)}
                />
              }
            />
          </If>
        </SettingsSection>
      </SettingsAnchor>
    </If>
  );
}

function Pairing({ owner }: Props) {
  const code = () => owner.activeInvite()?.qr;
  const active = owner.activeInvite;
  const moduleSize = () => Math.max(2, Math.min(5, Math.floor(320 / ((code()?.length ?? 0) + 8))));
  const side = () => ((code()?.length ?? 0) + 8) * moduleSize();
  return (
    <SettingsAnchor id="pair-new-device">
      <SettingsSection title={tr('Pair new device')}>
        <If when={owner.sas()}>
          <SettingsRow
            label={tr('SAS verification code')}
            description={tr('Confirm only if this code matches the one on your phone.')}
            trailing={
              <View
                style={{
                  backgroundColor: C.cardRaised,
                  borderRadius: 8,
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                }}
              >
                <Text
                  style={{
                    color: C.text,
                    fontFamily: 'monospace',
                    fontVariant: ['tabular-nums'],
                    fontSize: fontSizes.heading,
                    fontWeight: fontWeights.medium,
                    letterSpacing: 3,
                  }}
                >
                  {owner.sas()?.sas}
                </Text>
              </View>
            }
          />
        </If>
        <SettingsRow
          label={
            owner.pairing().kind === 'expired' ? tr('Pairing link expired') : tr('Pairing link')
          }
          detail={
            <If when={active()}>
              <Text style={{ ...captionTextStyle, color: C.muted, fontVariant: ['tabular-nums'] }}>
                {tr('Expires in {seconds}s', { seconds: owner.secondsLeft() })}
              </Text>
            </If>
          }
          description={
            !owner.canPair() ? tr('Connect to a relay before pairing a device.') : undefined
          }
          trailing={
            <SettingsButton
              label={owner.pairing().kind !== 'idle' ? tr('Regenerate') : tr('Pair device')}
              tone="primary"
              disabled={!owner.canPair() || owner.busy()}
              onPress={owner.pair}
            />
          }
        />
        <If when={active()}>
          <SettingsRow
            label={tr('Scan with the Maka app')}
            description={
              !code() ? tr('This link is too long for a QR code. Copy it instead.') : undefined
            }
            trailing={
              <SettingsButton
                label={owner.copied() === 'invite' ? tr('Copied') : tr('Copy pairing link')}
                onPress={() => owner.copy('invite', owner.activeInvite()!.uri)}
              />
            }
          />
          <If when={code()}>
            <View style={{ alignItems: 'center', paddingVertical: 16 }}>
              <RowLine />
              <View
                style={{ borderRadius: 8, overflow: 'hidden', borderWidth: 1, borderColor: C.line }}
              >
                <Canvas
                  accessibilityElementsHidden
                  style={{ width: side(), height: side() }}
                  draw={(ctx) => {
                    const matrix = code();
                    if (!matrix) return;
                    const unit = moduleSize();
                    // QR optical colors are data, independent of the window appearance.
                    ctx.fillStyle = '#fff';
                    ctx.fillRect(0, 0, side(), side());
                    ctx.fillStyle = '#000';
                    matrix.forEach((row, y) =>
                      row.forEach((dark, x) => {
                        if (dark) ctx.fillRect((x + 4) * unit, (y + 4) * unit, unit, unit);
                      }),
                    );
                  }}
                />
              </View>
            </View>
          </If>
        </If>
      </SettingsSection>
    </SettingsAnchor>
  );
}
