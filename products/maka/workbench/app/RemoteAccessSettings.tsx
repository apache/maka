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
import { PairingCode } from './PairingCode';
import { Text, View, cleanup, effect, platform, signal, type JSX, type InputRef } from 'nsh';
import { useHost } from './host';
import { canPickHostFile, canPickHostFolder, pickHostFile, pickHostFolder } from './hostPathPicker';
import { settingsValue } from './settingsOperations';
import { errorText, renderText } from './text';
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
import {
  builtinDraftUsesHttps,
  isPlainHttpUrl,
  type RemoteAccessSettingsOwner,
  type ServerScope,
} from './remoteAccessSettingsState';
import {
  C,
  captionTextStyle,
  fontWeights,
  fontSizes,
  DisclosureChevron,
  animateDisclosure,
} from './ui';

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
    <>
      <If when={error()}>{(msg) => <SettingsProblem message={msg()} />}</If>
      <SettingsSwitch
        label={tr('Share models with peer computers')}
        checked={Boolean(policy().enabled)}
        disabled={loading() || saving()}
        onPress={() => void update({ enabled: !policy().enabled })}
      />
      <SettingsSwitch
        label={tr('Share external agents')}
        checked={Boolean(policy().shareExternalAgents)}
        disabled={loading() || saving()}
        onPress={() => void update({ shareExternalAgents: !policy().shareExternalAgents })}
      />
      <SettingsSwitch
        label={tr('Share with co-located local peers (WSL)')}
        checked={Boolean(policy().allowCoLocated)}
        disabled={loading() || saving()}
        onPress={() => void update({ allowCoLocated: !policy().allowCoLocated })}
      />
    </>
  );
}

type Props = { owner: RemoteAccessSettingsOwner };
const shortPeerId = (id: string) => (id.length > 12 ? id.slice(0, 8) + '…' + id.slice(-4) : id);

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
          title={
            owner.confirmingLeave() === 'host'
              ? tr('Stop sharing this computer?')
              : tr('Disconnect from this server?')
          }
          body={
            owner.confirmingLeave() === 'host'
              ? tr('Other devices will lose access to this computer.')
              : tr('You will stop browsing computers on this server.')
          }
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

function Expand(props: { label: string; children: () => JSX.Element }) {
  const open = signal(false);
  return (
    <>
      <SettingsRow
        label={props.label}
        trailing={<DisclosureChevron open={open()} />}
        onPress={() => {
          animateDisclosure();
          open.set(!open());
        }}
      />
      <If when={open()}>{() => props.children()}</If>
    </>
  );
}

function RemoteAccessForm({ owner }: Props) {
  let relay: InputRef | undefined;
  return (
    <SettingsBody>
      <If when={owner.loadError()}>
        <SettingsProblem message={owner.loadError()} retry={owner.refresh} />
      </If>
      <If
        when={owner.status()}
        else={
          <If when={!owner.loadError()}>
            <SettingsSkeleton padded={false} rows={3} />
          </If>
        }
      >
        <SettingsAnchor id="remote-access">
          <SettingsSection title={tr('My devices')}>
            <SettingsAnchor id="paired-devices">
              <If when={owner.deviceError()}>
                <SettingsProblem message={owner.deviceError()} retry={owner.refresh} />
              </If>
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
            <Pairing
              owner={owner}
              configure={() => {
                relay?.reveal({ vertical: 'nearest' });
                relay?.focus();
              }}
            />
          </SettingsSection>
        </SettingsAnchor>
        <If when={owner.actionError() && !owner.confirming()}>
          <SettingsProblem message={owner.actionError()} />
        </If>
        <SettingsAnchor id="maka-server">
          <Computers owner={owner} />
        </SettingsAnchor>
        <SettingsAnchor id="relays" includes={['configuration']}>
          <PublicRelay
            owner={owner}
            address={(node) => {
              relay = node;
            }}
          />
        </SettingsAnchor>
      </If>
    </SettingsBody>
  );
}

function PublicRelay({ owner, address }: Props & { address(node: InputRef): void }) {
  const host = useHost();
  const live = () => owner.status()!;
  const advanced = signal(false);
  const draft = () => owner.draft()!;
  const disabled = () => owner.relayBusy() || live().cliOverrides.relays || !!owner.loadError();
  const picking = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const pickCaCertificate = (relayId: number) => {
    const start = owner.draft();
    if (!alive || !start || disabled() || picking()) return;
    if (!start.relays.some((relay) => relay.id === relayId)) return;
    picking.set(true);
    void pickHostFile(host, [{ name: 'DER', extensions: ['der', 'cer', 'crt'] }])
      .then(
        (path) => {
          if (!alive || !path || disabled() || owner.draft() !== start) return;
          if (!start.relays.some((relay) => relay.id === relayId)) return;
          owner.editRelay(relayId, { caDerPath: path });
        },
        (reason) => {
          if (alive && !disabled() && owner.draft() === start) {
            owner.relayError.set(
              renderText(errorText(reason, 'Could not read or update settings.')),
            );
          }
        },
      )
      .finally(() => {
        if (alive) picking.set(false);
      });
  };
  return (
    <SettingsSection title={tr('Public relay')}>
      <SettingsAnchor id="connection-status" includes={['connected-relays']}>
        <If when={!live().paths.length}>
          <SettingsRow label={tr('No relay connected')} tone="muted" />
        </If>
        <Each of={live().paths} key={(path) => path.source}>
          {(path) => (
            <SettingsRow
              label={
                path().source === 'manualPublic'
                  ? tr('Public relay')
                  : path().source === 'serverDefault'
                    ? tr('Server relay')
                    : tr('Local network only')
              }
              description={
                path().error ||
                path()
                  .registeredRelays.map((r) => r.url)
                  .join(' · ')
              }
              trailing={
                <Text
                  style={{
                    ...captionTextStyle,
                    color:
                      path().status === 'error'
                        ? C.danger
                        : live().roomPaths.includes(path().source)
                          ? C.success
                          : C.secondary,
                  }}
                >
                  {path().status === 'error'
                    ? tr('Error')
                    : path().status === 'starting'
                      ? tr('Connecting…')
                      : path().status === 'connected'
                        ? tr('Connected')
                        : tr('Off')}
                </Text>
              }
            />
          )}
        </Each>
        <If when={live().serverDevices?.error}>
          <SettingsRow
            label={tr('Directory sync failed')}
            tone="danger"
            description={live().serverDevices?.error ?? undefined}
          />
        </If>
        <If when={live().cliOverrides.relays || live().cliOverrides.relayOnly}>
          <SettingsRow
            label={tr('Relay settings are controlled by Host launch flags.')}
            tone="muted"
          />
        </If>
      </SettingsAnchor>
      <Each of={draft().relays} key={(r) => r.id}>
        {(relay, index) => (
          <If when={!index() || advanced()}>
            <SettingsInput
              label={
                index() === 0
                  ? tr('Relay URL')
                  : tr('Relay {number}', { number: String(index() + 1) })
              }
              description={
                index() === 0
                  ? tr('Works with any standard iroh relay, or your own maka relay.')
                  : undefined
              }
              ref={(node) => {
                if (index() === 0) address(node);
              }}
              placeholder={tr('e.g. {example}', { example: 'https://relay.example.com' })}
              value={relay().url}
              disabled={disabled()}
              error={
                relay().url.trim() && owner.urlError(relay())
                  ? tr('Enter an HTTP or HTTPS relay URL.')
                  : undefined
              }
              action={
                advanced() && draft().relays.length > 1
                  ? {
                      label: tr('Remove'),
                      disabled: disabled(),
                      onPress: () => owner.removeRelay(relay().id),
                    }
                  : undefined
              }
              change={(url) => owner.editRelay(relay().id, { url })}
            />

            <If when={index() === 0}>
              <SettingsAnchor
                id="enable-remote-access"
                includes={['relay-only-disable-direct-p2p', 'host-peer-id']}
                onReveal={() => advanced.set(true)}
              >
                <SettingsRow
                  label={tr('Advanced')}
                  onPress={() => {
                    animateDisclosure();
                    advanced.set(!advanced());
                  }}
                  trailing={<DisclosureChevron open={advanced()} />}
                />
              </SettingsAnchor>
            </If>
            <If when={advanced()}>
              <SettingsInput
                label={tr('QUIC UDP port')}
                placeholder={tr('Disabled (leave blank)')}
                value={relay().quicPort}
                disabled={disabled()}
                error={owner.portError(relay()) ? tr('Enter a port from 1 to 65535.') : undefined}
                change={(quicPort) => owner.editRelay(relay().id, { quicPort })}
              />
              <If when={!isPlainHttpUrl(relay().url)}>
                <SettingsInput
                  label={tr('Certificate SHA-256 (optional)')}
                  placeholder={tr('Optional · 64 hex characters')}
                  value={relay().certSha256}
                  disabled={disabled()}
                  change={(certSha256) => owner.editRelay(relay().id, { certSha256 })}
                />
                <SettingsInput
                  label={tr('CA certificate path (optional)')}
                  placeholder={tr('Default: system CA')}
                  value={relay().caDerPath}
                  disabled={disabled()}
                  action={
                    canPickHostFile(host)
                      ? {
                          label: tr('Choose file…'),
                          disabled: disabled() || picking(),
                          onPress: () => pickCaCertificate(relay().id),
                        }
                      : undefined
                  }
                  change={(caDerPath) => owner.editRelay(relay().id, { caDerPath })}
                />
              </If>
              <SettingsSelect
                label={tr('Bearer token')}
                description={
                  index() === 0
                    ? tr('Optional. Authenticated relays require maka relay.')
                    : undefined
                }
                value={owner.relayAuth(relay())}
                disabled={disabled()}
                choices={[
                  {
                    value: 'keep',
                    title: owner.hasSavedToken(relay()) ? tr('Keep saved token') : tr('No token'),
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
                  masked
                  value={relay().token}
                  disabled={disabled()}
                  change={(token) => owner.editRelay(relay().id, { token })}
                />
              </If>
            </If>
          </If>
        )}
      </Each>
      <If when={advanced()}>
        <SettingsSwitch
          label={tr('Enable public relay')}
          checked={draft().enabled}
          disabled={disabled() || !draft().relays.some((r) => r.url.trim())}
          onPress={() => owner.setEnabled(!draft().enabled)}
        />
        <SettingsSwitch
          label={tr('Relay only (disable direct P2P)')}
          checked={draft().relayOnly}
          disabled={owner.relayBusy() || live().cliOverrides.relayOnly || !!owner.loadError()}
          onPress={() => owner.setRelayOnly(!draft().relayOnly)}
        />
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
        <SettingsRow
          label={tr('Host Peer ID')}
          description={shortPeerId(live().peerId)}
          trailing={<Copy owner={owner} name="peer" value={live().peerId} />}
        />
      </If>
      <If when={owner.relayError()}>
        <SettingsProblem message={owner.relayError()} />
      </If>
      <If when={owner.dirty()}>
        <SettingsRow
          label=""
          trailing={
            <SettingsFormFooter
              section={tr('Public relay')}
              discard={owner.discardRelay}
              saveLabel={tr('Save')}
              save={owner.saveRelay}
              canSave={!owner.relayBusy() && !owner.loadError()}
              busy={owner.relayBusy()}
            />
          }
        />
      </If>
    </SettingsSection>
  );
}

function Copy(props: Props & { name: string; value: string }) {
  return (
    <SettingsButton
      label={props.owner.copied() === props.name ? tr('Copied') : tr('Copy')}
      onPress={() => void props.owner.copy(props.name, props.value)}
    />
  );
}

function Pairing({ owner, configure }: Props & { configure(): void }) {
  const active = owner.activeInvite;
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
          owner.pairing().kind === 'expired' ? tr('Pairing link expired') : tr('Connect new device')
        }
        trailing={
          <If
            when={owner.canPair()}
            else={<SettingsButton label={tr('Configure public relay')} onPress={configure} />}
          >
            <SettingsButton
              label={owner.pairing().kind !== 'idle' ? tr('Regenerate') : tr('Pair device')}
              disabled={owner.busy()}
              onPress={owner.pair}
            />
          </If>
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
        <PairingCode grid={active()?.qr} />
      </If>
      <If when={owner.sas()}>
        <SettingsRow
          label={tr('Verification code')}
          description={tr('Confirm this code matches on the new device.')}
          trailing={
            <Text
              style={{
                fontSize: fontSizes.secondary,
                fontWeight: fontWeights.medium,
                color: C.text,
              }}
            >
              {owner.sas()!.sas}
            </Text>
          }
        />
      </If>
    </SettingsAnchor>
  );
}

function Computers({ owner }: Props) {
  const live = () => owner.status()!;
  const role = () => live().directoryRole;
  const builtin = () => live().builtinStatus;
  const fleet = () => live().fleet?.serverUrl;
  const external = () => live().externalServer;
  const together = () =>
    role() === 'joined' &&
    !!fleet() &&
    external()?.serverUrl.replace(/\/+$/, '') === fleet()?.replace(/\/+$/, '');
  const leave = (target: 'host' | 'fleet') => (
    <SettingsButton
      label={tr('Leave Server')}
      tone="danger"
      disabled={owner.joinBusy()}
      onPress={() => owner.requestLeaveServer(target)}
    />
  );
  return (
    <SettingsSection title={tr('Maka across computers')}>
      <SettingsAnchor id="expose-maka-server">
        <If when={role() === 'none'}>
          <SettingsRow
            label={tr('Create a server on this computer')}
            trailing={
              <SettingsButton
                label={tr('Create')}
                disabled={owner.joinBusy() || owner.builtinBusy() || !!owner.loadError()}
                onPress={() => void owner.saveBuiltin(true)}
              />
            }
          />
        </If>
        <If when={role() === 'builtin'}>
          <SettingsRow
            label={tr('Built-in Maka Server')}
            description={
              builtin().state === 'running'
                ? [
                    tr('Share this computer'),
                    live().fleet?.builtinInstanceId === builtin().instanceId
                      ? tr('Browse other computers')
                      : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')
                : undefined
            }
            trailing={
              <Text
                style={{
                  ...captionTextStyle,
                  color: builtin().state === 'running' ? C.success : C.secondary,
                }}
              >
                {builtin().state === 'running'
                  ? tr('Running')
                  : builtin().state === 'error'
                    ? tr('Error')
                    : tr('Off')}
              </Text>
            }
          />
          <If when={builtin().state === 'running'}>
            <Expand label={tr('Add computers & devices')}>
              {() => <InviteDetails owner={owner} />}
            </Expand>
            <If when={live().fleet}>
              <ServerMembersSection owner={owner} scope="builtin" />
            </If>
          </If>
        </If>
      </SettingsAnchor>
      <If when={role() === 'invalidMembership'}>
        <SettingsRow
          label={tr('Invalid server membership')}
          description={builtin().error ?? undefined}
          tone="danger"
          trailing={leave('host')}
        />
      </If>
      <If when={role() === 'joined'}>
        <SettingsRow
          label={external()!.serverUrl}
          strongLabel
          description={[
            external()!.mirrorEnabled ? tr('Offline mirror on') : tr('Offline mirror off'),
            external()!.configSyncEnabled ? tr('Shared config on') : tr('Shared config off'),
          ].join(' · ')}
        />
        <SettingsRow label={tr('Share this computer')} trailing={leave('host')} />
      </If>
      <If when={live().serverDevices?.devices.length ? live().serverDevices : null}>
        {(roster) => (
          <Expand label={tr('Allow access to this computer')}>
            {() => (
              <Each of={roster().devices} key={(device) => device.peerId}>
                {(device) => (
                  <>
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
                      disabled={owner.serverDeviceAccessBusy() || !!owner.loadError()}
                      onPress={() =>
                        void owner.setServerDeviceAccess(
                          roster().rosterId,
                          device().peerId,
                          'access',
                          !device().allowedOnHost,
                        )
                      }
                    />
                    <If when={device().canSetAdmin}>
                      <View style={{ paddingLeft: 24 }}>
                        <SettingsSwitch
                          label={tr('Admin')}
                          accessibilityLabel={device().name + ' · ' + tr('Admin')}
                          checked={device().hostAdmin}
                          disabled={owner.serverDeviceAccessBusy() || !!owner.loadError()}
                          onPress={() =>
                            void owner.setServerDeviceAccess(
                              roster().rosterId,
                              device().peerId,
                              'admin',
                              !device().hostAdmin,
                            )
                          }
                        />
                      </View>
                    </If>
                  </>
                )}
              </Each>
            )}
          </Expand>
        )}
      </If>
      <If when={fleet()}>
        <If when={!together()}>
          <SettingsRow label={fleet()!} strongLabel />
        </If>
        <SettingsRow label={tr('Browse other computers')} trailing={leave('fleet')} />
        <ServerMembersSection owner={owner} scope="external" />
      </If>
      <If when={role() === 'none' || (!!live().fleet && !fleet() && role() === 'joined')}>
        <Expand label={role() === 'joined' ? tr('Browse other computers') : tr('Join a Server')}>
          {() => <Join owner={owner} />}
        </Expand>
      </If>
      <If when={owner.joinError() && !owner.confirmingLeave()}>
        <SettingsProblem message={owner.joinError()} />
      </If>
      <If when={owner.builtinError() || (role() !== 'invalidMembership' && builtin().error)}>
        <SettingsProblem message={owner.builtinError() || builtin().error!} />
      </If>
      <Expand label={tr('Server details')}>
        {() => (
          <>
            <If when={role() === 'builtin' || role() === 'none'}>
              <BuiltinDetails owner={owner} />
            </If>
            <If when={fleet()}>
              <ExternalServerUpdates owner={owner} />
            </If>
            <If when={live().fleet}>
              <Expand label={tr('Connect computer manually (WebSocket)')}>
                {() => (
                  <>
                    <SettingsInput
                      label={tr('Root ID')}
                      placeholder={tr('64 hex characters')}
                      value={owner.manualRootId()}
                      disabled={owner.manualBusy()}
                      change={owner.setManualRootId}
                    />
                    <SettingsInput
                      label={tr('Endpoint URL')}
                      placeholder={tr('e.g. {example}', { example: 'wss://host.example.com/ws' })}
                      value={owner.manualEndpoint()}
                      disabled={owner.manualBusy()}
                      change={owner.setManualEndpoint}
                    />
                    <SettingsInput
                      label={tr('Bearer token')}
                      masked
                      value={owner.manualBearer()}
                      disabled={owner.manualBusy()}
                      change={owner.setManualBearer}
                    />
                    <SettingsInput
                      label={tr('Name (optional)')}
                      placeholder={tr('Optional · e.g. {example}', {
                        example: 'Linux Workstation',
                      })}
                      value={owner.manualName()}
                      disabled={owner.manualBusy()}
                      change={owner.setManualName}
                    />
                    <If when={owner.manualError()}>
                      <SettingsRow
                        label={tr('Error')}
                        description={owner.manualError()}
                        tone="danger"
                      />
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
                  </>
                )}
              </Expand>
            </If>
          </>
        )}
      </Expand>
      <Expand label={tr('Model & external agent sharing')}>
        {() => <RemoteModelSharingSection />}
      </Expand>
    </SettingsSection>
  );
}

function Join({ owner }: Props) {
  const hostOnly = () => owner.status()?.directoryRole === 'joined';
  const hasFleet = () => !!owner.fleetServer()?.serverUrl;
  return (
    <>
      <SettingsInput
        label={tr('Invitation link or code')}
        placeholder={tr('Paste invitation link or code')}
        value={owner.joinInviteLink()}
        masked
        disabled={owner.joinBusy()}
        change={owner.setJoinInviteLink}
      />
      <If when={owner.usingCode()}>
        <SettingsInput
          label={tr('Server URL')}
          placeholder={tr('e.g. {example}', { example: 'https://maka.example.com:3341' })}
          value={owner.joinUrl()}
          disabled={owner.joinBusy()}
          change={owner.joinUrl.set}
        />
        <SettingsInput
          label={tr('Certificate SHA-256 (optional)')}
          placeholder={tr('Optional · 64 hex characters')}
          value={owner.joinPin()}
          disabled={owner.joinBusy()}
          change={owner.joinPin.set}
        />
      </If>
      <If when={owner.fleetServer() && !hostOnly() && !hasFleet()}>
        <SettingsSwitch
          label={tr('Share this computer')}
          checked={owner.joinExposeAsHost()}
          disabled={owner.joinBusy()}
          onPress={() => owner.setJoinExposeAsHost(!owner.joinExposeAsHost())}
        />
      </If>
      <Expand label={tr('Join options')}>
        {() => (
          <>
            <SettingsInput
              label={tr('Computer name')}
              placeholder={
                owner.status()?.localComputerName
                  ? tr('Default: {name}', { name: owner.status()!.localComputerName })
                  : undefined
              }
              value={owner.joinDisplayName()}
              disabled={owner.joinBusy()}
              change={owner.setJoinDisplayName}
            />
            <If when={owner.joinExposeAsHost()}>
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
          </>
        )}
      </Expand>
      <SettingsRow
        label={
          hostOnly() ? tr('Browse other computers') : hasFleet() ? tr('Share this computer') : ''
        }
        trailing={
          <SettingsButton
            label={owner.joinBusy() ? tr('Joining…') : tr('Join Maka Server')}
            tone="primary"
            disabled={
              owner.joinBusy() ||
              owner.builtinBusy() ||
              !!owner.loadError() ||
              !owner.joinInviteLink().trim() ||
              (owner.usingCode() && !owner.joinUrl().trim())
            }
            onPress={() => void owner.joinServer()}
          />
        }
      />
    </>
  );
}

function InviteDetails({ owner }: Props) {
  const invite = owner.builtinInvite;
  return (
    <>
      <SettingsRow
        label=""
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
        <SettingsRow label={tr('Error')} description={owner.builtinInviteError()} tone="danger" />
      </If>
      <If when={invite()}>
        <SettingsRow
          label={
            invite()!.role === 'host'
              ? tr('Computer invitation (1 hour, single use)')
              : tr('Device invitation (1 hour, single use)')
          }
          trailing={
            <SettingsButton label={tr('Close')} tone="quiet" onPress={owner.dismissBuiltinInvite} />
          }
        />
        <If when={invite()!.role === 'device'}>
          <PairingCode grid={invite()?.qr} />
          <If when={owner.fleetServer() && invite()!.localWebUrl}>
            <SettingsRow
              label={tr('This computer’s browser')}
              trailing={
                <SettingsButton
                  label={tr('Open in this browser')}
                  onPress={owner.openBuiltinInviteInBrowser}
                />
              }
            />
          </If>
        </If>
        <SettingsRow
          label={tr('Invitation link')}
          trailing={<Copy owner={owner} name="invite-link" value={invite()!.inviteUri} />}
        />
        <If when={invite()!.cliCommand}>
          <SettingsRow
            label={tr('Headless CLI command')}
            trailing={<Copy owner={owner} name="invite-command" value={invite()!.cliCommand!} />}
          />
        </If>
      </If>
    </>
  );
}

function BuiltinDetails({ owner }: Props) {
  const host = useHost();
  const live = owner.builtinStatus;
  const form = () => owner.builtinDraft()!;
  const disabled = () => owner.builtinBusy() || owner.joinBusy() || !!owner.loadError();
  const picking = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const usesHttps = () => builtinDraftUsesHttps(form());
  const pickBuiltin = (filters: string[] | null, apply: (path: string) => void) => {
    const start = owner.builtinDraft();
    if (!alive || disabled() || picking() || !start) return;
    picking.set(true);
    const picked = filters
      ? pickHostFile(host, [{ name: 'PEM', extensions: filters }])
      : pickHostFolder(host);
    void picked
      .then(
        (path) => {
          if (!alive || !path || disabled() || owner.builtinDraft() !== start) return;
          apply(path);
        },
        (reason) => {
          if (alive && !disabled() && owner.builtinDraft() === start) {
            owner.builtinError.set(
              renderText(errorText(reason, 'Could not read or update settings.')),
            );
          }
        },
      )
      .finally(() => {
        if (alive) picking.set(false);
      });
  };
  const field = (
    key:
      | 'apiPort'
      | 'relayPort'
      | 'quicPort'
      | 'tlsCertPath'
      | 'tlsKeyPath'
      | 'webOrigins'
      | 'bindIp'
      | 'extraHosts'
      | 'notifyWebhook'
      | 'stateDir',
    label: string,
    placeholder?: string,
    action?: { label: string; disabled?: boolean; onPress(): void },
  ) => (
    <SettingsInput
      label={label}
      placeholder={placeholder}
      value={form()[key]}
      disabled={disabled()}
      action={action}
      change={(value) => owner.editBuiltin({ [key]: value })}
    />
  );
  return (
    <>
      <If when={live()?.state === 'running'}>
        <If when={live()?.serverUrl}>
          <SettingsRow
            label={tr('Server URL')}
            description={live()?.serverUrl ?? undefined}
            trailing={<Copy owner={owner} name="serverUrl" value={live()!.serverUrl!} />}
          />
        </If>
        <If when={live()?.webUrl}>
          <SettingsRow
            label={tr('Web console')}
            description={live()?.webUrl ?? undefined}
            trailing={
              <>
                <SettingsButton label={tr('Open')} onPress={() => owner.openBuiltinWebUrl()} />
                <SettingsButton
                  label={tr('Storage')}
                  onPress={() => owner.openBuiltinWebUrl('storage')}
                />
                <Copy owner={owner} name="web" value={live()!.webUrl!} />
              </>
            }
          />
        </If>
        <If when={live()?.adminToken}>
          <SettingsInput
            label={tr('Admin token')}
            readonly
            masked
            value={live()!.adminToken!}
            change={() => {}}
            action={{
              label: owner.copied() === 'admin' ? tr('Copied') : tr('Copy'),
              onPress: () => void owner.copy('admin', live()!.adminToken!),
            }}
          />
        </If>
        <If when={live()?.certSha256}>
          <SettingsRow
            label={tr('TLS fingerprint')}
            description={shortPeerId(live()!.certSha256!)}
            trailing={<Copy owner={owner} name="pin" value={live()!.certSha256!} />}
          />
        </If>
        <If when={live()?.reachableAddresses?.length}>
          <SettingsRow
            label={tr('Reachable addresses')}
            description={live()
              ?.reachableAddresses?.map((a) => a.host)
              .join(' · ')}
          />
        </If>
      </If>
      <SettingsSelect
        label={tr('Bind mode')}
        value={form().bindMode}
        disabled={disabled()}
        choices={[
          { value: 'localOnly', title: tr('This computer only (127.0.0.1)') },
          { value: 'network', title: tr('Local network / VPN (0.0.0.0)') },
          { value: 'custom', title: tr('Custom IP address') },
        ]}
        change={(value) => owner.setBuiltinBindMode(value as 'localOnly' | 'network' | 'custom')}
      />
      <If when={form().bindMode === 'custom'}>
        {field('bindIp', tr('Bind IP address'), tr('e.g. {example}', { example: '100.64.0.10' }))}
      </If>
      <If when={form().bindMode !== 'localOnly'}>
        {field(
          'extraHosts',
          tr('Additional addresses (optional)'),
          tr('Optional · e.g. {example}', { example: '100.64.0.10, maka.example.com' }),
        )}
        <SettingsSelect
          label={tr('TLS & transport')}
          value={form().tlsMode}
          disabled={disabled()}
          choices={[
            { value: 'auto', title: tr('Auto self-signed HTTPS') },
            { value: 'custom', title: tr('Custom TLS certificate (PEM)') },
            { value: 'http', title: tr('Plain HTTP (no HTTPS)') },
          ]}
          change={(value) => owner.editBuiltin({ tlsMode: value as 'auto' | 'custom' | 'http' })}
        />
        <If when={usesHttps() && form().tlsMode === 'custom'}>
          {field(
            'tlsCertPath',
            tr('TLS certificate path'),
            tr('e.g. {example}', { example: '/path/to/fullchain.pem' }),
            canPickHostFile(host)
              ? {
                  label: tr('Choose file…'),
                  disabled: disabled() || picking(),
                  onPress: () =>
                    pickBuiltin(['pem', 'crt', 'cer'], (path) =>
                      owner.editBuiltin({ tlsCertPath: path }),
                    ),
                }
              : undefined,
          )}
          {field(
            'tlsKeyPath',
            tr('TLS private key path'),
            tr('e.g. {example}', { example: '/path/to/privkey.pem' }),
            canPickHostFile(host)
              ? {
                  label: tr('Choose file…'),
                  disabled: disabled() || picking(),
                  onPress: () =>
                    pickBuiltin(['pem', 'key'], (path) => owner.editBuiltin({ tlsKeyPath: path })),
                }
              : undefined,
          )}
        </If>
      </If>

      {field('apiPort', tr('Web & API port'))}
      {field('relayPort', tr('Relay port'))}
      <SettingsSwitch
        label={tr('Serve Web console')}
        checked={form().webEnabled}
        disabled={disabled()}
        onPress={() => owner.editBuiltin({ webEnabled: !form().webEnabled })}
      />
      <SettingsSwitch
        label={tr('Mirror local conversations')}
        checked={form().mirrorEnabled}
        disabled={disabled()}
        onPress={() => owner.editBuiltin({ mirrorEnabled: !form().mirrorEnabled })}
      />
      <If when={usesHttps()}>
        {field('quicPort', tr('QUIC UDP port'), tr('Disabled (leave blank)'))}

        <SettingsSelect
          label={tr('Relay auth token')}
          value={owner.builtinRelayAuth()}
          disabled={disabled()}
          choices={[
            {
              value: 'keep',
              title: owner.builtinHasSavedRelayToken() ? tr('Keep saved token') : tr('No token'),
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
              relayAuthToken: action === 'replace' ? form().relayAuthToken : '',
            });
          }}
        />
        <If when={form().relayAuthAction === 'replace'}>
          <SettingsInput
            label={tr('New Bearer token')}
            masked
            value={form().relayAuthToken}
            disabled={disabled()}
            change={(relayAuthToken) => owner.editBuiltin({ relayAuthToken })}
          />
        </If>
      </If>
      {field(
        'webOrigins',
        tr('Additional web origins'),
        tr('Optional · e.g. {example}', { example: 'https://maka.example.com' }),
      )}
      {field(
        'notifyWebhook',
        tr('Notification webhook URL'),
        tr('Optional · e.g. {example}', { example: 'https://hooks.example.com/maka' }),
      )}
      {field(
        'stateDir',
        tr('Custom data directory'),
        tr('Default (<root>/maka-server)'),
        canPickHostFolder(host)
          ? {
              label: tr('Choose folder…'),
              disabled: disabled() || picking(),
              onPress: () => pickBuiltin(null, (path) => owner.editBuiltin({ stateDir: path })),
            }
          : undefined,
      )}

      <If when={live()?.config.enabled}>
        <SettingsRow
          label={tr('Built-in Maka Server')}
          trailing={
            <SettingsButton
              label={tr('Stop')}
              tone="danger"
              disabled={disabled() || owner.builtinDirty()}
              onPress={() => void owner.saveBuiltin(false)}
            />
          }
        />
      </If>
      <If when={owner.builtinDirty()}>
        <SettingsRow
          label=""
          trailing={
            <SettingsFormFooter
              section={tr('Built-in Maka Server')}
              discard={owner.discardBuiltin}
              saveLabel={tr('Save')}
              save={() => void owner.saveBuiltin(live()!.config.enabled)}
              canSave={!disabled()}
              busy={owner.builtinBusy()}
            />
          }
        />
      </If>
    </>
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
        <SettingsRow label={tr('Directory sync failed')} description={dirError()} tone="danger" />
      </If>
      <If when={dir()}>
        <Expand label={tr('Computers & devices on this server')}>
          {() => (
            <>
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
                            <Text style={{ ...captionTextStyle, color: C.warning }}>
                              {message()}
                            </Text>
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
                          <If when={canRevoke() && !isSelfHost()}>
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
            </>
          )}
        </Expand>
      </If>
    </>
  );
}
