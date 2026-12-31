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

import { LayoutAnimation, Text, View, cleanup, effect, platform, reduceMotion, signal } from 'nsh';
import type {
  RemoteModelSharingPolicy,
  SettingsAssistantPreferences,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { useHost } from './host';
import { canPickHostFile, canPickHostFolder, pickHostFile, pickHostFolder } from './hostPathPicker';
import { HostUpdates } from './HostUpdates';
import { Icon } from './Icon';
import { SettingsSkeleton } from './Loading';
import { messageDateTime } from './localDayClock';
import { tr } from './locale';
import { PairingCode } from './PairingCode';
import {
  classifyRemoteError,
  formatSasCode,
  shortPeerId,
  type ConnectComputerTab,
  type RemoteErrorKind,
  type UnifiedDevice,
} from './remoteAccessCore';
import {
  builtinDraftUsesHttps,
  isPlainHttpUrl,
  type RemoteAccessSettingsOwner,
} from './remoteAccessSettingsState';
import { ServerUpdates } from './ServerUpdates';
import { SettingsAnchor } from './SettingsAnchor';
import { settingsValue } from './settingsOperations';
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
  SettingsSwitchControl,
  SettingsTabs,
  settingsInset,
} from './SettingsPage';
import { errorText, renderText } from './text';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';

const raBodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: platform.idiom === 'terminal' ? 16 : 24,
});
const raCaptionTextStyle = () => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});
const raCodeTextStyle = () => ({
  fontFamily: 'monospace' as const,
  fontSize: FONT_SIZES.secondary,
  lineHeight: platform.idiom === 'terminal' ? 16 : 20,
});

function animateDisclosure() {
  if (reduceMotion()) return;
  const m = useResolvedTheme().motion;
  LayoutAnimation.configureNext({
    duration: m.collapse,
    update: { type: 'spring', ...m.weight },
    delete: { type: 'easeOut', property: 'opacity', duration: m.listExit },
  });
}

function DisclosureChevron(props: { open: boolean; size?: number; color?: string }) {
  const theme = () => useResolvedTheme();
  const color = () => props.color ?? theme().surfaces.group.foregrounds.secondary;
  return (
    <If
      when={platform.idiom !== 'terminal'}
      else={<Icon name={props.open ? 'down' : 'right'} size={props.size} color={color()} />}
    >
      <View
        style={{
          rotate: props.open ? '90deg' : '0deg',
          transition: `transform ${theme().motion.collapse}ms ${theme().motion.ease}`,
        }}
      >
        <Icon name="right" size={props.size} color={color()} />
      </View>
    </If>
  );
}

type Props = { owner: RemoteAccessSettingsOwner };

function SectionDivider() {
  return (
    <If when={platform.idiom !== 'terminal'}>
      <View
        accessibilityElementsHidden
        style={{
          height: 1,
          marginHorizontal: settingsInset,
          backgroundColor: useResolvedTheme().colors.lineSoft,
        }}
      />
    </If>
  );
}

function humanErrorCopy(kind: RemoteErrorKind): { summary: string; nextStep: string } {
  switch (kind) {
    case 'port_in_use':
      return {
        summary: tr('A required network port is already in use.'),
        nextStep: tr(
          'Open Advanced network & server settings to choose a different port, then try again.',
        ),
      };
    case 'auth_or_cert':
      return {
        summary: tr('Connection credentials or certificate are no longer valid.'),
        nextStep: tr(
          'Reconnect to the server, or check the certificate and token in Advanced network & server settings.',
        ),
      };
    case 'unreachable':
      return {
        summary: tr('Could not reach the server or relay right now.'),
        nextStep: tr(
          'Check your network connection and make sure the other computer is awake with Maka running.',
        ),
      };
    case 'invite_expired':
      return {
        summary: tr('This invitation link has expired or was already used.'),
        nextStep: tr('Generate a new QR code or invitation link on the other computer.'),
      };
    default:
      return {
        summary: tr('Remote Access ran into a problem.'),
        nextStep: tr('Try again, or inspect the technical details below.'),
      };
  }
}

function RemoteErrorCallout(props: { raw: string; retry?: () => void; openAdvanced?: () => void }) {
  const showDetail = signal(false);
  const info = () => classifyRemoteError(props.raw);
  const copy = () => humanErrorCopy(info().kind);
  const primaryAction = () =>
    props.retry
      ? { label: tr('Try again'), onPress: props.retry }
      : info().kind === 'port_in_use' && props.openAdvanced
        ? { label: tr('Open advanced settings'), onPress: props.openAdvanced }
        : null;

  return (
    <View
      style={{
        flexDirection: 'column',
        borderRadius: lookRadius(useResolvedTheme().look, 8),
        backgroundColor: useResolvedTheme().surfaces.group.background,
        borderWidth: useResolvedTheme().geometry.lineWidth,
        borderColor: useResolvedTheme().colors.lineSoft,
        overflow: 'hidden',
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          paddingHorizontal: 12,
          paddingVertical: 10,
        }}
      >
        <View style={{ flexShrink: 0 }}>
          <Icon
            name="statusError"
            size={16}
            color={resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger')}
          />
        </View>
        <View style={{ flexDirection: 'column', flex: 1, minWidth: 0, gap: 2 }}>
          <Text
            style={{
              ...raBodyTextStyle(),
              color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger'),
            }}
          >
            {copy().summary}
          </Text>
          <Text
            style={{
              ...raCaptionTextStyle(),
              color: useResolvedTheme().surfaces.group.foregrounds.secondary,
            }}
          >
            {copy().nextStep}
          </Text>
        </View>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <SettingsButton
            label={showDetail() ? tr('Hide technical details') : tr('Technical details')}
            tone="quiet"
            onPress={() => {
              animateDisclosure();
              showDetail.set(!showDetail());
            }}
          />
          <If when={primaryAction()}>
            {(act) => <SettingsButton label={act().label} tone="quiet" onPress={act().onPress} />}
          </If>
        </View>
      </View>
      <If when={showDetail()}>
        <View
          style={{
            flexDirection: 'column',
            paddingHorizontal: 12,
            paddingVertical: 8,
            borderTopWidth: useResolvedTheme().geometry.lineWidth,
            borderTopColor: useResolvedTheme().colors.lineSoft,
          }}
        >
          <Text
            style={{
              ...raCodeTextStyle(),
              fontSize: FONT_SIZES.small,
              color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              userSelect: 'text',
            }}
          >
            {info().detail}
          </Text>
        </View>
      </If>
    </View>
  );
}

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

function CopyButton(
  props: Props & {
    name: string;
    value: string;
    label?: string;
    minWidth?: number;
    tone?: 'primary' | 'quiet' | 'danger';
  },
) {
  return (
    <SettingsButton
      label={props.owner.copied() === props.name ? tr('Copied') : (props.label ?? tr('Copy'))}
      tone={props.tone}
      style={{ minWidth: props.minWidth ?? 68 }}
      onPress={() => void props.owner.copy(props.name, props.value)}
    />
  );
}

function formatRemaining(seconds: number): string {
  if (seconds >= 60) {
    return tr('{minutes}m {seconds}s remaining', {
      minutes: String(Math.floor(seconds / 60)),
      seconds: String(seconds % 60),
    });
  }
  return tr('{seconds}s remaining', { seconds: String(Math.max(0, seconds)) });
}

export function RemoteAccessSettings({ owner }: Props) {
  const revokeBody = () => {
    const target = owner.revokeTarget();
    if (!target) return '';
    const hasPaired = target.actions.some((a) => a.kind === 'paired');
    const hasServer = target.actions.some((a) => a.kind !== 'paired');
    if (hasPaired && hasServer) {
      return tr(
        'This revokes both direct pairing and server access for this device immediately. To reconnect, pair or invite it again.',
      );
    }
    if (target.kind === 'computer') {
      return tr(
        'This disconnects the computer and its companion desktop client immediately. To reconnect, issue a new invitation.',
      );
    }
    if (hasServer) {
      return tr('This disconnects the device immediately. To reconnect, issue a new invitation.');
    }
    return tr('This disconnects the device immediately. To reconnect, pair it again.');
  };

  return (
    <If
      when={platform.idiom !== 'terminal'}
      else={
        <SettingsBody>
          <SettingsProblem message={tr('Remote Access is available in Maka Desktop.')} />
        </SettingsBody>
      }
    >
      <If when={owner.subpage() === 'root'}>
        <RemoteAccessRoot owner={owner} />
      </If>
      <If when={owner.subpage() === 'connect-computer'}>
        <ConnectComputerSubpage owner={owner} />
      </If>
      <If when={owner.subpage() === 'advanced'}>
        <RemoteAccessAdvancedSubpage owner={owner} />
      </If>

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
      <If when={owner.confirmingTurnOff() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Turn off Remote Access?')}
          body={tr('Connected devices will be disconnected until you turn Remote Access back on.')}
          error={owner.actionError() || owner.builtinError()}
          confirm={tr('Turn off')}
          destructive
          disabled={owner.turnOffBusy() || owner.builtinBusy()}
          onConfirm={() => void owner.confirmTurnOffRemoteAccess()}
          onCancel={owner.cancelTurnOff}
        />
      </If>
      <If when={owner.revokeTarget() && !owner.discarding.asking()}>
        <SettingsConfirm
          title={tr('Remove {device}?', {
            device: owner.revokeTarget()?.displayName ?? '',
          })}
          body={revokeBody()}
          error={owner.revokeError()}
          confirm={tr('Remove')}
          destructive
          disabled={owner.revokeBusy()}
          onConfirm={() => void owner.confirmDeviceRevoke()}
          onCancel={owner.cancelDeviceRevoke}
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
          confirm={tr('Disconnect')}
          destructive
          disabled={owner.joinBusy()}
          onConfirm={() => void owner.leaveServer()}
          onCancel={owner.cancelLeaveServer}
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

function RemoteAccessRoot({ owner }: Props) {
  const summary = () => owner.accessSummary();
  const devices = () => owner.unifiedDevices();
  const isOff = () => summary()?.kind === 'off';
  const rootError = () => {
    if (owner.loadError()) return owner.loadError();
    if (owner.actionError() && !owner.confirmingTurnOff()) {
      return owner.actionError();
    }
    if (owner.builtinError()) return owner.builtinError();
    if (owner.joinError() && !owner.confirmingLeave()) return owner.joinError();
    if (owner.builtinInviteError()) return owner.builtinInviteError();
    if (summary()?.kind === 'error' && summary()?.errorDetail) return summary()!.errorDetail!;
    return '';
  };

  return (
    <SettingsBody>
      <If when={rootError()}>
        {(message) => (
          <RemoteErrorCallout
            raw={message()}
            retry={owner.loadError() ? owner.refresh : undefined}
            openAdvanced={() => owner.openSubpage('advanced')}
          />
        )}
      </If>
      <If
        when={owner.status()}
        else={
          <If when={!owner.loadError()}>
            <SettingsSkeleton padded={false} rows={3} />
          </If>
        }
      >
        <If when={isOff()} else={<EnabledRootContent owner={owner} />}>
          <SettingsAnchor id="remote-access" includes={['expose-maka-server']}>
            <SettingsSection>
              <SettingsRow
                line={false}
                label={tr('Allow other devices to connect to this computer')}
                description={tr(
                  'Continue conversations and agents on this computer from your phone, browser, or another computer.',
                )}
                trailing={
                  <SettingsButton
                    label={owner.builtinBusy() ? tr('Turning on…') : tr('Turn on')}
                    tone="primary"
                    style={{ minWidth: 84 }}
                    disabled={owner.builtinBusy() || owner.joinBusy() || !!owner.loadError()}
                    onPress={() => void owner.turnOnRemoteAccess()}
                  />
                }
              />
            </SettingsSection>
          </SettingsAnchor>

          <If when={devices().length > 0}>
            <SettingsAnchor id="paired-devices">
              <SettingsSection
                title={tr('Connected devices')}
                note={tr(
                  'Remote Access is currently off. These devices are offline until you turn it back on.',
                )}
              >
                <UnifiedDeviceRows owner={owner} devices={devices()} />
              </SettingsSection>
            </SettingsAnchor>
          </If>

          <SettingsAnchor id="maka-server">
            <SettingsSection title={tr('Other computers')}>
              <SettingsRow
                line={false}
                label={tr('Connect to another computer')}
                opens
                onPress={() => owner.openSubpage('connect-computer', 'join')}
              />
            </SettingsSection>
          </SettingsAnchor>

          <SettingsSection>
            <SettingsRow
              line={false}
              label={tr('Advanced network & server settings')}
              opens
              trailing={
                <Text
                  style={{
                    ...raCaptionTextStyle(),
                    color: useResolvedTheme().surfaces.group.foregrounds.muted,
                  }}
                >
                  {tr('Public relay · Ports')}
                </Text>
              }
              onPress={() => owner.openSubpage('advanced')}
            />
          </SettingsSection>
        </If>
      </If>
    </SettingsBody>
  );
}

function EnabledRootContent({ owner }: Props) {
  const live = () => owner.status()!;
  const summary = () => owner.accessSummary()!;
  const devices = () => owner.unifiedDevices();
  const channels = () => owner.qrChannels();
  const cliControlledRelays = () => live().cliOverrides.relays;
  const canToggleOff = () =>
    live().directoryRole !== 'joined' && live().directoryRole !== 'invalidMembership';
  const directoryError = () =>
    owner.deviceError() ||
    owner.directoryErrorFor('builtin') ||
    owner.directoryErrorFor('external');

  const statusColor = () => {
    switch (summary().kind) {
      case 'error':
        return resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger');
      case 'public':
      case 'lan':
        return resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'success');
      case 'starting':
        return resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning');
      default:
        return useResolvedTheme().surfaces.group.foregrounds.muted;
    }
  };

  const statusTitle = () => {
    if (live().directoryRole === 'invalidMembership') {
      return tr('Server membership needs attention');
    }
    if (summary().kind === 'error') {
      return tr('Remote Access error');
    }
    if (summary().kind === 'starting') {
      return tr('Remote Access is connecting…');
    }
    if (summary().isJoinedExternal) {
      return tr('Remote Access is on · Connected via server');
    }
    if (summary().kind === 'public') {
      return tr('Remote Access is on · Accessible over the internet');
    }
    return tr('Remote Access is on · Same network only (Wi-Fi / LAN)');
  };

  const statusSubtitle = () => {
    if (summary().isJoinedExternal && live().externalServer?.serverUrl) {
      return live().externalServer!.serverUrl;
    }
    return undefined;
  };

  const sectionNote = () => {
    if (cliControlledRelays()) {
      return tr('Relay settings are controlled by Host launch flags.');
    }
    if (summary().kind === 'lan') {
      return tr(
        'To access this computer away from your local network, configure a public relay in Advanced network & server settings.',
      );
    }
    return undefined;
  };

  return (
    <>
      <SettingsAnchor id="remote-access" includes={['expose-maka-server', 'pair-new-device']}>
        <SettingsSection title={tr('This computer')} note={sectionNote()}>
          <SettingsRow
            line={false}
            leading={
              <View
                accessibilityElementsHidden
                style={{
                  width: 8,
                  height: 8,
                  borderRadius: 4,
                  backgroundColor: statusColor(),
                }}
              />
            }
            label={statusTitle()}
            description={statusSubtitle()}
            trailing={
              <If
                when={canToggleOff()}
                else={
                  <SettingsButton
                    label={tr('Disconnect')}
                    tone="danger"
                    disabled={owner.joinBusy()}
                    onPress={() => owner.requestLeaveServer('host')}
                  />
                }
              >
                <SettingsSwitchControl
                  accessibilityLabel={tr('Allow other devices to connect to this computer')}
                  checked={summary().kind !== 'off'}
                  disabled={
                    cliControlledRelays() ||
                    owner.turnOffBusy() ||
                    owner.builtinBusy() ||
                    !!owner.loadError()
                  }
                  onChange={() => owner.requestTurnOffRemoteAccess()}
                />
              </If>
            }
          />
          <If when={channels().available.length > 0}>
            <SettingsRow
              label={tr('Connect a phone or browser')}
              trailing={
                <SettingsButton
                  label={owner.qrOpen() ? tr('Hide') : tr('Show QR code')}
                  tone={owner.qrOpen() ? undefined : 'primary'}
                  style={owner.qrOpen() ? undefined : { minWidth: 100 }}
                  disabled={owner.busy() || owner.builtinInviteBusy()}
                  onPress={() => {
                    animateDisclosure();
                    if (owner.qrOpen()) owner.closeMobileQr();
                    else owner.openMobileQr();
                  }}
                />
              }
            />
            <If when={owner.qrOpen()}>
              <QrPairingPanel owner={owner} />
            </If>
          </If>
        </SettingsSection>
      </SettingsAnchor>

      <If when={directoryError()}>
        {(message) => <RemoteErrorCallout raw={message()} retry={owner.refresh} />}
      </If>

      <SettingsAnchor id="paired-devices" includes={['maka-server']}>
        <SettingsSection title={tr('Connected devices')}>
          <If
            when={devices().length > 0}
            else={
              <SettingsRow
                line={false}
                label={tr('No other devices connected yet')}
                description={
                  channels().available.length > 0
                    ? owner.qrOpen()
                      ? tr('Scan the QR code above to connect your phone or browser.')
                      : tr('Show the QR code above to connect your phone or browser.')
                    : undefined
                }
                tone="muted"
              />
            }
          >
            <UnifiedDeviceRows owner={owner} devices={devices()} />
          </If>
          <SectionDivider />
          <SettingsRow
            line={false}
            leading={
              <Icon
                name="plus"
                size={16}
                color={useResolvedTheme().surfaces.group.foregrounds.secondary}
              />
            }
            label={tr('Add another computer')}
            opens
            onPress={() =>
              owner.openSubpage(
                'connect-computer',
                owner.builtinStatus()?.state === 'running' ? 'invite' : 'join',
              )
            }
          />
        </SettingsSection>
      </SettingsAnchor>

      <SettingsSection>
        <SettingsRow
          line={false}
          label={tr('Advanced network & server settings')}
          opens
          trailing={
            <Text
              style={{
                ...raCaptionTextStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.muted,
              }}
            >
              {tr('Public relay · Ports')}
            </Text>
          }
          onPress={() => owner.openSubpage('advanced')}
        />
      </SettingsSection>
    </>
  );
}

function QrPairingPanel({ owner }: Props) {
  const narrow = signal(false);
  const channels = () => owner.qrChannels();
  const channel = () => channels().active;
  const isPublic = () => channel() === 'public';

  const qrGrid = () => {
    if (isPublic()) {
      const state = owner.pairing();
      if (state.kind === 'active') return state.invite.qr;
      if (state.kind === 'expired') return state.qr;
      return null;
    }
    return owner.builtinInvite()?.qr ?? null;
  };

  const isLoading = () => (isPublic() ? owner.busy() : owner.builtinInviteBusy());
  const isExpired = () =>
    isPublic() ? owner.pairing().kind === 'expired' : owner.builtinInviteExpired();
  const linkUri = () =>
    isPublic() ? (owner.activeInvite()?.uri ?? '') : (owner.builtinInvite()?.inviteUri ?? '');
  const secondsLeft = () => (isPublic() ? owner.secondsLeft() : owner.builtinSecondsLeft());
  const canOpenBrowser = () =>
    !isPublic() &&
    Boolean(owner.fleetServer() && owner.builtinInvite()?.localWebUrl && !isExpired());
  const sas = () => (isPublic() ? owner.sas() : null);

  return (
    <View
      onLayout={({ bounds }) => narrow.set(bounds.size.width < 520)}
      style={{
        position: 'relative',
        flexDirection: narrow() ? 'column' : 'row',
        alignItems: 'center',
        gap: 20,
        paddingHorizontal: settingsInset,
        paddingVertical: 16,
      }}
    >
      <RowLine />
      <PairingCode
        size={176}
        centered={narrow()}
        grid={qrGrid()}
        loading={isLoading()}
        expired={isExpired()}
        expiredLabel={tr('QR code expired')}
        regenerateLabel={tr('Regenerate')}
        onRegenerate={owner.regenerateMobileQr}
      />

      <View
        style={{
          flexDirection: 'column',
          flex: narrow() ? undefined : 1,
          minWidth: 0,
          alignSelf: narrow() ? 'stretch' : undefined,
          gap: 10,
        }}
      >
        <If
          when={sas()}
          else={
            <>
              <View style={{ flexDirection: 'column', gap: 4 }}>
                <Text
                  style={{
                    ...raBodyTextStyle(),
                    color: useResolvedTheme().surfaces.group.foregrounds.text,
                  }}
                >
                  {tr('1. Open Maka on your phone and tap "Scan QR code to connect computer"')}
                </Text>
                <Text
                  style={{
                    ...raBodyTextStyle(),
                    color: useResolvedTheme().surfaces.group.foregrounds.text,
                  }}
                >
                  {tr('2. Scan the QR code on the left')}
                </Text>
              </View>

              <If when={!isExpired() && Boolean(linkUri())}>
                <Text
                  style={{
                    ...raCaptionTextStyle(),
                    color: useResolvedTheme().surfaces.group.foregrounds.muted,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {formatRemaining(secondsLeft())}
                </Text>
              </If>
            </>
          }
        >
          {(notice) => (
            <View style={{ flexDirection: 'column', gap: 4 }}>
              <Text
                style={{
                  ...raCaptionTextStyle(),
                  color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                }}
              >
                {tr('Confirm this verification code matches on your phone')}
              </Text>
              <Text
                style={{
                  fontSize: 28,
                  lineHeight: 34,
                  fontWeight: FONT_WEIGHTS.semibold,
                  letterSpacing: 2,
                  color: useResolvedTheme().surfaces.group.foregrounds.text,
                  fontVariant: ['tabular-nums'],
                }}
              >
                {formatSasCode(notice().sas)}
              </Text>
            </View>
          )}
        </If>

        <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 8 }}>
          <If when={Boolean(linkUri()) && !isExpired()}>
            <CopyButton
              owner={owner}
              name="invite"
              value={linkUri()}
              label={tr('Copy pairing link')}
              minWidth={116}
            />
          </If>
          <If when={canOpenBrowser()}>
            <SettingsButton
              label={tr('Open in this browser')}
              onPress={owner.openBuiltinInviteInBrowser}
            />
          </If>
        </View>

        <If when={channels().available.length === 2}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, paddingTop: 2 }}>
            <SettingsButton
              label={tr('Internet QR')}
              tone="quiet"
              selected={isPublic()}
              disabled={isLoading()}
              onPress={() => owner.switchQrChannel('public')}
            />
            <SettingsButton
              label={tr('Same-network QR')}
              tone="quiet"
              selected={!isPublic()}
              disabled={isLoading()}
              onPress={() => owner.switchQrChannel('local')}
            />
          </View>
        </If>
      </View>
    </View>
  );
}

function UnifiedDeviceRows(props: { owner: RemoteAccessSettingsOwner; devices: UnifiedDevice[] }) {
  const expandedAccess = signal<string | null>(null);

  const subtitleFor = (device: UnifiedDevice) => {
    const parts: string[] = [];
    if (device.kind === 'computer') {
      parts.push(device.online ? tr('Online') : tr('Offline'));
      if (device.online && device.version) {
        parts.push(tr('Version {version}', { version: device.version }));
      }
      parts.push(device.channel === 'lan' ? tr('Local network') : tr('Server'));
    } else {
      if (device.lastActiveAt) {
        parts.push(
          tr('Last active {time}', {
            time: messageDateTime(Date.parse(device.lastActiveAt)),
          }),
        );
      } else if (device.createdAt) {
        parts.push(
          tr('Paired {time}', {
            time: messageDateTime(Date.parse(device.createdAt)),
          }),
        );
      }
      if (device.channel === 'lan') parts.push(tr('Local network'));
      else if (device.channel === 'server') parts.push(tr('Server'));
      if (device.linkedHostName) {
        parts.push(tr('Via {name}', { name: device.linkedHostName }));
      }
      if (device.isControl) parts.push(tr('Admin'));
    }
    return parts.join(' · ') || undefined;
  };

  const warningFor = (device: UnifiedDevice) => {
    if (device.kind !== 'computer' || !device.online) return undefined;
    if (!device.version) return tr('Unknown version. Update this Host manually.');
    if (device.contractMismatch) {
      return tr('Agent API differs. Check for updates on both devices.');
    }
    return undefined;
  };

  return (
    <Each of={props.devices} key={(device) => device.key}>
      {(device, index) => {
        const accessOpen = () => expandedAccess() === device().key;
        const warn = () => warningFor(device());
        return (
          <SettingsRow
            line={index() > 0}
            leading={
              <Icon
                name={device().kind === 'computer' ? 'computer' : 'phone'}
                size={18}
                color={useResolvedTheme().surfaces.group.foregrounds.secondary}
              />
            }
            label={device().name}
            description={subtitleFor(device())}
            detail={
              <If when={warn()}>
                {(message) => (
                  <Text
                    style={{
                      ...raCaptionTextStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning'),
                    }}
                  >
                    {message()}
                  </Text>
                )}
              </If>
            }
            trailing={
              <>
                <If when={device().updateAction}>
                  {(upd) => (
                    <SettingsButton
                      label={tr('Updates')}
                      accessibilityLabel={tr('Update {name}', { name: device().name })}
                      onPress={() => props.owner.updateSelection.set(upd())}
                    />
                  )}
                </If>
                <If when={device().serverAccess}>
                  <SettingsButton
                    label={tr('Permissions')}
                    tone="quiet"
                    selected={accessOpen()}
                    onPress={() => {
                      animateDisclosure();
                      expandedAccess.set(accessOpen() ? null : device().key);
                    }}
                  />
                </If>
                <If when={device().revokeActions.length > 0}>
                  <SettingsButton
                    label={tr('Remove')}
                    tone="danger"
                    disabled={props.owner.busy() || props.owner.revokeBusy()}
                    onPress={() =>
                      props.owner.requestDeviceRevoke({
                        displayName: device().name,
                        kind: device().kind,
                        actions: device().revokeActions,
                      })
                    }
                  />
                </If>
              </>
            }
            below={
              <If when={accessOpen() && device().serverAccess}>
                <View style={{ flexDirection: 'column', gap: 10, paddingTop: 4 }}>
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 12,
                    }}
                  >
                    <View style={{ flexDirection: 'column', flex: 1, minWidth: 0, gap: 2 }}>
                      <Text
                        style={{
                          ...raCaptionTextStyle(),
                          color: useResolvedTheme().surfaces.group.foregrounds.text,
                        }}
                      >
                        {tr('Allow access to this computer')}
                      </Text>
                      <If
                        when={
                          device().serverAccess!.allowedOnHost &&
                          !device().serverAccess!.grantApplied
                        }
                      >
                        <Text
                          style={{
                            ...raCaptionTextStyle(),
                            color: resolveSurfaceStatusForeground(
                              useResolvedTheme(),
                              'group',
                              'warning',
                            ),
                          }}
                        >
                          {tr('Waiting for Server sync…')}
                        </Text>
                      </If>
                    </View>
                    <SettingsSwitchControl
                      accessibilityLabel={tr('Allow access to this computer for {device}', {
                        device: device().name,
                      })}
                      checked={device().serverAccess!.allowedOnHost}
                      disabled={props.owner.serverDeviceAccessBusy() || !!props.owner.loadError()}
                      onChange={() =>
                        void props.owner.setServerDeviceAccess(
                          device().serverAccess!.rosterId,
                          device().serverAccess!.peerId,
                          'access',
                          !device().serverAccess!.allowedOnHost,
                        )
                      }
                    />
                  </View>
                  <If when={device().serverAccess!.canSetAdmin}>
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 12,
                      }}
                    >
                      <Text
                        style={{
                          ...raCaptionTextStyle(),
                          color: useResolvedTheme().surfaces.group.foregrounds.text,
                        }}
                      >
                        {tr('Admin')}
                      </Text>
                      <SettingsSwitchControl
                        accessibilityLabel={device().name + ' · ' + tr('Admin')}
                        checked={device().serverAccess!.hostAdmin}
                        disabled={props.owner.serverDeviceAccessBusy() || !!props.owner.loadError()}
                        onChange={() =>
                          void props.owner.setServerDeviceAccess(
                            device().serverAccess!.rosterId,
                            device().serverAccess!.peerId,
                            'admin',
                            !device().serverAccess!.hostAdmin,
                          )
                        }
                      />
                    </View>
                  </If>
                </View>
              </If>
            }
          />
        );
      }}
    </Each>
  );
}

function ConnectComputerSubpage({ owner }: Props) {
  const canInvite = () => owner.builtinStatus()?.state === 'running';
  const activeTab = (): ConnectComputerTab => (canInvite() ? owner.connectTab() : 'join');
  const moreOptions = signal(false);
  const showCli = signal(false);

  const canJoinSubmit = () =>
    owner.joinRole().submission !== null &&
    !owner.joinBusy() &&
    !owner.builtinBusy() &&
    !owner.loadError() &&
    Boolean(owner.joinInviteLink().trim()) &&
    (!owner.usingCode() || Boolean(owner.joinUrl().trim()));

  const shareBlocker = () => {
    const role = owner.status()?.directoryRole;
    if (role === 'builtin') {
      return {
        reason: tr('Built-in Maka Server is on. Turn it off under {advanced} → {server}.', {
          advanced: tr('Advanced network & server settings'),
          server: tr('This computer server settings'),
        }),
        label: tr('Open advanced settings'),
        onPress: () => owner.openSubpage('advanced'),
      };
    }
    if (role === 'invalidMembership' || role === 'joined') {
      const steps = { disconnect: tr('Disconnect'), computer: tr('This computer') };
      return {
        reason:
          role === 'invalidMembership'
            ? tr('Server membership is invalid. Select {disconnect} under {computer}.', steps)
            : tr(
                'This computer already belongs to a server. Select {disconnect} under {computer}.',
                steps,
              ),
        label: tr('Back to Remote Access'),
        onPress: owner.returnToRoot,
      };
    }
  };
  const hasFleet = () => !!owner.fleetServer()?.serverUrl;
  const externalUrl = () =>
    owner.fleetServer()?.serverUrl ?? owner.status()?.externalServer?.serverUrl;

  return (
    <View style={{ flexDirection: 'column', flex: 1, minHeight: 0 }}>
      <If when={canInvite()}>
        <SettingsTabs<ConnectComputerTab>
          items={[
            { key: 'join', label: tr('Connect to another computer') },
            { key: 'invite', label: tr('Add another computer here') },
          ]}
          value={activeTab()}
          onChange={owner.setConnectTab}
        />
      </If>

      <If when={activeTab() === 'join'}>
        <SettingsBody
          footerShown
          footer={
            <>
              <SettingsButton
                label={tr('Cancel')}
                tone="quiet"
                disabled={owner.joinBusy()}
                onPress={owner.returnToRoot}
              />
              <SettingsButton
                label={owner.joinBusy() ? tr('Connecting…') : tr('Connect')}
                tone="primary"
                style={{ minWidth: 88 }}
                disabled={!canJoinSubmit()}
                onPress={() => void owner.joinServer()}
              />
            </>
          }
        >
          <If when={owner.joinError() && !owner.confirmingLeave()}>
            <RemoteErrorCallout raw={owner.joinError()} />
          </If>

          <SettingsAnchor id="connect-computer" includes={['join-server']}>
            <SettingsSection
              note={tr(
                'Paste the invitation link from the other computer. A full link fills in everything automatically.',
              )}
            >
              <SettingsInput
                label={tr('Invitation link or code')}
                placeholder={tr('Paste invitation link or code')}
                value={owner.joinInviteLink()}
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
              <If when={owner.joinRole().showSwitch}>
                <SettingsSwitch
                  label={tr('Also share this computer')}
                  description={shareBlocker()?.reason}
                  checked={owner.joinRole().submission === 'host'}
                  disabled={owner.joinRole().switchDisabled}
                  onPress={() => owner.setJoinExposeAsHost(owner.joinRole().submission !== 'host')}
                />
              </If>
              <If when={owner.joinRole().submission === null && owner.status()}>
                <View
                  style={{
                    flexDirection: 'column',
                    paddingHorizontal: settingsInset,
                    paddingVertical: 10,
                    gap: 6,
                  }}
                >
                  <Text
                    style={{
                      ...raBodyTextStyle(),
                      color: resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'warning'),
                    }}
                  >
                    {owner.joinRole().showSwitch
                      ? tr(
                          'This link requires sharing this computer as a host. To connect without sharing, ask for a device invitation link.',
                        )
                      : tr('This link requires sharing this computer as a host.')}
                  </Text>
                  <If when={shareBlocker()}>
                    {(blocker) => (
                      <>
                        <If when={!owner.joinRole().showSwitch}>
                          <Text
                            style={{
                              ...raCaptionTextStyle(),
                              color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                            }}
                          >
                            {blocker().reason}
                          </Text>
                        </If>
                        <SettingsButton
                          label={blocker().label}
                          tone="quiet"
                          style={{ alignSelf: 'flex-start' }}
                          onPress={blocker().onPress}
                        />
                      </>
                    )}
                  </If>
                </View>
              </If>
              <SectionDivider />
              <SettingsRow
                line={false}
                label={tr('More options')}
                trailing={<DisclosureChevron open={moreOptions()} />}
                onPress={() => {
                  animateDisclosure();
                  moreOptions.set(!moreOptions());
                }}
              />
              <If when={moreOptions()}>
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
                <If when={owner.joinRole().submission === 'host'}>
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
            </SettingsSection>
          </SettingsAnchor>

          <If when={externalUrl()}>
            {(url) => (
              <SettingsSection title={tr('Current server')}>
                <SettingsRow
                  line={false}
                  label={url()}
                  strongLabel
                  trailing={
                    <SettingsButton
                      label={tr('Disconnect')}
                      tone="danger"
                      disabled={owner.joinBusy()}
                      onPress={() => owner.requestLeaveServer(hasFleet() ? 'fleet' : 'host')}
                    />
                  }
                />
              </SettingsSection>
            )}
          </If>
        </SettingsBody>
      </If>

      <If when={activeTab() === 'invite'}>
        <SettingsBody>
          <If when={owner.computerInviteError()}>
            <RemoteErrorCallout raw={owner.computerInviteError()} />
          </If>

          <SettingsAnchor id="invite-computer">
            <SettingsSection
              note={tr(
                'Generate a single-use invitation link valid for 1 hour, then paste it in Maka on the other computer.',
              )}
            >
              <SettingsSwitch
                label={tr('Allow invited computer to manage members')}
                checked={owner.builtinInviteControl()}
                disabled={owner.computerInviteBusy()}
                onPress={() => owner.setBuiltinInviteControl(!owner.builtinInviteControl())}
              />
              <SettingsRow
                label={
                  owner.computerInvite()
                    ? tr('Invitation ready (1 hour, single use)')
                    : tr('Computer invitation link')
                }
                trailing={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <If when={owner.computerInvite()}>
                      {(inv) => (
                        <CopyButton
                          owner={owner}
                          name="invite-link"
                          value={inv().inviteUri}
                          label={tr('Copy invitation link')}
                          tone="primary"
                          minWidth={128}
                        />
                      )}
                    </If>
                    <SettingsButton
                      label={
                        owner.computerInviteBusy()
                          ? tr('Generating…')
                          : owner.computerInvite()
                            ? tr('Regenerate')
                            : tr('Generate invitation link')
                      }
                      tone={owner.computerInvite() ? undefined : 'primary'}
                      disabled={owner.computerInviteBusy()}
                      onPress={() => void owner.createBuiltinInvite('host')}
                    />
                  </View>
                }
              />
            </SettingsSection>
          </SettingsAnchor>

          <If when={owner.computerInvite()?.cliCommand}>
            {(cmd) => (
              <SettingsSection>
                <SettingsRow
                  line={false}
                  label={tr('Headless Linux command (CLI)')}
                  trailing={<DisclosureChevron open={showCli()} />}
                  onPress={() => {
                    animateDisclosure();
                    showCli.set(!showCli());
                  }}
                />
                <If when={showCli()}>
                  <SettingsRow
                    label={tr('Run on the remote Linux machine')}
                    detail={
                      <Text
                        style={{
                          ...raCodeTextStyle(),
                          fontSize: FONT_SIZES.small,
                          color: useResolvedTheme().surfaces.group.foregrounds.secondary,
                          userSelect: 'text',
                        }}
                      >
                        {cmd()}
                      </Text>
                    }
                    trailing={
                      <CopyButton
                        owner={owner}
                        name="invite-command"
                        value={cmd()}
                        label={tr('Copy command')}
                        minWidth={104}
                      />
                    }
                  />
                </If>
              </SettingsSection>
            )}
          </If>
        </SettingsBody>
      </If>
    </View>
  );
}

function RemoteAccessAdvancedSubpage({ owner }: Props) {
  const live = () => owner.status();
  const showBuiltinDetails = () => {
    const role = live()?.directoryRole;
    return role === 'builtin' || role === 'none';
  };
  const showManualWs = () => Boolean(live()?.fleet);
  const showExternalUpdates = () => Boolean(live()?.fleet?.serverUrl);

  return (
    <SettingsBody
      footerShown={owner.anyDirty()}
      footer={
        <SettingsFormFooter
          section={tr('Advanced network & server settings')}
          discard={owner.discardAll}
          saveLabel={tr('Save')}
          save={() => void owner.saveAdvancedChanges()}
          canSave={!owner.relayBusy() && !owner.builtinBusy() && !owner.loadError()}
          busy={owner.relayBusy() || owner.builtinBusy()}
        />
      }
    >
      <If when={owner.loadError()}>
        <RemoteErrorCallout raw={owner.loadError()} retry={owner.refresh} />
      </If>
      <If when={owner.relayError()}>
        <RemoteErrorCallout raw={owner.relayError()} />
      </If>
      <If when={owner.builtinError()}>
        <RemoteErrorCallout raw={owner.builtinError()} />
      </If>
      <If
        when={live()}
        else={
          <If when={!owner.loadError()}>
            <SettingsSkeleton padded={false} rows={4} />
          </If>
        }
      >
        <SettingsAnchor
          id="relays"
          includes={[
            'configuration',
            'connection-status',
            'connected-relays',
            'enable-remote-access',
            'relay-only-disable-direct-p2p',
          ]}
        >
          <PublicRelaySection owner={owner} />
        </SettingsAnchor>

        <If when={showBuiltinDetails()}>
          <SettingsAnchor id="builtin-details">
            <SettingsSection title={tr('This computer server settings')}>
              <BuiltinDetails owner={owner} />
            </SettingsSection>
          </SettingsAnchor>
        </If>

        <SettingsAnchor id="model-sharing">
          <SettingsSection title={tr('Model & external agent sharing')}>
            <RemoteModelSharingSection />
          </SettingsSection>
        </SettingsAnchor>

        <If when={showManualWs()}>
          <SettingsAnchor id="manual-websocket">
            <ManualWebSocketSection owner={owner} />
          </SettingsAnchor>
        </If>

        <SettingsAnchor id="host-peer-id" includes={['external-updates']}>
          <SettingsSection title={tr('Identity & server updates')}>
            <SettingsRow
              line={false}
              label={tr('Host Peer ID')}
              description={shortPeerId(live()!.peerId)}
              trailing={<CopyButton owner={owner} name="peer" value={live()!.peerId} />}
            />
            <If when={showExternalUpdates()}>
              <ExternalServerUpdates owner={owner} />
            </If>
            <If when={live()!.fleet?.serverUrl}>
              {(serverUrl) => (
                <SettingsRow
                  label={tr('Connected server')}
                  description={serverUrl()}
                  trailing={
                    <SettingsButton
                      label={tr('Disconnect')}
                      tone="danger"
                      disabled={owner.joinBusy()}
                      onPress={() => owner.requestLeaveServer('fleet')}
                    />
                  }
                />
              )}
            </If>
          </SettingsSection>
        </SettingsAnchor>
      </If>
    </SettingsBody>
  );
}

function PublicRelaySection({ owner }: Props) {
  const host = useHost();
  const live = () => owner.status()!;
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
    <SettingsSection
      title={tr('Internet access (Public relay)')}
      trailing={
        <SettingsButton label={tr('Add relay')} disabled={disabled()} onPress={owner.addRelay} />
      }
    >
      <If when={!live().paths.length}>
        <SettingsRow line={false} label={tr('No relay connected')} tone="muted" />
      </If>
      <Each of={live().paths} key={(path) => path.source}>
        {(path, index) => (
          <SettingsRow
            line={index() > 0}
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
                  ...raCaptionTextStyle(),
                  color:
                    path().status === 'error'
                      ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'danger')
                      : live().roomPaths.includes(path().source)
                        ? resolveSurfaceStatusForeground(useResolvedTheme(), 'group', 'success')
                        : useResolvedTheme().surfaces.group.foregrounds.secondary,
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

      <Each of={draft().relays} key={(r) => r.id}>
        {(relay, index) => (
          <>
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
              placeholder={tr('e.g. {example}', { example: 'https://relay.example.com' })}
              value={relay().url}
              disabled={disabled()}
              error={
                relay().url.trim() && owner.urlError(relay())
                  ? tr('Enter an HTTP or HTTPS relay URL.')
                  : undefined
              }
              action={
                draft().relays.length > 1
                  ? {
                      label: tr('Remove'),
                      disabled: disabled(),
                      onPress: () => owner.removeRelay(relay().id),
                    }
                  : undefined
              }
              change={(url) => owner.editRelay(relay().id, { url })}
            />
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
                index() === 0 ? tr('Optional. Authenticated relays require maka relay.') : undefined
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
          </>
        )}
      </Each>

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
    </SettingsSection>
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
      <SettingsRow
        line={false}
        label={tr('Built-in Maka Server')}
        description={
          live()?.state === 'running'
            ? tr('Running · Same-network QR, web console, and computer invitations')
            : tr('Stopped · Turn on to accept connections on your local network')
        }
        trailing={
          <SettingsSwitchControl
            accessibilityLabel={tr('Built-in Maka Server')}
            checked={Boolean(live()?.config.enabled)}
            disabled={disabled() || owner.builtinDirty()}
            onChange={() => void owner.saveBuiltin(!live()?.config.enabled)}
          />
        }
      />
      <If when={live()?.state === 'running'}>
        <If when={live()?.serverUrl}>
          <SettingsRow
            label={tr('Server URL')}
            description={live()?.serverUrl ?? undefined}
            trailing={<CopyButton owner={owner} name="serverUrl" value={live()!.serverUrl!} />}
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
                <CopyButton owner={owner} name="web" value={live()!.webUrl!} />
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
            trailing={<CopyButton owner={owner} name="pin" value={live()!.certSha256!} />}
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
    </>
  );
}

function ManualWebSocketSection({ owner }: Props) {
  const open = signal(false);
  return (
    <SettingsSection title={tr('Manual connection')}>
      <SettingsRow
        line={false}
        label={tr('Connect computer manually (WebSocket)')}
        trailing={<DisclosureChevron open={open()} />}
        onPress={() => {
          animateDisclosure();
          open.set(!open());
        }}
      />
      <If when={open()}>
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
          placeholder={tr('Optional · e.g. {example}', { example: 'Linux Workstation' })}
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
          label={tr('Direct WebSocket')}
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
