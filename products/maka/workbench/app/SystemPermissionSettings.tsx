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
  cleanup,
  effect,
  Notifications,
  signal,
  Text,
  untracked,
  View,
  type NotificationPermission,
} from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  SettingsBody,
  SettingsLede,
  SettingsRow,
  SettingsSection,
  SettingsProblem,
  SettingsButton,
} from './SettingsPage';
import { C, captionTextStyle, fontWeights } from './ui';
import { SettingsSkeleton } from './Loading';
import { tr, type MessageKey } from './locale';
import {
  createPermissionSettings,
  names,
  statusLabel,
  type Grant,
  type Subject,
} from './permissionSettingsState';

const notificationStatuses: Record<NotificationPermission, MessageKey> = {
  default: 'Not requested',
  granted: 'Allowed',
  denied: 'Denied',
  unavailable: 'Unavailable',
};

function NotificationPermissionRow({
  owner,
}: {
  owner: ReturnType<typeof createPermissionSettings>;
}) {
  const status = signal<NotificationPermission | null>(null);
  const busy = signal(false);
  const error = signal('');
  async function update(request = false) {
    if (busy() || (request && status() !== 'default')) return;
    busy.set(true);
    error.set('');
    try {
      status.set(await (request ? Notifications.requestPermission() : Notifications.permission()));
    } catch (reason) {
      status.set(null);
      error.set(String(reason));
    } finally {
      busy.set(false);
    }
  }
  const statusText = () => {
    const current = status();
    return tr(current ? notificationStatuses[current] : busy() ? 'Loading…' : 'Unknown');
  };
  effect(() => {
    // The page refreshes desktop status on mount, on focus and from its Refresh button.
    owner.desktop();
    untracked(() => void update());
  });
  return (
    <SettingsRow
      strongLabel
      label={tr('permissionSettings.notifications')}
      description={tr(
        status() === 'denied'
          ? 'permissionSettings.notificationsDenied'
          : 'permissionSettings.notificationsPurpose',
      )}
      detail={
        <If when={error()}>
          <SettingsProblem message={error()} retry={() => void update()} />
        </If>
      }
      trailing={
        <View class="flex-row items-center gap-2">
          <Text
            style={{
              ...captionTextStyle,
              color:
                status() === 'granted' ? C.success : status() === 'denied' ? C.warning : C.muted,
            }}
          >
            {statusText()}
          </Text>
          <If when={status() === 'default'}>
            <SettingsButton
              label={tr('Allow')}
              accessibilityLabel={tr('Allow') + ' · ' + tr('permissionSettings.notifications')}
              tone="primary"
              disabled={busy()}
              onPress={() => void update(true)}
            />
          </If>
        </View>
      }
    />
  );
}

export function SystemPermissionSettings({
  owner,
}: {
  owner: ReturnType<typeof createPermissionSettings>;
}) {
  if (desktopAvailable) {
    cleanup(
      currentWindow().on('focusChange', ({ focused }) => {
        if (focused) void owner.refresh();
      }),
    );
  }
  const desktop = () => {
    const d = owner.desktop();
    return d?.supported ? d : null;
  };
  const host = () => owner.host()?.status;
  const row = (subject: Subject, grant: Grant, purpose: MessageKey) => {
    const file = grant === 'files' || grant === 'disk';
    const value = () =>
      subject === 'host'
        ? host()?.grants.find((g) => g.grant === grant)?.state === 'effective'
        : grant === 'files' || grant === 'disk'
          ? undefined
          : desktop()?.[grant];
    const local = () => subject === 'desktop' || !!owner.host()?.local;
    const pendingHost = () =>
      subject === 'host' &&
      host()?.grants.some((g) => g.grant === grant && g.state === 'pendingHost');
    const blocked = () => value() === 'denied' || value() === 'restricted';
    const showRestart = () =>
      subject === 'desktop' &&
      owner.restartHint() === grant &&
      value() === false &&
      desktop()?.canRestart;
    const requestable = () => value() === false || value() === 'notDetermined';
    return (
      <SettingsRow
        strongLabel
        label={tr(names[grant])}
        description={tr(purpose)}
        detail={
          <>
            <If
              when={subject === 'host' && owner.nextStep() === grant && !value() && !pendingHost()}
            >
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {tr('Open System Settings → Privacy & Security → {permission}.', {
                  permission: tr(names[grant]),
                })}{' '}
                {tr('permissionGuide.switch', { application: host()?.application ?? '' })}
              </Text>
            </If>
            <If when={pendingHost()}>
              <Text style={{ ...captionTextStyle, color: C.warning }}>
                {tr(
                  owner.host()?.local ? 'permissionGuide.pending' : 'permissionGuide.pendingRemote',
                  { application: host()?.application ?? '' },
                )}
              </Text>
            </If>
            <If when={subject === 'desktop' && owner.restartHint() === grant && value() === false}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {tr('permissionGuide.restartHint', { application: desktop()!.application })}
              </Text>
            </If>
          </>
        }
        trailing={
          <View class="flex-row items-center gap-1" style={{ flexShrink: 0 }}>
            <View class="items-end justify-center" style={{ minWidth: 56, minHeight: 32 }}>
              <If when={!pendingHost() && !file && (!local() || !requestable())}>
                <Text
                  style={{
                    ...captionTextStyle,
                    fontWeight: fontWeights.medium,
                    lineHeight: 20,
                    color:
                      value() === true || value() === 'granted'
                        ? C.success
                        : blocked()
                          ? C.warning
                          : C.muted,
                  }}
                >
                  {tr(statusLabel(value()))}
                </Text>
              </If>
              <If when={pendingHost()}>
                <SettingsButton
                  label={tr('permissionGuide.recheck')}
                  disabled={owner.busy()}
                  onPress={() => void owner.refresh()}
                />
              </If>
              <If when={local() && !pendingHost()}>
                <If when={showRestart()}>
                  <SettingsButton
                    label={tr('permissionGuide.restart', { application: desktop()!.application })}
                    disabled={owner.busy()}
                    onPress={() => void owner.act('desktop', 'restart', grant)}
                  />
                </If>
                <If when={!file && requestable() && !showRestart()}>
                  <SettingsButton
                    label={tr('Allow')}
                    accessibilityLabel={tr('Allow') + ' · ' + tr(names[grant])}
                    tone="primary"
                    disabled={owner.busy()}
                    onPress={() => void owner.act(subject, 'request', grant)}
                  />
                </If>
              </If>
            </View>
            <View class="items-end justify-center" style={{ minHeight: 32 }}>
              <If when={local() && !pendingHost()}>
                <SettingsButton
                  label={(file ? tr('permissionSettings.go') : tr('Settings')) + ' ↗'}
                  tone={blocked() ? 'primary' : file ? undefined : 'quiet'}
                  accessibilityLabel={tr('permissionSetup.openSettings', {
                    permission: tr(names[grant]),
                  })}
                  disabled={owner.busy()}
                  onPress={() => void owner.act(subject, 'open', grant)}
                />
              </If>
            </View>
          </View>
        }
      />
    );
  };
  const finder = (subject: Subject) => (
    <SettingsButton
      tone="quiet"
      label={tr('permissionSetup.finder')}
      disabled={owner.busy()}
      onPress={() => void owner.reveal(subject)}
    />
  );
  return (
    <SettingsBody>
      <If when={owner.actionError()}>
        <SettingsProblem message={owner.actionError()} />
      </If>
      <If when={desktopAvailable || owner.desktop()?.supported !== false}>
        <SettingsSection
          titleTag={desktop()?.application}
          title={tr('Desktop features')}
          description={
            <If when={desktop()?.bundlePath}>
              <SettingsLede>{desktop()!.bundlePath!}</SettingsLede>
            </If>
          }
          trailing={<If when={desktop()?.canReveal}>{finder('desktop')}</If>}
        >
          <If when={desktopAvailable}>
            <NotificationPermissionRow owner={owner} />
          </If>
          <If when={owner.desktopError()}>
            <SettingsProblem message={owner.desktopError()} retry={owner.refresh} />
          </If>
          <If when={!owner.desktop() && !owner.desktopError()}>
            <SettingsSkeleton rows={3} />
          </If>
          <If when={desktop()}>
            {row('desktop', 'microphone', 'Use for dictation')}
            {row(
              'desktop',
              'accessibility',
              'Allow Accessibility to snap to the controls inside windows.',
            )}
            {row('desktop', 'screen_recording', 'Take a screenshot')}
          </If>
        </SettingsSection>
      </If>
      <SettingsSection
        titleTag={host()?.application}
        title={tr('Agent computer control')}
        description={
          <>
            <If when={owner.host()?.local === false}>
              <SettingsLede>{tr('Connected to a remote device.')}</SettingsLede>
            </If>
            <If when={host()?.supported}>
              <SettingsLede>{tr('permissionSettings.hostInfo')}</SettingsLede>
            </If>
          </>
        }
        trailing={<If when={owner.host()?.local && host()?.bundlePath}>{finder('host')}</If>}
      >
        <If when={owner.hostError()}>
          <SettingsProblem message={owner.hostError()} retry={owner.refresh} />
        </If>
        <If when={!host() && !owner.hostError()}>
          <SettingsSkeleton rows={2} />
        </If>
        <If when={host()?.supported === false}>
          <SettingsProblem message={tr('permissionSettings.unsupported')} />
        </If>
        <If when={host()?.supported}>
          {row('host', 'accessibility', 'permissionSetup.accessibilityPurpose')}
          {row('host', 'screen_recording', 'permissionSetup.screenPurpose')}
        </If>
      </SettingsSection>
      <If when={desktop()}>
        <SettingsSection
          title={tr('File access')}
          description={<SettingsLede>{tr('permissionSettings.filesInfo')}</SettingsLede>}
        >
          {row('desktop', 'files', 'Desktop, Documents and Downloads')}
          {row('desktop', 'disk', 'Access protected data when a task requires it.')}
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}
