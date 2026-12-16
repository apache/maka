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

import { cleanup, signal, Text, View } from 'nsh';
import { HostUpdates } from '../../../workbench/app/HostUpdates';
import { tr } from '../../../workbench/app/locale';
import {
  SettingsBody,
  SettingsButton,
  SettingsConfirm,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
} from '../../../workbench/app/SettingsPage';
import { C, captionTextStyle, fontSizes, fontWeights } from '../../../workbench/app/ui';
import type { IssuedInvite, ServerDeviceEntry, ServerHostEntry } from '../lib/api';
import { buildServerInviteLink } from '../lib/crypto';
import { HostOfflineError } from '../lib/webRpc';
import { copyBrowserText } from '../webBridge';
import { webHostRuntime } from '../webHost';

function formatRelativeAgo(timestampMs: number): string {
  const diff = Math.max(0, Date.now() - timestampMs);
  const mins = Math.floor(diff / 60_000);
  if (mins < 1) return tr('Just now');
  if (mins < 60) return tr('{n}m ago', { n: mins });
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return tr('{n}h ago', { n: hrs });
  return tr('{n}d ago', { n: Math.floor(hrs / 24) });
}

type RevokeTarget =
  | { kind: 'host'; rootId: string; name: string }
  | { kind: 'device'; peerId: string; name: string };

export function FleetView(props: { onOpenComputer(rootId: string): void }) {
  const whoami = () => webHostRuntime.whoami();
  const directory = () => webHostRuntime.directory();
  const isAdmin = () => whoami()?.role === 'admin';
  const busy = signal(false);
  const error = signal('');
  const update = signal<
    | { kind: 'idle' | 'checking' }
    | { kind: 'checked'; version: string | null }
    | { kind: 'failed'; error: string }
  >({ kind: 'idle' });
  const checking = () => update().kind === 'checking';
  const checkServerUpdate = async () => {
    const api = webHostRuntime.apiClient();
    if (!api || checking()) return;
    update.set({ kind: 'checking' });
    try {
      const version = await api.checkServerUpdate();
      if (alive && api === webHostRuntime.apiClient()) {
        update.set({ kind: 'checked', version });
      }
    } catch (cause) {
      if (alive && api === webHostRuntime.apiClient()) {
        update.set({ kind: 'failed', error: String(cause) });
      }
    }
  };
  const updateMessage = () => {
    const result = update();
    if (result.kind === 'failed') return `${tr('Update check failed.')} ${result.error}`;
    if (result.kind === 'checked') {
      return result.version
        ? tr('Version {version} is available for manual download.', { version: result.version })
        : tr('Already up to date.');
    }
  };
  const updateTarget = signal<{
    authRevision: number;
    rootId: string;
    peerId: string;
    name: string;
  } | null>(null);

  // Invite creation state
  const inviteFormOpen = signal(false);
  const inviteRole = signal<'host' | 'device' | 'any'>('any');
  const inviteTtl = signal<'3600' | '86400' | '604800'>('86400');
  const inviteMaxUses = signal('1');
  const inviteLabel = signal('');
  const issuedInvite = signal<IssuedInvite | null>(null);
  const copiedInvite = signal(false);

  // Destructive revoke confirmation state
  const pendingRevoke = signal<RevokeTarget | null>(null);
  const revoking = signal(false);
  const revokeError = signal('');

  let alive = true;
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    alive = false;
    if (copyTimer) clearTimeout(copyTimer);
  });

  const refresh = async () => {
    busy.set(true);
    error.set('');
    try {
      await webHostRuntime.refreshDirectory();
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  void refresh();

  const createInvite = async () => {
    const api = webHostRuntime.apiClient();
    if (!api || busy()) return;
    busy.set(true);
    error.set('');
    try {
      const ttlSecs = Number.parseInt(inviteTtl(), 10) || 86400;
      const maxUses = Math.max(1, Number.parseInt(inviteMaxUses(), 10) || 1);
      const result = await api.createInvite({
        role: inviteRole(),
        ttlSecs,
        maxUses,
        label: inviteLabel().trim() || undefined,
      });
      if (!alive) return;
      issuedInvite.set(result);
      copiedInvite.set(false);
      inviteLabel.set('');
    } catch (cause) {
      if (alive) error.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const confirmRevoke = async () => {
    const target = pendingRevoke();
    const api = webHostRuntime.apiClient();
    if (!target || !api || revoking()) return;
    revoking.set(true);
    revokeError.set('');
    try {
      if (target.kind === 'host') {
        await api.revokeHost(target.rootId);
      } else {
        await api.revokeDevice(target.peerId);
      }
      await webHostRuntime.refreshDirectory();
      if (alive) pendingRevoke.set(null);
    } catch (cause) {
      if (alive) revokeError.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (alive) revoking.set(false);
    }
  };

  const hosts = (): ServerHostEntry[] =>
    (directory()?.hosts ?? []).filter((h) => h.revokedAtMs === null);
  const devices = (): ServerDeviceEntry[] =>
    (directory()?.devices ?? []).filter((d) => d.revokedAtMs === null);

  const inviteLink = () => {
    const issued = issuedInvite();
    return issued ? buildServerInviteLink(issued) : '';
  };

  const copyInvite = async () => {
    const link = inviteLink();
    if (!link) return;
    const ok = await copyBrowserText(link);
    if (!alive) return;
    if (ok) {
      copiedInvite.set(true);
      if (copyTimer) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        if (alive) copiedInvite.set(false);
      }, 2000);
    }
  };

  return (
    <SettingsBody accessibilityLabel={tr('Fleet')}>
      <If when={whoami()?.server}>
        {(server) => (
          <SettingsSection
            title={server().mode === 'builtin' ? tr('Built-in Maka Server') : tr('Maka Server')}
            trailing={
              <If when={server().mode === 'standalone'}>
                <SettingsButton
                  label={checking() ? tr('Checking for updates…') : tr('Check for updates')}
                  disabled={checking()}
                  onPress={() => void checkServerUpdate()}
                />
              </If>
            }
          >
            <SettingsRow
              label={tr('Version {version}', { version: server().version })}
              description={
                server().mode === 'builtin'
                  ? tr('Update Maka Desktop to update this server.')
                  : server().mode === 'development'
                    ? tr('Automatic updates are disabled for local development builds.')
                    : tr(
                        'On the server, stop Maka Server, run maka update, then restart it with the same command.',
                      )
              }
              detail={
                <If when={updateMessage()}>
                  {(message) => (
                    <Text
                      style={{
                        ...captionTextStyle,
                        color: update().kind === 'failed' ? C.danger : C.muted,
                      }}
                    >
                      {message()}
                    </Text>
                  )}
                </If>
              }
            />
          </SettingsSection>
        )}
      </If>
      <If when={Boolean(error())}>
        <SettingsProblem message={error()} retry={() => void refresh()} />
      </If>

      <If when={isAdmin()}>
        <SettingsSection
          title={tr('Invite')}
          trailing={
            <SettingsButton
              label={inviteFormOpen() ? tr('Cancel') : tr('Create invite')}
              tone={inviteFormOpen() ? 'quiet' : 'primary'}
              disabled={busy()}
              onPress={() => {
                inviteFormOpen.set(!inviteFormOpen());
                if (!inviteFormOpen()) issuedInvite.set(null);
              }}
            />
          }
        >
          <If when={inviteFormOpen()}>
            <SettingsSegmented
              label={tr('Role')}
              value={inviteRole()}
              choices={[
                { value: 'any', title: tr('All') },
                { value: 'host', title: tr('Host') },
                { value: 'device', title: tr('Device') },
              ]}
              disabled={busy()}
              change={(value) => inviteRole.set(value as 'host' | 'device' | 'any')}
            />
            <SettingsSegmented
              label={tr('Expires in')}
              value={inviteTtl()}
              choices={[
                { value: '3600', title: tr('1 hour') },
                { value: '86400', title: tr('24 hours') },
                { value: '604800', title: tr('7 days') },
              ]}
              disabled={busy()}
              change={(value) => inviteTtl.set(value as '3600' | '86400' | '604800')}
            />
            <SettingsInput
              label={tr('Max uses')}
              value={inviteMaxUses()}
              inputMaxWidth={120}
              disabled={busy()}
              change={(value) => inviteMaxUses.set(value.replace(/[^0-9]/g, ''))}
            />
            <SettingsInput
              label={tr('Label')}
              value={inviteLabel()}
              placeholder={tr('Optional')}
              disabled={busy()}
              change={(value) => inviteLabel.set(value)}
              action={{
                label: busy() ? tr('Creating…') : tr('Create'),
                disabled: busy(),
                onPress: () => void createInvite(),
              }}
            />
          </If>

          <If when={Boolean(inviteLink())}>
            <SettingsRow
              label={tr('Invite link')}
              description={inviteLink()}
              trailing={
                <SettingsButton
                  label={copiedInvite() ? tr('Copied') : tr('Copy')}
                  onPress={() => void copyInvite()}
                />
              }
            />
          </If>
        </SettingsSection>
      </If>

      <SettingsSection title={tr('Computers')}>
        <If
          when={hosts().length > 0}
          else={<SettingsRow label={tr('No computers enrolled yet.')} tone="muted" />}
        >
          <Each of={hosts()} key={(h) => h.rootId}>
            {(host) => {
              const name = () => host().displayName || host().rootId.slice(0, 12);
              const description = () => {
                if (host().online) {
                  const prefix = 'maka-version:';
                  const version = host()
                    .capabilities.find((cap) => cap.startsWith(prefix))
                    ?.slice(prefix.length);
                  return version
                    ? `${tr('Online')} · ${tr('Version {version}', { version })}`
                    : tr('Online');
                }
                if (host().lastHeartbeatAtMs !== null) {
                  return `${tr('Offline')} · ${tr('Last seen {time}', { time: formatRelativeAgo(host().lastHeartbeatAtMs!) })}`;
                }
                return tr('Offline');
              };
              return (
                <SettingsRow
                  label={name()}
                  strongLabel
                  description={description()}
                  leading={
                    <View
                      style={{
                        width: 8,
                        height: 8,
                        borderRadius: 4,
                        backgroundColor: host().online ? C.success : C.muted,
                      }}
                    />
                  }
                  trailing={
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <If when={host().online && host().capabilities.includes('host-update')}>
                        <SettingsButton
                          label={tr('Updates')}
                          accessibilityLabel={tr('Update {name}', { name: name() })}
                          onPress={() =>
                            updateTarget.set({
                              authRevision: webHostRuntime.authRevision(),
                              rootId: host().rootId,
                              peerId: host().peerId,
                              name: name(),
                            })
                          }
                        />
                      </If>
                      <SettingsButton
                        label={tr('Open')}
                        onPress={() => props.onOpenComputer(host().rootId)}
                      />
                      <If when={isAdmin()}>
                        <SettingsButton
                          label={tr('Revoke')}
                          tone="danger"
                          onPress={() => {
                            revokeError.set('');
                            pendingRevoke.set({
                              kind: 'host',
                              rootId: host().rootId,
                              name: name(),
                            });
                          }}
                        />
                      </If>
                    </View>
                  }
                />
              );
            }}
          </Each>
        </If>
      </SettingsSection>

      <SettingsSection title={tr('Devices')}>
        <If
          when={devices().length > 0}
          else={<SettingsRow label={tr('No devices enrolled.')} tone="muted" />}
        >
          <Each of={devices()} key={(d) => d.peerId}>
            {(device) => {
              const name = () => device().displayName || device().peerId.slice(0, 12);
              const description = () =>
                tr('Joined {time}', { time: formatRelativeAgo(device().joinedAtMs) });
              return (
                <SettingsRow
                  label={name()}
                  description={description()}
                  trailing={
                    <If when={isAdmin()}>
                      <SettingsButton
                        label={tr('Revoke')}
                        tone="danger"
                        onPress={() => {
                          revokeError.set('');
                          pendingRevoke.set({
                            kind: 'device',
                            peerId: device().peerId,
                            name: name(),
                          });
                        }}
                      />
                    </If>
                  }
                />
              );
            }}
          </Each>
        </If>
      </SettingsSection>

      <If when={updateTarget()}>
        {(target) => (
          <HostUpdates
            name={target().name}
            rootId={target().rootId}
            send={(request) => webHostRuntime.hostUpdate(target(), request)}
            disconnected={(cause) =>
              cause instanceof TypeError ||
              (cause instanceof HostOfflineError && cause.code !== 'host_revoked')
            }
            close={() => updateTarget.set(null)}
          />
        )}
      </If>
      <If when={pendingRevoke() !== null}>
        <SettingsConfirm
          title={tr('Revoke {name}?', { name: pendingRevoke()?.name ?? '' })}
          body={tr('Active connections will be disconnected immediately.')}
          error={revokeError() || undefined}
          confirm={revoking() ? tr('Revoking…') : tr('Revoke')}
          destructive
          disabled={revoking()}
          onConfirm={() => void confirmRevoke()}
          onCancel={() => {
            if (!revoking()) pendingRevoke.set(null);
          }}
        />
      </If>
    </SettingsBody>
  );
}
