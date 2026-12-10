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

import { cleanup, computed, effect, platform, signal, Text, View } from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import { host as nativeHost } from 'maka/host';
import type { UiDesktopCapability } from '../../../../packages/plugin-sdk/src/workbench.js';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import {
  approvePendingDesktopLease,
  denyPendingDesktopLease,
  desktopLeaseHost,
  restartForDesktopPermission,
  type LeasePermissionGrant,
  type PendingDesktopLeasePrompt,
} from './desktopLeaseHost';
import { requiresOsPermissionGrants } from './desktopLeasePolicy';
import { tr, type MessageKey } from './locale';
import { names, type DesktopGrantState, type DesktopStatus } from './permissionSettingsState';
import { C, bodyTextStyle, captionTextStyle, fontWeights, lineWidth, radius } from './ui';

export function capabilityTitleKey(capability: UiDesktopCapability): MessageKey {
  return capability === 'keyMapping'
    ? 'desktopLeases.keyMapping.title'
    : 'desktopLeases.menuBarItems.title';
}

export function capabilityDescriptionKey(capability: UiDesktopCapability): MessageKey {
  return capability === 'keyMapping'
    ? 'desktopLeases.keyMapping.description'
    : 'desktopLeases.menuBarItems.description';
}

function grantStateLabel(state: DesktopGrantState | undefined): MessageKey {
  if (state === 'effective') return 'Allowed';
  if (state === 'pendingRestart') return 'desktopLeases.permissionPendingRestart';
  return 'permissionSetup.notEnabled';
}

function grantStateColor(state: DesktopGrantState | undefined): string {
  if (state === 'effective') return C.success;
  if (state === 'pendingRestart') return C.warning;
  return C.danger;
}

function DesktopLeasePromptContent(props: {
  prompt: PendingDesktopLeasePrompt;
  openSystemPermissions(): void;
}) {
  const needsOsPermissions = requiresOsPermissionGrants(props.prompt.requiredGrants);
  const isWindowsKeyMapping =
    !needsOsPermissions && platform.os === 'windows' && props.prompt.capability === 'keyMapping';
  const status = signal<DesktopStatus | null>(null);
  const probing = signal(needsOsPermissions);
  const submitting = signal(false);
  const restarting = signal(false);
  const restartError = signal<string | null>(null);
  let alive = true;
  let probeSeq = 0;

  const probePermissions = async () => {
    if (!needsOsPermissions) return;
    const seq = ++probeSeq;
    probing.set(true);
    try {
      const next = (await nativeHost.desktopPermissionSettings()) as DesktopStatus;
      if (alive && seq === probeSeq) {
        status.set(next);
      }
    } catch {
      if (alive && seq === probeSeq) {
        status.set(null);
      }
    } finally {
      if (alive && seq === probeSeq) {
        probing.set(false);
      }
    }
  };

  if (needsOsPermissions) {
    effect(() => {
      void probePermissions();
    });

    if (desktopAvailable) {
      cleanup(
        currentWindow().on('focusChange', ({ focused }) => {
          if (focused) void probePermissions();
        }),
      );
    }
  }
  cleanup(() => {
    alive = false;
  });

  const desktopStatus = computed(() => {
    const current = status();
    return current?.supported ? current : null;
  });

  const grantState = (grant: LeasePermissionGrant): DesktopGrantState | undefined => {
    return desktopStatus()?.[grant];
  };

  const permissionsReady = computed(() => {
    if (!needsOsPermissions) return true;
    const current = desktopStatus();
    if (!current) return false;
    return props.prompt.requiredGrants.every((grant) => current[grant] === 'effective');
  });

  const hasPendingRestart = computed(() => {
    const current = desktopStatus();
    if (!current) return false;
    return props.prompt.requiredGrants.some((grant) => current[grant] === 'pendingRestart');
  });

  const hasMissing = computed(() => {
    const current = desktopStatus();
    if (!current) return true;
    return props.prompt.requiredGrants.some((grant) => current[grant] === 'missing');
  });

  const canRestart = computed(() => Boolean(desktopStatus()?.canRestart));

  const supersededOwner = computed(() => {
    const existing = desktopLeaseHost.activeForCapability(props.prompt.capability);
    if (!existing || existing.owner === props.prompt.owner) return null;
    return existing.pluginName;
  });

  const visibleDetails = props.prompt.details.map((text, index) => ({ text, index }));

  const allow = async () => {
    if (submitting() || probing() || !permissionsReady()) return;
    submitting.set(true);
    try {
      await approvePendingDesktopLease();
    } finally {
      if (alive) submitting.set(false);
    }
  };

  const restartApp = async () => {
    if (restarting() || !canRestart()) return;
    restarting.set(true);
    restartError.set(null);
    try {
      await restartForDesktopPermission();
    } catch {
      if (alive) restartError.set(tr('permissionGuide.restartFailed'));
    } finally {
      if (alive) restarting.set(false);
    }
  };

  return (
    <ModalDialog
      size="form"
      role="alertdialog"
      accessibilityLabel={tr('desktopLeases.dialogTitle', {
        capability: tr(capabilityTitleKey(props.prompt.capability)),
      })}
      onCancel={() => {
        if (!submitting() && !restarting()) denyPendingDesktopLease('userDenied');
      }}
    >
      <DialogHeader
        title={tr('desktopLeases.dialogTitle', {
          capability: tr(capabilityTitleKey(props.prompt.capability)),
        })}
        detail={tr(capabilityDescriptionKey(props.prompt.capability))}
      />

      <View style={{ gap: 12 }}>
        <View
          style={{
            padding: 12,
            gap: 4,
            borderRadius: radius(12),
            backgroundColor: C.cardRaised,
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
          }}
        >
          <Text style={{ ...bodyTextStyle, fontWeight: fontWeights.semibold, color: C.text }}>
            {tr('desktopLeases.dialogIdentity', {
              plugin: props.prompt.pluginName,
              packageId: props.prompt.packageId,
            })}
          </Text>
          <Text style={{ ...captionTextStyle, color: C.muted }}>
            {tr('desktopLeases.requestedAccess')}
          </Text>
          <Text style={{ ...bodyTextStyle, color: C.text }}>{props.prompt.summary}</Text>
          <If when={visibleDetails.length > 0}>
            <View style={{ gap: 2, paddingTop: 4 }}>
              <Each of={visibleDetails} key={(item) => item.index}>
                {(detail) => (
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>{detail().text}</Text>
                )}
              </Each>
            </View>
          </If>
        </View>

        <If when={supersededOwner()}>
          <View
            style={{
              padding: 10,
              borderRadius: radius(10),
              backgroundColor: C.cardRaised,
              borderWidth: lineWidth(),
              borderColor: C.warning,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.warning }}>
              {tr('desktopLeases.supersedeWarning', { plugin: supersededOwner()! })}
            </Text>
          </View>
        </If>

        <If when={needsOsPermissions}>
          <View
            style={{
              padding: 12,
              gap: 6,
              borderRadius: radius(12),
              backgroundColor: C.cardRaised,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          >
            <Text
              style={{ ...captionTextStyle, fontWeight: fontWeights.semibold, color: C.secondary }}
            >
              {tr('desktopLeases.permissionsHeading')}
            </Text>
            <Each of={[...props.prompt.requiredGrants]} key={(grant) => grant}>
              {(grant) => (
                <View class="flex-row items-center justify-between gap-2">
                  <Text style={{ ...captionTextStyle, color: C.text }}>{tr(names[grant()])}</Text>
                  <Text
                    style={{
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                      color: grantStateColor(grantState(grant())),
                    }}
                  >
                    {tr(grantStateLabel(grantState(grant())))}
                  </Text>
                </View>
              )}
            </Each>
            <If when={!probing() && hasPendingRestart() && desktopStatus()}>
              <Text style={{ ...captionTextStyle, color: C.warning, paddingTop: 4 }}>
                {tr(canRestart() ? 'permissionGuide.restartHint' : 'permissionGuide.pending', {
                  application: desktopStatus()!.application,
                })}
              </Text>
            </If>
            <If when={restartError()}>
              <Text style={{ ...captionTextStyle, color: C.danger }}>{restartError()!}</Text>
            </If>
            <If when={!probing() && !permissionsReady()}>
              <View class="flex-row items-center gap-2" style={{ paddingTop: 6 }}>
                <If when={hasPendingRestart() && canRestart() && desktopStatus()}>
                  <SettingsButton
                    label={tr('permissionGuide.restart', {
                      application: desktopStatus()!.application,
                    })}
                    tone="primary"
                    disabled={restarting()}
                    onPress={() => void restartApp()}
                  />
                </If>
                <If
                  when={
                    desktopLeaseHost.canOpenSystemPermissions() &&
                    (!hasPendingRestart() || hasMissing())
                  }
                >
                  <SettingsButton
                    label={tr('desktopLeases.openSystemPermissions')}
                    tone={hasPendingRestart() && canRestart() ? 'quiet' : 'primary'}
                    disabled={restarting()}
                    onPress={() => {
                      denyPendingDesktopLease('permissionRequired');
                      props.openSystemPermissions();
                    }}
                  />
                </If>
                <If when={!hasPendingRestart()}>
                  <SettingsButton
                    label={tr('permissionGuide.recheck')}
                    tone="quiet"
                    onPress={() => void probePermissions()}
                  />
                </If>
              </View>
            </If>
          </View>
        </If>

        <If when={isWindowsKeyMapping}>
          <View
            style={{
              padding: 12,
              gap: 4,
              borderRadius: radius(12),
              backgroundColor: C.cardRaised,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
            }}
          >
            <Text
              style={{ ...captionTextStyle, fontWeight: fontWeights.semibold, color: C.secondary }}
            >
              {tr('desktopLeases.windowsScopeHeading')}
            </Text>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {tr('desktopLeases.windowsScopeNote')}
            </Text>
          </View>
        </If>

        <Text style={{ ...captionTextStyle, color: C.muted }}>
          {tr('desktopLeases.ephemeralNote')}
        </Text>
      </View>

      <DialogFooter>
        <SettingsButton
          label={tr('Deny')}
          tone="quiet"
          disabled={submitting() || restarting()}
          onPress={() => denyPendingDesktopLease('userDenied')}
        />
        <SettingsButton
          label={tr('desktopLeases.allowAction')}
          tone="primary"
          disabled={probing() || submitting() || restarting() || !permissionsReady()}
          onPress={() => void allow()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}

export function DesktopLeaseDialog(props: { openSystemPermissions(): void }) {
  const prompt = () => desktopLeaseHost.pendingPrompt();
  return (
    <Each of={prompt() ? [prompt()!] : []} key={(item) => item.promptId}>
      {(item) => (
        <DesktopLeasePromptContent
          prompt={item()}
          openSystemPermissions={props.openSystemPermissions}
        />
      )}
    </Each>
  );
}
