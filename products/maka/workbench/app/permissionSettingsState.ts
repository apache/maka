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

import { signal, type NotificationPermission } from 'nsh';
import type { Output } from './host';
import { tr, type MessageKey } from './locale';

export type Grant =
  | 'notifications'
  | 'microphone'
  | 'screen_recording'
  | 'accessibility'
  | 'input_monitoring'
  | 'disk'
  | 'files';
type Microphone = 'granted' | 'denied' | 'notDetermined' | 'restricted' | 'unknown';
export type DesktopGrantState = 'missing' | 'effective' | 'pendingRestart';
export type DesktopStatus =
  | { supported: false }
  | {
      supported: true;
      application: string;
      canReveal: boolean;
      bundlePath?: string | null;
      canRestart: boolean;
      microphone: Microphone;
      accessibility: DesktopGrantState;
      screen_recording: DesktopGrantState;
      input_monitoring: DesktopGrantState;
    };
export type HostStatus = { local: boolean; status: Output<'agent', 'hostPermissions'> };
export type Subject = 'desktop' | 'host';
type Action = 'open' | 'request' | 'restart' | 'end';
type GuidedGrant = 'accessibility' | 'screen_recording' | 'input_monitoring';
export type Observation = HostStatus['status']['grants'][number]['state'] | DesktopGrantState;
interface Client {
  cancelMicrophoneRequest(): void;
  observePermissionSetting(subject: Subject, grant: GuidedGrant): Promise<Observation | null>;
  desktopPermissionSettings(): Promise<DesktopStatus>;
  hostPermissionSettings(): Promise<HostStatus>;
  revealPermissionApplication(host: boolean): Promise<void>;
  performPermissionSetting(subject: Subject, action: Action, grant: Grant): Promise<void>;
}
export const names: Record<Grant, MessageKey> = {
  notifications: 'permissionSettings.notifications',
  microphone: 'Microphone',
  accessibility: 'Accessibility',
  screen_recording: 'Screen & System Audio Recording',
  input_monitoring: 'Input Monitoring',
  files: 'Files and folders',
  disk: 'Full disk access',
};

const notificationStatuses: Record<NotificationPermission, MessageKey> = {
  default: 'Not requested',
  granted: 'Allowed',
  denied: 'Denied',
  unavailable: 'Unavailable',
};
export function statusLabel(state: Microphone | boolean | undefined) {
  switch (state) {
    case true:
    case 'granted':
      return 'Allowed';
    case false:
      return 'permissionSetup.notEnabled';
    case 'restricted':
      return 'Restricted';
    case 'notDetermined':
      return 'Not requested';
    case 'denied':
      return 'Denied';
    default:
      return 'Unknown';
  }
}
export function createPermissionSettings(client: Client) {
  const desktop = signal<DesktopStatus | null>(null);
  const host = signal<HostStatus | null>(null);
  const desktopError = signal('');
  const hostError = signal('');
  const actionError = signal('');
  const busy = signal(false);
  const nextStep = signal<Grant | null>(null);
  const requested = signal<ReadonlySet<string>>(new Set());
  const attempted = (subject: Subject, grant: Grant) => requested().has(subject + '/' + grant);
  async function reveal(subject: Subject) {
    if (!active || busy() || (subject === 'host' && !host()?.local)) return;
    const token = generation;
    busy.set(true);
    actionError.set('');
    try {
      await client.revealPermissionApplication(subject === 'host');
    } catch (e) {
      if (token === generation) actionError.set(String(e));
    } finally {
      if (token === generation) busy.set(false);
    }
  }
  let microphonePending = false;
  let active = false;
  let generation = 0;
  let observation = 0;
  let refreshing = false;
  let guide: {
    subject: Subject;
    grant: GuidedGrant;
    awaitingGrant: boolean;
  } | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let ending: Promise<void> | undefined;
  function stopGuide() {
    clearTimeout(timer);
    const previous = guide;
    guide = null;
    if (previous) {
      const release = client
        .performPermissionSetting(previous.subject, 'end', previous.grant)
        .catch((error) => console.warn('Could not close the permission guide', error));
      ending = release;
      void release.then(() => {
        if (ending === release) ending = undefined;
      });
    }
  }
  function poll(target: NonNullable<typeof guide>, attempt = 0) {
    const again = () => {
      if (attempt < 33) poll(target, attempt + 1);
      else stopGuide();
    };
    timer = setTimeout(
      async () => {
        if (target !== guide || !active) return;
        if (refreshing) return again();
        const version = observation;
        try {
          const state = await client.observePermissionSetting(target.subject, target.grant);
          if (target !== guide) return;
          if (version !== observation) return again();
          if (!state) {
            stopGuide();
            return;
          }
          if (target.subject === 'desktop') {
            const d = desktop();
            if (
              d?.supported &&
              (state === 'missing' || state === 'effective' || state === 'pendingRestart')
            ) {
              desktop.set({ ...d, [target.grant]: state });
            }
          } else {
            const h = host();
            if (!h?.local) {
              stopGuide();
              return;
            }
            if (state === 'missing' || state === 'effective' || state === 'pendingHost') {
              host.set({
                ...h,
                status: {
                  ...h.status,
                  grants: h.status.grants.map((g) =>
                    g.grant === target.grant ? { ...g, state } : g,
                  ),
                },
              });
            }
          }
          if (
            target.awaitingGrant &&
            (state === 'effective' || state === 'pendingRestart' || state === 'pendingHost')
          ) {
            stopGuide();
            return;
          }
          again();
        } catch (e) {
          if (target === guide) {
            if (version !== observation) return again();
            const message = String(e);
            const sectionError = target.subject === 'desktop' ? desktopError() : hostError();
            if (sectionError !== message) actionError.set(message);
            stopGuide();
          }
        }
      },
      attempt < 4 ? 500 : 1250,
    );
  }
  async function refresh() {
    if (!active) return;
    const token = ++observation;
    refreshing = true;
    async function read<T>(
      query: () => Promise<T>,
      store: (v: T | null) => void,
      error: (s: string) => void,
    ) {
      try {
        const value = await query();
        if (token === observation) {
          store(value);
          error('');
        }
      } catch (e) {
        if (token === observation) {
          const message = String(e);
          store(null);
          error(message);
          if (actionError() === message) actionError.set('');
        }
      }
    }
    await Promise.all([
      read(
        client.desktopPermissionSettings,
        (v) => desktop.set(v),
        (e) => desktopError.set(e),
      ),
      read(
        client.hostPermissionSettings,
        (v) => host.set(v),
        (e) => hostError.set(e),
      ),
    ]);
    if (token !== observation) return;
    refreshing = false;
    const d = desktop();
    if (
      guide?.subject === 'host' &&
      (!host()?.local ||
        (guide.awaitingGrant &&
          host()?.status.grants.some(
            (g) =>
              g.grant === guide?.grant && (g.state === 'effective' || g.state === 'pendingHost'),
          )))
    )
      stopGuide();
    if (
      guide?.subject === 'desktop' &&
      guide.awaitingGrant &&
      d?.supported &&
      (d[guide.grant] === 'effective' || d[guide.grant] === 'pendingRestart')
    )
      stopGuide();
  }
  async function act(subject: Subject, action: Action, grant: Grant) {
    if (!active || busy() || (subject === 'host' && !host()?.local)) return;
    if (action === 'request' && attempted(subject, grant)) return;
    if (grant === 'notifications' && (subject !== 'desktop' || action !== 'open')) return;
    const d = desktop();
    if (subject === 'desktop' && !d?.supported) return;
    if (
      action === 'restart' &&
      (subject !== 'desktop' ||
        !d?.supported ||
        !d.canRestart ||
        (grant !== 'accessibility' &&
          grant !== 'screen_recording' &&
          grant !== 'input_monitoring') ||
        d[grant] !== 'pendingRestart')
    )
      return;
    if (action === 'open' || action === 'request') {
      nextStep.set(null);
      stopGuide();
      if (
        grant === 'screen_recording' ||
        grant === 'accessibility' ||
        grant === 'input_monitoring'
      ) {
        const effective =
          subject === 'desktop'
            ? d?.supported && d[grant] === 'effective'
            : host()?.status.grants.find((g) => g.grant === grant)?.state === 'effective';
        guide = {
          subject,
          grant,
          awaitingGrant: effective === false,
        };
      }
    }
    const token = generation;
    busy.set(true);
    actionError.set('');
    try {
      if (ending) {
        await ending;
        if (token !== generation) return;
      }
      microphonePending = subject === 'desktop' && action === 'request' && grant === 'microphone';
      await client.performPermissionSetting(subject, action, grant);
      if (token !== generation) return;
      if (action === 'request' && guide) {
        requested.set(new Set(requested()).add(subject + '/' + grant));
        if (subject === 'host') nextStep.set(grant);
      }
      if (guide && (action === 'open' || action === 'request')) poll(guide);
    } catch (e) {
      if (token === generation && (action === 'open' || action === 'request')) stopGuide();
      if (token === generation)
        actionError.set(
          action === 'open'
            ? grant === 'notifications'
              ? tr('Open System Settings → Notifications.')
              : tr('Open System Settings → Privacy & Security → {permission}.', {
                  permission: tr(names[grant]),
                })
            : action === 'restart'
              ? tr('permissionGuide.restartFailed')
              : String(e),
        );
    } finally {
      if (token === generation) {
        microphonePending = false;
        busy.set(false);
        await refresh();
      }
    }
  }
  return {
    desktop,
    reveal,
    nextStep,
    attempted,
    host,
    desktopError,
    hostError,
    actionError,
    busy,
    refresh,
    act,
    activate() {
      active = true;
      void refresh();
    },
    deactivate() {
      active = false;
      requested.set(new Set());
      if (microphonePending) client.cancelMicrophoneRequest();
      microphonePending = false;
      nextStep.set(null);
      stopGuide();
      generation++;
      observation++;
      refreshing = false;
      desktop.set(null);
      host.set(null);
      busy.set(false);
      actionError.set('');
      desktopError.set('');
      hostError.set('');
    },
    back: () => false,
    navigation: () => 'system-permissions',
  };
}

interface NotificationClient {
  permission(): Promise<NotificationPermission>;
  requestPermission(): Promise<NotificationPermission>;
}

export function createNotificationPermissionRow(
  owner: ReturnType<typeof createPermissionSettings>,
  notifications: NotificationClient,
) {
  const status = signal<NotificationPermission | null>(null);
  const busy = signal(false);
  const error = signal('');
  async function update(request = false) {
    if (busy() || (request && (owner.busy() || status() !== 'default'))) return;
    busy.set(true);
    error.set('');
    try {
      status.set(await (request ? notifications.requestPermission() : notifications.permission()));
    } catch (reason) {
      status.set(null);
      error.set(String(reason));
    } finally {
      busy.set(false);
    }
  }
  const requestable = () => status() === 'default';
  const blocked = () => status() === 'denied';
  const canOpenSettings = () => !!owner.desktop()?.supported;
  const disabled = () => busy() || owner.busy();
  return {
    status,
    busy,
    error,
    update,
    requestable,
    blocked,
    canOpenSettings,
    disabled,
    descriptionKey: (): MessageKey =>
      blocked()
        ? 'permissionSettings.notificationsDenied'
        : 'permissionSettings.notificationsPurpose',
    statusKey: (): MessageKey => {
      const current = status();
      return current ? notificationStatuses[current] : busy() ? 'Loading…' : 'Unknown';
    },
    settingsTone: (): 'primary' | 'quiet' => (blocked() ? 'primary' : 'quiet'),
    openSettings: () => {
      if (busy()) return Promise.resolve();
      return owner.act('desktop', 'open', 'notifications');
    },
  };
}
