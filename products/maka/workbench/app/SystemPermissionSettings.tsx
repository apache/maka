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
  computed,
  effect,
  Notifications,
  signal,
  Storage,
  Text,
  untracked,
  View,
} from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  RowLine,
  SettingsBody,
  SettingsLede,
  SettingsRow,
  SettingsSection,
  SettingsProblem,
  SettingsButton,
  SettingsSwitch,
} from './SettingsPage';
import { capabilityTitleKey } from './DesktopLeaseDialog';
import { desktopLeaseHost, type ActiveDesktopLease } from './desktopLeaseHost';
import {
  FONT_WEIGHTS,
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { SettingsSkeleton } from './Loading';
import { tr, type MessageKey } from './locale';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import {
  createNotificationPermissionRow,
  createPermissionSettings,
  names,
  statusLabel,
  type Grant,
  type Subject,
} from './permissionSettingsState';
import {
  AUTO_COPY_APP_PATH_STORAGE_KEY,
  parseAutoCopyAppPathPreference,
  permissionBundlePath,
} from './systemPermissionsCore';

function NotificationPermissionRow({
  owner,
  onOpenSettings,
}: {
  owner: ReturnType<typeof createPermissionSettings>;
  onOpenSettings(): void;
}) {
  const theme = () => useResolvedTheme();
  const row = createNotificationPermissionRow(owner, Notifications);
  effect(() => {
    // The page refreshes desktop status on mount, on focus and from its Refresh button.
    owner.desktop();
    untracked(() => void row.update());
  });
  return (
    <SettingsRow
      strongLabel
      label={tr('permissionSettings.notifications')}
      description={tr(row.descriptionKey())}
      detail={
        <If when={row.error()}>
          <SettingsProblem message={row.error()} retry={() => void row.update()} />
        </If>
      }
      trailing={
        <View class="flex-row items-center gap-1" style={{ flexShrink: 0 }}>
          <View class="items-end justify-center" style={{ minWidth: 56, minHeight: 32 }}>
            <If when={!row.requestable()}>
              <Text
                style={{
                  fontSize: theme().typography.fontSizes.secondary,
                  lineHeight: proportionalLineHeight(
                    theme().typography.fontSizes.secondary,
                    theme().terminal,
                  ),
                  fontWeight: FONT_WEIGHTS.medium,
                  color:
                    row.status() === 'granted'
                      ? resolveSurfaceStatusForeground(theme(), 'group', 'success')
                      : row.blocked()
                        ? resolveSurfaceStatusForeground(theme(), 'group', 'warning')
                        : theme().surfaces.group.foregrounds.muted,
                }}
              >
                {tr(row.statusKey())}
              </Text>
            </If>
            <If when={row.requestable()}>
              <SettingsButton
                label={tr('Allow')}
                accessibilityLabel={tr('Allow') + ' · ' + tr('permissionSettings.notifications')}
                tone="primary"
                disabled={row.disabled()}
                onPress={() => void row.update(true)}
              />
            </If>
          </View>
          <If when={row.canOpenSettings()}>
            <View class="items-end justify-center" style={{ minHeight: 32 }}>
              <SettingsButton
                label={tr('Settings') + ' ↗'}
                tone={row.settingsTone()}
                accessibilityLabel={tr('permissionSetup.openSettings', {
                  permission: tr('permissionSettings.notifications'),
                })}
                disabled={row.disabled()}
                onPress={() => {
                  if (!row.disabled()) onOpenSettings();
                  void row.openSettings();
                }}
              />
            </View>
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
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: theme().typography.fontSizes.secondary,
    lineHeight: proportionalLineHeight(theme().typography.fontSizes.secondary, theme().terminal),
  });
  const copiedSubject = signal<Subject | null>(null);
  const autoCopyAppPath = signal(false);
  const autoCopyError = signal('');
  let alive = true;
  let copyGeneration = 0;
  let copyResetTimer: ReturnType<typeof setTimeout> | null = null;
  let autoCopyDirty = false;
  let autoCopySaving: Promise<void> = Promise.resolve();

  const clearCopyReset = () => {
    if (copyResetTimer !== null) {
      clearTimeout(copyResetTimer);
      copyResetTimer = null;
    }
  };
  cleanup(() => {
    alive = false;
    copyGeneration++;
    clearCopyReset();
  });

  void Storage.getItem(AUTO_COPY_APP_PATH_STORAGE_KEY)
    .then((raw) => {
      if (!alive || autoCopyDirty) return;
      autoCopyAppPath.set(parseAutoCopyAppPathPreference(raw));
      autoCopyError.set('');
    })
    .catch((reason) => {
      if (!alive || autoCopyDirty) return;
      console.warn('Could not read auto-copy app path preference', reason);
      autoCopyError.set(String(reason));
    });

  const setAutoCopyAppPath = (next: boolean) => {
    autoCopyDirty = true;
    autoCopyAppPath.set(next);
    autoCopyError.set('');
    const save = autoCopySaving
      .then(() => Storage.setItem(AUTO_COPY_APP_PATH_STORAGE_KEY, next ? 'true' : 'false'))
      .catch((reason) => {
        if (!alive) return;
        console.warn('Could not persist auto-copy app path preference', reason);
        if (autoCopySaving === save) autoCopyError.set(String(reason));
      });
    autoCopySaving = save;
  };

  const copyBundlePath = async (subject: Subject, path: string | null) => {
    if (!alive || !path) return;
    const token = ++copyGeneration;
    try {
      await writeClipboardText(path);
      if (!alive || token !== copyGeneration) return;
      clearCopyReset();
      copiedSubject.set(subject);
      copyResetTimer = setTimeout(() => {
        copyResetTimer = null;
        if (alive && token === copyGeneration) copiedSubject.set(null);
      }, 1500);
    } catch (reason) {
      if (alive && token === copyGeneration) {
        clearCopyReset();
        copiedSubject.set(null);
        reportClipboardError(reason);
      }
    }
  };

  const desktop = () => {
    const d = owner.desktop();
    return d?.supported ? d : null;
  };
  const host = () => owner.host()?.status;
  const desktopBundlePath = computed(() =>
    permissionBundlePath('desktop', owner.desktop(), owner.host()),
  );
  const hostBundlePath = computed(() =>
    permissionBundlePath('host', owner.desktop(), owner.host()),
  );
  const hasCopyablePath = computed(() => Boolean(desktopBundlePath() || hostBundlePath()));
  const maybeAutoCopy = (subject: Subject) => {
    if (!autoCopyAppPath()) return;
    const path = subject === 'desktop' ? desktopBundlePath() : hostBundlePath();
    if (path) void copyBundlePath(subject, path);
  };
  const autoCopySwitch = () => (
    <SettingsSwitch
      label={tr('permissionSettings.autoCopyPath')}
      description={tr('permissionSettings.autoCopyPathDescription')}
      detail={
        <If when={autoCopyError()}>
          <SettingsProblem message={autoCopyError()} />
        </If>
      }
      checked={autoCopyAppPath()}
      onPress={() => setAutoCopyAppPath(!autoCopyAppPath())}
    />
  );
  const row = (subject: Subject, grant: Exclude<Grant, 'notifications'>, purpose: MessageKey) => {
    const file = grant === 'files' || grant === 'disk';
    const desktopState = () =>
      subject === 'desktop' &&
      (grant === 'accessibility' || grant === 'screen_recording' || grant === 'input_monitoring')
        ? desktop()?.[grant]
        : undefined;
    const value = () =>
      subject === 'host'
        ? host()?.grants.find((g) => g.grant === grant)?.state === 'effective'
        : grant === 'files' || grant === 'disk'
          ? undefined
          : grant === 'microphone'
            ? desktop()?.microphone
            : desktopState() === 'effective';
    const local = () => subject === 'desktop' || !!owner.host()?.local;
    const pendingHost = () =>
      subject === 'host' &&
      host()?.grants.some((g) => g.grant === grant && g.state === 'pendingHost');
    const pendingDesktop = () => desktopState() === 'pendingRestart';
    const pending = () => pendingHost() || pendingDesktop();
    const blocked = () => value() === 'denied' || value() === 'restricted';
    const showRestart = () => pendingDesktop() && !!desktop()?.canRestart;
    const settingsOnly = () => value() === false && owner.attempted(subject, grant);
    const requestable = () => (value() === false && !settingsOnly()) || value() === 'notDetermined';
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
              <Text
                style={{
                  ...captionStyle(),
                  color: theme().surfaces.group.foregrounds.secondary,
                }}
              >
                {tr('Open System Settings → Privacy & Security → {permission}.', {
                  permission: tr(names[grant]),
                })}{' '}
                {tr('permissionGuide.switch', { application: host()?.application ?? '' })}
              </Text>
            </If>
            <If when={pendingHost()}>
              <Text
                style={{
                  ...captionStyle(),
                  color: resolveSurfaceStatusForeground(theme(), 'group', 'warning'),
                }}
              >
                {tr(
                  owner.host()?.local ? 'permissionGuide.pending' : 'permissionGuide.pendingRemote',
                  { application: host()?.application ?? '' },
                )}
              </Text>
            </If>
            <If when={pendingDesktop()}>
              <Text
                style={{
                  ...captionStyle(),
                  color: resolveSurfaceStatusForeground(theme(), 'group', 'warning'),
                }}
              >
                {tr(
                  desktop()?.canRestart ? 'permissionGuide.restartHint' : 'permissionGuide.pending',
                  {
                    application: desktop()!.application,
                  },
                )}
              </Text>
            </If>
          </>
        }
        trailing={
          <View class="flex-row items-center gap-1" style={{ flexShrink: 0 }}>
            <View class="items-end justify-center" style={{ minWidth: 56, minHeight: 32 }}>
              <If when={!pending() && !file && (!local() || !requestable())}>
                <Text
                  style={{
                    ...captionStyle(),
                    fontWeight: FONT_WEIGHTS.medium,
                    color:
                      value() === true || value() === 'granted'
                        ? resolveSurfaceStatusForeground(theme(), 'group', 'success')
                        : blocked()
                          ? resolveSurfaceStatusForeground(theme(), 'group', 'warning')
                          : theme().surfaces.group.foregrounds.muted,
                  }}
                >
                  {tr(statusLabel(value()))}
                </Text>
              </If>
              <If when={pendingHost() || (pendingDesktop() && !showRestart())}>
                <SettingsButton
                  label={tr('permissionGuide.recheck')}
                  disabled={owner.busy()}
                  onPress={() => void owner.refresh()}
                />
              </If>
              <If when={showRestart()}>
                <SettingsButton
                  label={tr('permissionGuide.restart', { application: desktop()!.application })}
                  disabled={owner.busy()}
                  onPress={() => void owner.act('desktop', 'restart', grant)}
                />
              </If>
              <If when={local() && !pending() && !file && requestable()}>
                <SettingsButton
                  label={tr('Allow')}
                  accessibilityLabel={tr('Allow') + ' · ' + tr(names[grant])}
                  tone="primary"
                  disabled={owner.busy()}
                  onPress={() => void owner.act(subject, 'request', grant)}
                />
              </If>
            </View>
            <View class="items-end justify-center" style={{ minHeight: 32 }}>
              <If when={local() && !pending()}>
                <SettingsButton
                  label={(file ? tr('permissionSettings.go') : tr('Settings')) + ' ↗'}
                  tone={blocked() || settingsOnly() ? 'primary' : file ? undefined : 'quiet'}
                  accessibilityLabel={tr('permissionSetup.openSettings', {
                    permission: tr(names[grant]),
                  })}
                  disabled={owner.busy()}
                  onPress={() => {
                    if (!owner.busy()) maybeAutoCopy(subject);
                    void owner.act(subject, 'open', grant);
                  }}
                />
              </If>
            </View>
          </View>
        }
      />
    );
  };
  const copyPath = (subject: Subject, path: () => string | null, sectionTitle: MessageKey) => (
    <SettingsButton
      tone="quiet"
      icon={copiedSubject() === subject ? 'check' : 'copy'}
      label={copiedSubject() === subject ? tr('Copied') : tr('permissionSettings.copyPath')}
      accessibilityLabel={
        (copiedSubject() === subject ? tr('Copied') : tr('permissionSettings.copyPath')) +
        ' · ' +
        tr(sectionTitle)
      }
      onPress={() => void copyBundlePath(subject, path())}
    />
  );
  const finder = (subject: Subject) => (
    <SettingsButton
      tone="quiet"
      label={tr('permissionSetup.finder')}
      disabled={owner.busy()}
      onPress={() => void owner.reveal(subject)}
    />
  );
  const showDesktopFinder = computed(() => Boolean(desktop()?.canReveal));
  const showHostFinder = computed(() => Boolean(owner.host()?.local && host()?.bundlePath));
  const showInputMonitoring = computed(() => {
    const state = desktop()?.input_monitoring;
    if (!state) return false;
    return state !== 'missing' || desktopLeaseHost.hasDeclaredCapability('keyMapping');
  });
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
            <If when={desktopBundlePath()}>
              <SettingsLede>{desktopBundlePath()!}</SettingsLede>
            </If>
          }
          trailing={
            desktopBundlePath() || showDesktopFinder() ? (
              <>
                <If when={desktopBundlePath()}>
                  {copyPath('desktop', desktopBundlePath, 'Desktop features')}
                </If>
                <If when={showDesktopFinder()}>{finder('desktop')}</If>
              </>
            ) : undefined
          }
        >
          <If when={desktopAvailable}>
            <NotificationPermissionRow
              owner={owner}
              onOpenSettings={() => maybeAutoCopy('desktop')}
            />
          </If>
          <If when={owner.desktopError()}>
            <View style={{ paddingVertical: 8 }}>
              <RowLine />
              <SettingsProblem
                message={owner.desktopError()}
                retry={owner.refresh}
                surface="group"
              />
            </View>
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
            <If when={showInputMonitoring()}>
              {row('desktop', 'input_monitoring', 'permissionSettings.inputMonitoringPurpose')}
            </If>
            <If when={hasCopyablePath()}>{autoCopySwitch()}</If>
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
        trailing={
          hostBundlePath() || showHostFinder() ? (
            <>
              <If when={hostBundlePath()}>
                {copyPath('host', hostBundlePath, 'Agent computer control')}
              </If>
              <If when={showHostFinder()}>{finder('host')}</If>
            </>
          ) : undefined
        }
      >
        <If when={owner.hostError()}>
          <SettingsProblem message={owner.hostError()} retry={owner.refresh} surface="group" />
        </If>
        <If when={!host() && !owner.hostError()}>
          <SettingsSkeleton rows={2} />
        </If>
        <If when={host()?.supported === false}>
          <SettingsProblem message={tr('permissionSettings.unsupported')} surface="group" />
        </If>
        <If when={host()?.supported}>
          {row('host', 'accessibility', 'permissionSetup.accessibilityPurpose')}
          {row('host', 'screen_recording', 'permissionSetup.screenPurpose')}
          <If when={!desktop() && hostBundlePath()}>{autoCopySwitch()}</If>
        </If>
      </SettingsSection>
      <If when={desktop()}>
        <SettingsSection
          title={tr('File access')}
          description={
            <>
              <SettingsLede>{tr('permissionSettings.filesInfo')}</SettingsLede>
              <SettingsLede>
                {tr('permissionSettings.filesReadd', { application: desktop()!.application })}
              </SettingsLede>
            </>
          }
        >
          {row('desktop', 'files', 'Desktop, Documents and Downloads')}
          {row('desktop', 'disk', 'Access protected data when a task requires it.')}
        </SettingsSection>
      </If>
      <If when={desktopLeaseHost.activeLeases().length > 0}>
        <SettingsSection title={tr('Active plugin desktop access')}>
          <Each<ActiveDesktopLease>
            of={desktopLeaseHost.activeLeases()}
            key={(lease) => lease.leaseId}
          >
            {(lease) => (
              <SettingsRow
                strongLabel
                label={`${lease().pluginName} · ${tr(capabilityTitleKey(lease().capability))}`}
                description={lease().summary}
                trailing={
                  <SettingsButton
                    label={tr('Revoke')}
                    tone="danger"
                    onPress={() => void desktopLeaseHost.revoke(lease().leaseId)}
                  />
                }
              />
            )}
          </Each>
        </SettingsSection>
      </If>
    </SettingsBody>
  );
}
