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
import { Canvas, Text, View, effect, platform, signal } from 'nsh';
import { useHost } from './host';
import { settingsValue } from './settingsOperations';
import type {
  RemoteModelSharingPolicy,
  SettingsAssistantPreferences,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { ServerUpdates } from './ServerUpdates';
import { HostUpdates } from './HostUpdates';
import { SettingsSkeleton } from './Loading';
import { messageDateTime } from './localDayClock';
import { tr } from './locale';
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
  SettingsSegmented,
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';
import {
  builtinDraftUsesHttps,
  type RemoteAccessMode,
  type RemoteAccessSettingsOwner,
  type ServerScope,
} from './remoteAccessSettingsState';
import { C, captionTextStyle, fontWeights, fontSizes, radius } from './ui';

function normalizeSharingPolicy(
  raw: RemoteModelSharingPolicy | null | undefined,
): Required<RemoteModelSharingPolicy> {
  return {
    enabled: Boolean(raw?.enabled),
    allowCoLocated: raw?.allowCoLocated ?? true,
    shareExternalAgents: raw?.shareExternalAgents ?? true,
  };
}

function RemoteModelSharingSection() {
  const host = useHost();
  const loading = signal(true);
  const saving = signal(false);
  const error = signal<string | null>(null);
  const revision = signal<number | null>(null);
  const policy = signal<Required<RemoteModelSharingPolicy>>(normalizeSharingPolicy(undefined));
  let alive = true;
  const load = async () => {
    try {
      const prefs = (await host.query(
        'settings',
        'assistantPreferences',
        {},
      )) as SettingsAssistantPreferences;
      if (!alive) return;
      revision.set(prefs.revision);
      policy.set(normalizeSharingPolicy(prefs.remoteModelSharing));
      error.set(null);
    } catch (reason) {
      if (alive) error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (alive) loading.set(false);
    }
  };
  effect(() => {
    alive = true;
    void load();
    return () => {
      alive = false;
    };
  });
  const update = async (patch: Partial<Required<RemoteModelSharingPolicy>>) => {
    if (saving()) return;
    saving.set(true);
    error.set(null);
    try {
      if (revision() === null) await load();
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const rev = revision();
        if (rev === null) return;
        const next: Required<RemoteModelSharingPolicy> = { ...policy(), ...patch };
        const { reply } = await host.settingsMutation('settings', 'updateAssistantPreferences', {
          expectedRevision: rev,
          mutation: { kind: 'remote_model_sharing', value: next },
        });
        const res = settingsValue(reply) as SettingsPreferencesUpdated;
        if (!alive) return;
        if (res.kind === 'committed') {
          revision.set(res.revision);
          policy.set(next);
          return;
        }
        if (res.kind === 'revision_conflict') {
          await load();
          continue;
        }
        error.set(tr('Could not update model sharing settings.'));
        return;
      }
      error.set(tr('Could not update model sharing settings.'));
    } catch (reason) {
      if (alive) error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (alive) saving.set(false);
    }
  };
  return (
    <SettingsSection
      title={tr('Model & external agent sharing')}
      note={tr(
        'Allow other computers to run model requests and external agents through this computer while keeping workspace files and tools on the requesting computer.',
      )}
    >
      <If when={error()}>{(msg) => <SettingsProblem message={msg()} />}</If>
      <SettingsSwitch
        label={tr('Share models with peer computers')}
        description={tr(
          'Let enrolled Maka Server computers use this computer’s model connections without copying credentials.',
        )}
        checked={Boolean(policy().enabled)}
        disabled={loading() || saving()}
        onPress={() => void update({ enabled: !policy().enabled })}
      />
      <SettingsSwitch
        label={tr('Share external agents')}
        description={tr(
          'Let authorized peers invoke this computer’s external agents (Claude, AGY, Codex, ACP) against their own Maka MCP workspace.',
        )}
        checked={Boolean(policy().shareExternalAgents)}
        disabled={loading() || saving()}
        onPress={() => void update({ shareExternalAgents: !policy().shareExternalAgents })}
      />
      <SettingsSwitch
        label={tr('Share with co-located local peers (WSL)')}
        description={tr(
          'Allow co-located local peer Hosts such as WSL to use this computer’s model connections and external agents.',
        )}
        checked={Boolean(policy().allowCoLocated)}
        disabled={loading() || saving()}
        onPress={() => void update({ allowCoLocated: !policy().allowCoLocated })}
      />
    </SettingsSection>
  );
}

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
      <If when={owner.updateSelection()}>
        {(selection) => (
          <HostUpdates
            name={selection().computer.displayName}
            rootId={selection().computer.rootId}
            send={(request) => owner.hostUpdate(selection(), request)}
            close={() => owner.updateSelection.set(null)}
          />
        )}
      </If>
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
      <If when={owner.confirmingLeave() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Leave this Maka Server?')}
          body={tr(
            'This computer will disconnect from the server and stop syncing remote computers. Local conversations stay on this computer.',
          )}
          error={owner.joinError()}
          confirm={tr('Leave Server')}
          destructive
          disabled={owner.joinBusy()}
          onConfirm={() => void owner.leaveServer()}
          onCancel={owner.cancelLeaveServer}
        />
      </If>
      <If when={owner.serverRevokeTarget() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Revoke access for {device}?', {
            device: owner.serverRevokeTarget()?.displayName ?? '',
          })}
          body={
            owner.serverRevokeTarget()?.kind === 'host'
              ? tr(
                  'This disconnects the computer and its companion desktop client immediately. To reconnect, issue a new invitation.',
                )
              : tr('This disconnects the device immediately. To reconnect, issue a new invitation.')
          }
          error={owner.serverRevokeError()}
          confirm={tr('Revoke')}
          destructive
          disabled={owner.serverRevokeBusy()}
          onConfirm={() => void owner.confirmServerRevoke()}
          onCancel={owner.cancelServerRevoke}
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
  const showDirectAdvanced = signal(false);
  const live = () => owner.status()!;
  const draft = () => owner.draft()!;
  const disabled = () => owner.busy() || live().cliOverride || !!owner.loadError();
  const mode = () => owner.mode();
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
          <SettingsSection
            title={tr('Remote Access')}
            note={
              owner.cliLaunchOverride()
                ? tr('Relay settings are controlled by Host launch flags.')
                : tr(
                    'Connect your computers, browsers, and phones through a Maka Server so all your sessions stay reachable from one place.',
                  )
            }
          >
            <SettingsAnchor id="remote-access">
              <SettingsSegmented
                label={tr('Mode')}
                value={mode()}
                disabled={owner.anyBusy() || owner.cliLaunchOverride()}
                choices={[
                  { value: 'off', title: tr('Off') },
                  {
                    value: 'builtin',
                    title: tr('Host a Server'),
                    disabled: Boolean(owner.builtinStatus()?.blockedReason),
                  },
                  {
                    value: 'join',
                    title: tr('Join a Server'),
                    disabled: owner.builtinStatus()?.state === 'running',
                  },
                ]}
                change={(value) => owner.setMode(value as RemoteAccessMode)}
              />
            </SettingsAnchor>
            <If when={live().status !== 'disabled' || live().error}>
              <SettingsRow
                label={tr('Connection status')}
                description={
                  live().connectedRelays.length > 0 ? live().connectedRelays.join(' · ') : undefined
                }
                trailing={
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                      color:
                        live().status === 'connected'
                          ? C.success
                          : live().status === 'error'
                            ? C.danger
                            : live().status === 'starting'
                              ? C.warning
                              : C.muted,
                    }}
                  >
                    {statusLabel()}
                  </Text>
                }
              />
            </If>
            <If when={live().error}>
              <SettingsRow
                label={tr('Error')}
                description={live().error!}
                tone="danger"
                trailing={
                  <SettingsButton label={tr('Retry')} disabled={disabled()} onPress={owner.retry} />
                }
              />
            </If>
          </SettingsSection>
        </SettingsAnchor>

        <RemoteModelSharingSection />

        <If when={mode() === 'builtin'}>
          <BuiltinServerSection owner={owner} />
          <If when={owner.builtinStatus()?.state === 'running'}>
            <ServerMembersSection owner={owner} scope="builtin" />
          </If>
        </If>

        <If when={mode() === 'join'}>
          <JoinServerSection owner={owner} />
          <If when={owner.fleetServer()?.serverUrl}>
            <ExternalServerUpdates owner={owner} />
            <ServerMembersSection owner={owner} scope="external" />
          </If>
        </If>

        <If when={live().serverDevices}>
          {(roster) => (
            <SettingsSection
              title={tr('Server devices')}
              note={tr('Changes apply only to this computer.')}
            >
              <If when={roster().error}>
                <SettingsRow
                  label={tr('Error')}
                  description={roster().error ?? undefined}
                  tone="danger"
                />
              </If>
              <If when={roster().devices.length === 0}>
                <SettingsRow label={tr('No devices enrolled.')} tone="muted" />
              </If>
              <Each of={roster().devices} key={(device) => device.peerId}>
                {(device) => (
                  <SettingsSwitch
                    label={device().name}
                    status={
                      device().allowedOnHost && !device().grantApplied
                        ? tr('Waiting for Server sync…')
                        : undefined
                    }
                    accessibilityLabel={tr('Allow access to this computer for {device}', {
                      device: device().name,
                    })}
                    checked={device().allowedOnHost}
                    disabled={owner.anyBusy() || !!owner.loadError()}
                    onPress={() =>
                      void owner.setServerDeviceAccess(
                        roster().rosterId,
                        device().peerId,
                        !device().allowedOnHost,
                      )
                    }
                  />
                )}
              </Each>
            </SettingsSection>
          )}
        </If>
        <If when={owner.actionError() && !owner.confirming()}>
          <SettingsProblem message={owner.actionError()} />
        </If>

        <SettingsSection title={tr('Direct P2P & manual connection')}>
          <SettingsRow
            label={tr('Advanced direct connection options')}
            description={tr(
              'Manual relay URLs, legacy one-to-one device pairing, and direct WebSocket connections.',
            )}
            trailing={
              <SettingsButton
                label={showDirectAdvanced() ? tr('Hide') : tr('Show')}
                tone="quiet"
                onPress={() => showDirectAdvanced.set(!showDirectAdvanced())}
              />
            }
          />
          <If when={showDirectAdvanced()}>
            <SettingsRow
              label={tr('Device ID')}
              detail={
                <Text style={{ ...peerIdStyle, color: C.muted }}>{shortPeerId(live().peerId)}</Text>
              }
              trailing={
                <SettingsButton
                  label={owner.copied() === 'peer' ? tr('Copied') : tr('Copy')}
                  onPress={() => void owner.copy('peer', live().peerId)}
                />
              }
            />
            <SettingsAnchor id="enable-remote-access">
              <SettingsSwitch
                label={tr('Enable Remote Access')}
                checked={draft().enabled}
                disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                onPress={() => owner.setEnabled(!draft().enabled)}
              />
            </SettingsAnchor>
            <If when={draft().enabled}>
              <SettingsSwitch
                label={tr('Relay only (disable direct P2P)')}
                checked={draft().relayOnly}
                disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                onPress={() => owner.setRelayOnly(!draft().relayOnly)}
              />
              <SettingsRow
                label={tr('Relays')}
                trailing={
                  <SettingsButton
                    label={tr('Add relay')}
                    disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                    onPress={owner.addRelay}
                  />
                }
              />
              <Each of={draft().relays} key={(relay) => relay.id}>
                {(relay, index) => (
                  <View style={{ paddingTop: index() > 0 ? 12 : 0 }}>
                    <If when={index() > 0}>
                      <RowLine />
                    </If>
                    <SettingsRow
                      label={tr('Relay {number}', { number: String(index() + 1) })}
                      trailing={
                        <If when={draft().relays.length > 1}>
                          <SettingsButton
                            label={tr('Remove')}
                            tone="quiet"
                            disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                            onPress={() => owner.removeRelay(relay().id)}
                          />
                        </If>
                      }
                    />
                    <SettingsInput
                      label={tr('Relay URL')}
                      placeholder="https://relay.example.com"
                      value={relay().url}
                      disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                      error={
                        relay().url.trim() && owner.urlError(relay())
                          ? tr('Enter an HTTP or HTTPS relay URL.')
                          : undefined
                      }
                      change={(url) => owner.editRelay(relay().id, { url })}
                    />
                    <SettingsInput
                      label={tr('QUIC port (optional)')}
                      placeholder="7840"
                      value={relay().quicPort}
                      disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                      error={
                        owner.portError(relay()) ? tr('Enter a port from 1 to 65535.') : undefined
                      }
                      change={(quicPort) => owner.editRelay(relay().id, { quicPort })}
                    />
                    <SettingsInput
                      label={tr('Certificate SHA-256 (optional)')}
                      placeholder={tr('64 hex characters')}
                      value={relay().certSha256}
                      disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                      change={(certSha256) => owner.editRelay(relay().id, { certSha256 })}
                    />
                    <SettingsInput
                      label={tr('CA certificate path (optional)')}
                      placeholder="/path/to/ca.der"
                      value={relay().caDerPath}
                      disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                      change={(caDerPath) => owner.editRelay(relay().id, { caDerPath })}
                    />
                    <SettingsSelect
                      label={tr('Bearer token')}
                      value={owner.relayAuth(relay())}
                      disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                      choices={[
                        {
                          value: 'keep',
                          title: owner.hasSavedToken(relay())
                            ? tr('Keep saved token')
                            : tr('No token'),
                        },
                        { value: 'replace', title: tr('Set new token') },
                        ...(owner.hasSavedToken(relay())
                          ? [{ value: 'clear', title: tr('Remove token') }]
                          : []),
                      ]}
                      change={(auth) =>
                        owner.editRelay(relay().id, {
                          auth: auth as 'keep' | 'clear' | 'replace',
                          token: auth === 'replace' ? relay().token : '',
                        })
                      }
                    />
                    <If when={relay().auth === 'replace'}>
                      <SettingsInput
                        label={tr('New Bearer token')}
                        placeholder={tr('Optional Bearer token')}
                        masked
                        value={relay().token}
                        disabled={disabled() || owner.builtinStatus()?.state === 'running'}
                        change={(token) => owner.editRelay(relay().id, { token })}
                      />
                    </If>
                  </View>
                )}
              </Each>
            </If>
            <If when={mode() === 'off'}>
              <Pairing owner={owner} />
            </If>

            <SettingsAnchor id="paired-devices">
              <SettingsRow
                label={tr('Legacy paired devices')}
                description={owner.devices().length === 0 ? tr('No paired devices') : undefined}
              />
              <Each of={owner.devices()} key={(device) => device.peerId}>
                {(device) => (
                  <SettingsRow
                    label={device().label || shortPeerId(device().peerId)}
                    description={[
                      shortPeerId(device().peerId),
                      tr('Paired {time}', {
                        time: messageDateTime(Date.parse(device().createdAt)),
                      }),
                      device().lastActiveAt
                        ? tr('Last active {time}', {
                            time: messageDateTime(Date.parse(device().lastActiveAt!)),
                          })
                        : tr('Never connected'),
                    ].join(' · ')}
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
            </SettingsAnchor>

            <SettingsRow
              label={tr('Connect computer manually (WebSocket)')}
              description={tr(
                'Direct wss:// connection using a provisioned Root ID and Bearer token.',
              )}
            />
            <SettingsInput
              label={tr('Root ID')}
              placeholder={tr('64 hex characters')}
              value={owner.manualRootId()}
              disabled={owner.manualBusy()}
              change={owner.setManualRootId}
            />
            <SettingsInput
              label={tr('Endpoint URL')}
              placeholder="wss://host.example.com/ws"
              value={owner.manualEndpoint()}
              disabled={owner.manualBusy()}
              change={owner.setManualEndpoint}
            />
            <SettingsInput
              label={tr('Bearer token')}
              masked
              placeholder={tr('Bearer token')}
              value={owner.manualBearer()}
              disabled={owner.manualBusy()}
              change={owner.setManualBearer}
            />
            <SettingsInput
              label={tr('Name (optional)')}
              placeholder="Linux Workstation"
              value={owner.manualName()}
              disabled={owner.manualBusy()}
              change={owner.setManualName}
            />
            <If when={owner.manualError()}>
              <SettingsRow label={tr('Error')} description={owner.manualError()} tone="danger" />
            </If>
            <If when={owner.manualNotice()}>
              <SettingsRow label={tr('Status')} description={owner.manualNotice()} />
            </If>
            <SettingsRow
              label=""
              trailing={
                <SettingsButton
                  label={owner.manualBusy() ? tr('Connecting…') : tr('Connect computer')}
                  disabled={
                    owner.manualBusy() ||
                    !owner.manualRootId().trim() ||
                    !owner.manualEndpoint().trim() ||
                    !owner.manualBearer().trim()
                  }
                  onPress={() => void owner.connectManualComputer()}
                />
              }
            />
          </If>
        </SettingsSection>
      </SettingsBody>
    </If>
  );
}

function BuiltinServerSection({ owner }: Props) {
  const showAdvanced = signal(false);
  const revealedAdminToken = signal<string | null>(null);
  const adminTokenShown = () => {
    const token = live()?.adminToken;
    return Boolean(token) && revealedAdminToken() === token;
  };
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
  const invite = () => owner.builtinInvite();
  const qrModules = () => invite()?.qr;
  const qrModuleSize = () =>
    Math.max(2, Math.min(5, Math.floor(260 / ((qrModules()?.length ?? 0) + 8))));

  return (
    <If when={live() && form()}>
      <SettingsAnchor id="maka-server">
        <SettingsSection
          title={tr('Built-in Maka Server')}
          note={
            blockedNote() ??
            tr(
              'Run a Maka Server inside this Desktop app so your other computers, browsers, and phones connect directly without a CLI. It stops and updates together with Maka Desktop.',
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
            <SettingsSegmented
              label={tr('Network access')}
              value={form()!.bindMode === 'custom' ? 'custom' : form()!.bindMode}
              disabled={disabled()}
              choices={[
                { value: 'localOnly', title: tr('This computer only') },
                { value: 'network', title: tr('Local network & VPN') },
                ...(form()!.bindMode === 'custom'
                  ? [{ value: 'custom', title: tr('Custom IP') }]
                  : []),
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
                placeholder="100.64.0.10"
                value={form()!.bindIp}
                disabled={disabled()}
                change={(bindIp) => owner.editBuiltin({ bindIp })}
              />
            </If>
            <If when={form()!.bindMode !== 'localOnly'}>
              <If
                when={live()!.state === 'running' && (live()!.reachableAddresses?.length ?? 0) > 0}
              >
                <SettingsRow
                  label={tr('Reachable addresses')}
                  detail={
                    <View
                      style={{
                        flexDirection: 'row',
                        flexWrap: 'wrap',
                        gap: 6,
                        marginTop: 2,
                      }}
                    >
                      <Each of={live()!.reachableAddresses ?? []} key={(a) => a.url}>
                        {(addr) => (
                          <Text
                            style={{
                              ...captionTextStyle,
                              color: C.secondary,
                              backgroundColor: C.cardRaised,
                              borderRadius: radius(6),
                              paddingHorizontal: 8,
                              paddingVertical: 2,
                              userSelect: 'text',
                            }}
                          >
                            {`${addr().kind === 'lan' ? tr('LAN') : addr().kind === 'vpn' ? tr('VPN') : addr().kind === 'public' ? tr('Public') : tr('Custom')} · ${addr().host}`}
                          </Text>
                        )}
                      </Each>
                    </View>
                  }
                />
              </If>
              <SettingsInput
                label={tr('Additional addresses (optional)')}
                description={tr(
                  'Extra VPN IPs or domains bundled into invitations and certificates.',
                )}
                placeholder="100.64.0.10, maka.example.com"
                value={form()!.extraHosts}
                disabled={disabled()}
                change={(extraHosts) => owner.setBuiltinExtraHosts(extraHosts)}
              />
            </If>

            <If when={live()!.state === 'running'}>
              <SettingsRow
                label={tr('Add computers & devices')}
                description={tr(
                  'Issue a one-time invitation directly here without leaving Desktop.',
                )}
                trailing={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <SettingsButton
                      label={tr('Add computer')}
                      disabled={owner.builtinInviteBusy()}
                      onPress={() => void owner.createBuiltinInvite('host')}
                    />
                    <SettingsButton
                      label={tr('Add phone or browser')}
                      tone="quiet"
                      disabled={owner.builtinInviteBusy()}
                      onPress={() => void owner.createBuiltinInvite('device')}
                    />
                  </View>
                }
              />
              <SettingsSwitch
                label={tr('Allow invited device to manage members')}
                checked={owner.builtinInviteControl()}
                disabled={owner.builtinInviteBusy()}
                onPress={() => owner.setBuiltinInviteControl(!owner.builtinInviteControl())}
              />
              <If when={owner.builtinInviteError()}>
                <SettingsRow
                  label={tr('Error')}
                  description={owner.builtinInviteError()}
                  tone="danger"
                />
              </If>
              <If when={invite()}>
                <SettingsRow
                  label={
                    invite()!.role === 'host'
                      ? tr('Computer invitation (1 hour, single use)')
                      : tr('Device invitation (1 hour, single use)')
                  }
                  description={
                    invite()!.role === 'host'
                      ? tr(
                          'Paste this link into Maka Desktop on another computer, or run the CLI command on a headless server.',
                        )
                      : tr(
                          'Scan this QR code in Maka on iPhone, or copy the link for another device.',
                        )
                  }
                  trailing={
                    <SettingsButton
                      label={tr('Close')}
                      tone="quiet"
                      onPress={owner.dismissBuiltinInvite}
                    />
                  }
                />
                <If when={invite()!.role !== 'host' && qrModules()}>
                  <View style={{ alignItems: 'center', paddingVertical: 8 }}>
                    <Canvas
                      accessibilityElementsHidden
                      style={{
                        width: (qrModules()!.length + 8) * qrModuleSize(),
                        height: (qrModules()!.length + 8) * qrModuleSize(),
                      }}
                      draw={(ctx) => {
                        const grid = qrModules();
                        if (!grid) return;
                        const size = qrModuleSize();
                        const total = (grid.length + 8) * size;
                        ctx.fillStyle = '#ffffff';
                        ctx.fillRect(0, 0, total, total);
                        ctx.fillStyle = '#111111';
                        for (let y = 0; y < grid.length; y++) {
                          for (let x = 0; x < grid.length; x++) {
                            if (grid[y]![x]) {
                              ctx.fillRect((x + 4) * size, (y + 4) * size, size, size);
                            }
                          }
                        }
                      }}
                    />
                  </View>
                </If>
                <If when={invite()!.role !== 'host' && invite()!.localWebUrl}>
                  <SettingsRow
                    label={tr('This computer’s browser')}
                    description={tr(
                      'Opens the local loopback Web Console bound directly to this server.',
                    )}
                    trailing={
                      <SettingsButton
                        label={tr('Open in this browser')}
                        onPress={owner.openBuiltinInviteInBrowser}
                      />
                    }
                  />
                </If>
                <SettingsRow
                  label={tr('Invitation link')}
                  detail={
                    <Text
                      style={{
                        ...peerIdStyle,
                        color: C.muted,
                        numberOfLines: 2,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {invite()!.inviteUri}
                    </Text>
                  }
                  trailing={
                    <SettingsButton
                      label={owner.copied() === 'builtinInviteUri' ? tr('Copied') : tr('Copy')}
                      onPress={() => void owner.copy('builtinInviteUri', invite()!.inviteUri)}
                    />
                  }
                />
                <If when={invite()!.cliCommand}>
                  <SettingsRow
                    label={tr('Headless CLI command')}
                    detail={
                      <Text
                        style={{
                          ...peerIdStyle,
                          color: C.muted,
                          numberOfLines: 2,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {invite()!.cliCommand!}
                      </Text>
                    }
                    trailing={
                      <SettingsButton
                        label={owner.copied() === 'builtinInviteCli' ? tr('Copied') : tr('Copy')}
                        onPress={() => void owner.copy('builtinInviteCli', invite()!.cliCommand!)}
                      />
                    }
                  />
                </If>
              </If>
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
                detail={
                  <Text style={{ ...peerIdStyle, color: C.muted }}>{live()!.serverUrl!}</Text>
                }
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
                detail={
                  <Text
                    style={{
                      ...peerIdStyle,
                      color: C.muted,
                      numberOfLines: 2,
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {adminTokenShown() ? live()!.adminToken! : '••••••••••••••••'}
                  </Text>
                }
                trailing={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <SettingsButton
                      label={adminTokenShown() ? tr('Hide') : tr('Show')}
                      tone="quiet"
                      onPress={() =>
                        revealedAdminToken.set(adminTokenShown() ? null : live()!.adminToken!)
                      }
                    />
                    <SettingsButton
                      label={owner.copied() === 'adminToken' ? tr('Copied') : tr('Copy')}
                      onPress={() => void owner.copy('adminToken', live()!.adminToken!)}
                    />
                  </View>
                }
              />
            </If>

            <SettingsRow
              label={tr('Advanced server options')}
              description={tr(
                'Custom bind IP, ports, TLS certificates, QUIC, relay token, webhooks, and data directory.',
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
              <SettingsSelect
                label={tr('Bind mode')}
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
              <If when={form()!.bindMode !== 'localOnly'}>
                <SettingsSelect
                  label={tr('TLS & transport')}
                  value={form()!.tlsMode}
                  disabled={disabled()}
                  choices={[
                    { value: 'auto', title: tr('Auto self-signed HTTPS') },
                    { value: 'custom', title: tr('Custom TLS certificate (PEM)') },
                    { value: 'http', title: tr('Plain HTTP (no HTTPS)') },
                  ]}
                  change={(value) => owner.setBuiltinTlsMode(value as 'auto' | 'custom' | 'http')}
                />
                <If when={usesHttps() && form()!.tlsMode === 'custom'}>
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
                change={(apiPort) => owner.setBuiltinApiPort(apiPort)}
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
                change={(relayPort) => owner.setBuiltinRelayPort(relayPort)}
              />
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
              <If when={usesHttps()}>
                <SettingsInput
                  label={tr('QUIC UDP port')}
                  description={tr('Optional UDP port for QUIC address discovery.')}
                  placeholder="7840"
                  value={form()!.quicPort}
                  disabled={disabled()}
                  error={
                    form()!.quicPort.trim() && !validPort(form()!.quicPort)
                      ? tr('Enter a QUIC UDP port from 1 to 65535.')
                      : undefined
                  }
                  change={(quicPort) => owner.editBuiltin({ quicPort })}
                />

                <SettingsSelect
                  label={tr('Relay auth token')}
                  description={tr('Optional Bearer token required by HTTPS relay clients.')}
                  value={owner.builtinRelayAuth()}
                  disabled={disabled()}
                  choices={[
                    {
                      value: 'keep',
                      title: owner.builtinHasSavedRelayToken()
                        ? tr('Keep saved token')
                        : tr('No token'),
                    },
                    { value: 'replace', title: tr('Set new token') },
                    ...(owner.builtinHasSavedRelayToken()
                      ? [{ value: 'clear', title: tr('Remove token') }]
                      : []),
                  ]}
                  change={(value) => {
                    const action = value as 'keep' | 'replace' | 'clear';
                    owner.editBuiltin({
                      relayAuthAction: action,
                      relayAuthToken: action === 'replace' ? form()!.relayAuthToken : '',
                    });
                  }}
                />
                <If when={form()!.relayAuthAction === 'replace'}>
                  <SettingsInput
                    label={tr('New Bearer token')}
                    placeholder={tr('Optional Bearer token')}
                    masked
                    value={form()!.relayAuthToken}
                    disabled={disabled()}
                    change={(relayAuthToken) => owner.editBuiltin({ relayAuthToken })}
                  />
                </If>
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
            </If>
          </If>
          <If when={owner.builtinError() || live()!.error}>
            <SettingsRow
              label={tr('Error')}
              description={owner.builtinError() || live()!.error || undefined}
              tone="danger"
            />
          </If>
        </SettingsSection>
      </SettingsAnchor>
    </If>
  );
}

function normalizeOrigin(url: string): string {
  return url.trim().replace(/\/+$/, '');
}

function JoinServerSection({ owner }: Props) {
  const showJoinAdvanced = signal(false);
  const ext = () => owner.externalServer();
  const externalClientUrl = () => owner.fleetServer()?.serverUrl ?? null;
  const invalidMembership = () => owner.builtinStatus()?.blockedReason === 'invalidMembership';
  const joinedExternal = () => Boolean(ext() || externalClientUrl() || invalidMembership());
  const hostOnly = () => Boolean(ext() && !externalClientUrl());
  const sameServer = () =>
    Boolean(
      ext() &&
        externalClientUrl() &&
        normalizeOrigin(ext()!.serverUrl) === normalizeOrigin(externalClientUrl()!),
    );
  const serverUrl = () => ext()?.serverUrl ?? externalClientUrl() ?? '';

  const roleBadge = () => {
    if (ext() && externalClientUrl()) {
      return sameServer() ? tr('Host + Client') : tr('Host + Client (different servers)');
    }
    if (ext()) return tr('Host only');
    return tr('Client only');
  };
  const roleDescription = () => {
    if (ext() && externalClientUrl()) {
      return sameServer()
        ? tr('This computer is enrolled as a Host and connected as a Desktop client.')
        : tr(
            'This Host is enrolled on {hostServer}, while this Desktop client is connected to {clientServer}.',
            { hostServer: ext()!.serverUrl, clientServer: externalClientUrl()! },
          );
    }
    if (ext()) {
      return tr(
        'This computer is enrolled as a Host, but this Desktop app is not attached as a client yet. Paste a device invitation link below to connect.',
      );
    }
    return tr('Connected as a Desktop client only (this computer is not exposed as a Host).');
  };

  return (
    <SettingsSection
      title={tr('Join Maka Server')}
      note={tr(
        'Paste a single invitation link to enroll this computer and immediately access all other computers on that server.',
      )}
    >
      <If when={joinedExternal()}>
        <SettingsRow
          label={tr('Server URL')}
          detail={
            <Text style={{ ...peerIdStyle, color: C.muted }}>
              {serverUrl() || tr('Invalid server membership')}
            </Text>
          }
          trailing={
            <SettingsButton
              label={tr('Leave Server')}
              tone="danger"
              disabled={owner.joinBusy()}
              onPress={owner.requestLeaveServer}
            />
          }
        />
        <If when={ext() || externalClientUrl()}>
          <SettingsRow
            label={tr('Role on this server')}
            description={roleDescription()}
            trailing={
              <Text
                style={{
                  ...captionTextStyle,
                  color: hostOnly() ? C.warning : C.success,
                  fontWeight: fontWeights.medium,
                }}
              >
                {roleBadge()}
              </Text>
            }
          />
        </If>
        <If when={ext()}>
          <SettingsRow
            label={tr('Server sync')}
            description={[
              ext()!.mirrorEnabled ? tr('Offline mirror on') : tr('Offline mirror off'),
              ext()!.configSyncEnabled ? tr('Shared config on') : tr('Shared config off'),
            ].join(' · ')}
          />
        </If>
      </If>

      <If when={!joinedExternal() || hostOnly()}>
        <SettingsInput
          label={hostOnly() ? tr('Attach Desktop client (invitation link)') : tr('Invitation link')}
          placeholder="maka://server/v1?url=…"
          value={owner.joinInviteLink()}
          disabled={owner.joinBusy()}
          change={owner.setJoinInviteLink}
        />
        <If when={!hostOnly()}>
          <SettingsSwitch
            label={tr('Expose this computer as a Host')}
            description={tr(
              'Enroll this computer so your other devices can reach it, and connect this Desktop app in one step.',
            )}
            checked={owner.joinExposeAsHost()}
            disabled={owner.joinBusy()}
            onPress={() => owner.setJoinExposeAsHost(!owner.joinExposeAsHost())}
          />
        </If>
        <SettingsInput
          label={tr('Computer name (optional)')}
          placeholder={owner.status()?.localComputerName}
          value={owner.joinDisplayName()}
          disabled={owner.joinBusy()}
          change={owner.setJoinDisplayName}
        />
        <SettingsRow
          label={tr('Join options')}
          trailing={
            <SettingsButton
              label={showJoinAdvanced() ? tr('Hide') : tr('Show')}
              tone="quiet"
              onPress={() => showJoinAdvanced.set(!showJoinAdvanced())}
            />
          }
        />
        <If when={showJoinAdvanced()}>
          <If when={!hostOnly() && owner.joinExposeAsHost()}>
            <SettingsSwitch
              label={tr('Mirror local conversations')}
              checked={!owner.joinNoMirror()}
              disabled={owner.joinBusy()}
              onPress={() => owner.setJoinNoMirror(!owner.joinNoMirror())}
            />
            <SettingsSwitch
              label={tr('Adopt shared server configuration')}
              checked={!owner.joinNoConfigSync()}
              disabled={owner.joinBusy()}
              onPress={() => owner.setJoinNoConfigSync(!owner.joinNoConfigSync())}
            />
          </If>
          <SettingsSwitch
            label={tr('Allow plain HTTP (VPN / Tailscale only)')}
            checked={owner.joinAllowInsecureHttp()}
            disabled={owner.joinBusy()}
            onPress={() => owner.setJoinAllowInsecureHttp(!owner.joinAllowInsecureHttp())}
          />
        </If>
        <SettingsRow
          label=""
          trailing={
            <SettingsButton
              label={
                owner.joinBusy()
                  ? tr('Joining…')
                  : hostOnly()
                    ? tr('Connect Desktop client')
                    : tr('Join Maka Server')
              }
              disabled={owner.joinBusy() || !owner.joinInviteLink().trim()}
              onPress={() => void owner.joinServer()}
            />
          }
        />
      </If>

      <If when={owner.joinError()}>
        <SettingsRow label={tr('Error')} description={owner.joinError()} tone="danger" />
      </If>
      <If when={owner.joinNotice()}>
        <SettingsRow label={tr('Notice')} description={owner.joinNotice()} />
      </If>
    </SettingsSection>
  );
}

function ExternalServerUpdates({ owner }: Props) {
  const connection = signal<string | null>(null);
  effect(() => {
    const directory = owner.directoryFor('external');
    if (directory) connection.set(directory.instanceId);
  });
  return (
    <Each of={connection() ? [connection()!] : []} key={(id) => id}>
      {(id) => (
        <ServerUpdates
          send={(request) => owner.serverUpdate(id(), request)}
          classify={(cause) => {
            const message = cause instanceof Error ? cause.message : cause;
            if (message === 'This Server version does not support remote updates.')
              return 'unsupported';
            return message === 'Maka Server HTTP request failed' ||
              message === 'Maka Server temporarily unavailable'
              ? 'disconnected'
              : 'failed';
          }}
        />
      )}
    </Each>
  );
}

function ServerMembersSection({ owner, scope }: Props & { scope: ServerScope }) {
  const dir = () => owner.directoryFor(scope);
  const dirError = () => owner.directoryErrorFor(scope);
  const canRevoke = () => owner.canRevokeServerMembers(scope);
  const selfHostPeerId = () => owner.status()?.peerId ?? '';
  const selfPeerId = () => owner.fleetServer()?.devicePeerId ?? '';
  const hostNameFor = (rootId: string) => {
    const match = dir()?.hosts.find((h) => h.rootId === rootId);
    if (!match) return null;
    return match.displayName.trim() || shortPeerId(match.rootId);
  };

  return (
    <>
      <If when={dirError()}>
        <SettingsSection title={tr('Computers & devices on this server')}>
          <SettingsRow
            label={tr('Error')}
            description={dirError()!}
            tone="danger"
            trailing={
              <SettingsButton
                label={tr('Retry')}
                disabled={owner.anyBusy()}
                onPress={owner.refresh}
              />
            }
          />
        </SettingsSection>
      </If>
      <If when={dir()}>
        <SettingsSection title={tr('Host computers')}>
          <If when={dir()!.hosts.length === 0}>
            <SettingsRow label={tr('No computers enrolled yet.')} tone="muted" />
          </If>
          <Each of={dir()!.hosts} key={(item) => item.rootId}>
            {(item) => {
              const isSelfHost = () =>
                Boolean(selfHostPeerId()) && item().peerId === selfHostPeerId();
              const warning = () => {
                if (!item().online) return;
                if (!item().version) return tr('Unknown version. Update this Host manually.');
                if (item().contractMismatch)
                  return tr('Agent API differs. Check for updates on both devices.');
              };
              return (
                <SettingsRow
                  label={item().displayName}
                  description={[
                    item().online ? tr('Online') : tr('Offline'),
                    item().online && item().version
                      ? tr('Version {version}', { version: item().version! })
                      : null,
                    isSelfHost() ? tr('This computer') : shortPeerId(item().rootId),
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                  detail={
                    <If when={warning()}>
                      {(message) => (
                        <Text style={{ ...captionTextStyle, color: C.warning }}>{message()}</Text>
                      )}
                    </If>
                  }
                  trailing={
                    <>
                      <If when={!isSelfHost() && item().online && item().updateSupported}>
                        <SettingsButton
                          label={tr('Updates')}
                          accessibilityLabel={tr('Update {name}', { name: item().displayName })}
                          onPress={() =>
                            owner.updateSelection.set({
                              scope,
                              instanceId: dir()!.instanceId,
                              computer: item(),
                            })
                          }
                        />
                      </If>
                      <If when={canRevoke()}>
                        <SettingsButton
                          label={tr('Revoke')}
                          tone="danger"
                          disabled={owner.serverRevokeBusy()}
                          onPress={() =>
                            owner.requestServerRevoke({
                              kind: 'host',
                              scope,
                              instanceId: dir()!.instanceId,
                              rootId: item().rootId,
                              displayName: item().displayName,
                            })
                          }
                        />
                      </If>
                    </>
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
        <SettingsSection title={tr('Client devices')}>
          <If when={dir()!.devices.length === 0}>
            <SettingsRow label={tr('No devices enrolled.')} tone="muted" />
          </If>
          <Each of={dir()!.devices} key={(item) => item.peerId}>
            {(item) => {
              const isSelf = () => Boolean(selfPeerId()) && item().peerId === selfPeerId();
              const linkedHost = () => {
                const rootId = item().hostRootId;
                return rootId ? hostNameFor(rootId) : null;
              };
              return (
                <SettingsRow
                  label={item().displayName}
                  description={[
                    item().role === 'control' ? tr('Control') : tr('Device'),
                    isSelf() ? tr('This computer') : shortPeerId(item().peerId),
                    linkedHost() ? tr('Linked to Host: {name}', { name: linkedHost()! }) : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                  trailing={
                    <If when={canRevoke() && !isSelf()}>
                      <SettingsButton
                        label={tr('Revoke')}
                        tone="danger"
                        disabled={owner.serverRevokeBusy()}
                        onPress={() =>
                          owner.requestServerRevoke({
                            kind: 'device',
                            scope,
                            instanceId: dir()!.instanceId,
                            peerId: item().peerId,
                            displayName: item().displayName,
                          })
                        }
                      />
                    </If>
                  }
                />
              );
            }}
          </Each>
        </SettingsSection>
      </If>
    </>
  );
}

function Pairing({ owner }: Props) {
  const code = () => owner.activeInvite()?.qr;
  const active = owner.activeInvite;
  const moduleSize = () => Math.max(2, Math.min(5, Math.floor(320 / ((code()?.length ?? 0) + 8))));
  const remaining = () => {
    const seconds = owner.secondsLeft();
    return seconds >= 60
      ? tr('{minutes}m {seconds}s remaining', {
          minutes: String(Math.floor(seconds / 60)),
          seconds: String(seconds % 60),
        })
      : tr('{seconds}s remaining', { seconds: String(seconds) });
  };
  return (
    <SettingsAnchor id="pair-new-device">
      <SettingsRow
        label={
          owner.pairing().kind === 'expired' ? tr('Pairing link expired') : tr('Pair new device')
        }
        description={
          !owner.canPair() ? tr('Connect to a relay before pairing a device.') : undefined
        }
        trailing={
          <SettingsButton
            label={owner.pairing().kind !== 'idle' ? tr('Regenerate') : tr('Pair device')}
            disabled={!owner.canPair() || owner.busy()}
            onPress={owner.pair}
          />
        }
      />
      <If when={active()}>
        <SettingsRow
          label={tr('Pairing link')}
          description={remaining()}
          trailing={
            <SettingsButton
              label={owner.copied() === 'invite' ? tr('Copied') : tr('Copy pairing link')}
              onPress={() => void owner.copy('invite', owner.activeInvite()!.uri)}
            />
          }
        />
        <If when={code()}>
          <View style={{ alignItems: 'center', paddingVertical: 8 }}>
            <Canvas
              accessibilityElementsHidden
              style={{
                width: (code()!.length + 8) * moduleSize(),
                height: (code()!.length + 8) * moduleSize(),
              }}
              draw={(ctx) => {
                const grid = code();
                if (!grid) return;
                const size = moduleSize();
                const total = (grid.length + 8) * size;
                ctx.fillStyle = '#ffffff';
                ctx.fillRect(0, 0, total, total);
                ctx.fillStyle = '#111111';
                for (let y = 0; y < grid.length; y++) {
                  for (let x = 0; x < grid.length; x++) {
                    if (grid[y]![x]) {
                      ctx.fillRect((x + 4) * size, (y + 4) * size, size, size);
                    }
                  }
                }
              }}
            />
          </View>
        </If>
      </If>
      <If when={owner.sas()}>
        <SettingsRow
          label={tr('Verification code')}
          description={tr('Confirm this code matches on the new device.')}
          trailing={
            <Text
              style={{ fontSize: fontSizes.body, fontWeight: fontWeights.medium, color: C.text }}
            >
              {owner.sas()!.sas}
            </Text>
          }
        />
      </If>
    </SettingsAnchor>
  );
}
