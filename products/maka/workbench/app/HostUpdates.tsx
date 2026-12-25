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

import { Scroll, Text, effect, signal } from 'nsh';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog, useModalOpen } from './ModalDialog';
import { tr } from './locale';
import {
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
} from './SettingsPage';
import { C, captionTextStyle } from './ui';

type UpdateTarget = { deploymentId: string; configRevision: number; policyRevision: number };
type UpdatePolicy = 'manual' | 'nightly';
export type HostUpdateStatus = {
  target: UpdateTarget;
  policy: UpdatePolicy;
  currentVersion: string;
  availableVersion: string | null;
  phase: 'idle' | 'waiting' | 'updating' | 'failed';
  lastError: string | null;
  activeCalls: number;
  nightlySupported: boolean;
  canCancel: boolean;
};
export type HostUpdateRequest =
  | { kind: 'status' | 'check' }
  | { kind: 'apply'; target: UpdateTarget; version: string; whenIdle: boolean }
  | { kind: 'cancel'; target: UpdateTarget }
  | { kind: 'setPolicy'; target: UpdateTarget; policy: UpdatePolicy };

function desktopDisconnected(cause: unknown) {
  const message = cause instanceof Error ? cause.message : cause;
  return (
    message === 'Selected Host disconnected' ||
    message === 'Application channel ended before a complete frame'
  );
}

export function HostUpdates({
  name,
  rootId,
  send,
  disconnected = desktopDisconnected,
  close,
}: {
  name: string;
  rootId: string;
  send(request: HostUpdateRequest, deploymentId: string | null): Promise<HostUpdateStatus>;
  disconnected?(cause: unknown): boolean;
  close(): void;
}) {
  const status = signal<HostUpdateStatus | null>(null);
  const operation = signal<HostUpdateRequest['kind'] | null>(null);
  const busy = () => operation() !== null;
  const error = signal('');
  const confirming = signal<Extract<HostUpdateRequest, { kind: 'apply' }> | null>(null);
  const message = signal('');
  const reconnecting = signal(false);
  let deploymentId: string | null = null;
  let expected: string | null = null;
  const pending = () =>
    reconnecting() || status()?.phase === 'updating' || status()?.phase === 'waiting';
  const run = async (request: HostUpdateRequest) => {
    if (busy()) return;
    operation.set(request.kind);
    error.set('');
    message.set('');
    confirming.set(null);
    if (request.kind === 'apply') expected = request.version;
    try {
      const result = await send(request, deploymentId);
      if (deploymentId !== null && deploymentId !== result.target.deploymentId) {
        throw new Error('Selected Host deployment changed');
      }
      deploymentId = result.target.deploymentId;
      reconnecting.set(false);
      status.set(result);
      if (request.kind === 'cancel' || result.phase === 'failed') expected = null;
      if (result.phase === 'idle' && expected) {
        if (result.currentVersion === expected) {
          message.set(tr('Updated to {version}', { version: expected }));
        } else {
          error.set(
            tr('Failed') + ' · ' + tr('Version {version}', { version: result.currentVersion }),
          );
        }
        expected = null;
      } else if (request.kind === 'check' && !result.availableVersion) {
        message.set(tr('Already up to date.'));
      }
    } catch (cause) {
      if (
        (request.kind === 'apply' || (request.kind === 'status' && pending())) &&
        disconnected(cause)
      ) {
        reconnecting.set(true);
        return;
      }
      expected = null;
      reconnecting.set(false);
      status.set(null);
      error.set(String(cause));
    } finally {
      operation.set(null);
    }
  };
  const modal = useModalOpen(close);
  const refresh = () => {
    if (modal.open()) void run({ kind: 'status' });
  };
  const cancel = () => {
    if (!modal.open()) return;
    if (confirming()) confirming.set(null);
    else modal.dismiss();
  };
  effect(() => {
    if (busy() || !pending()) return;
    const timer = setTimeout(refresh, 3000);
    return () => clearTimeout(timer);
  });
  const phase = () => {
    if (reconnecting()) return tr('Reconnecting…');
    if (operation() === 'check') return tr('Checking for updates…');
    if (operation() === 'apply') return tr('Updating…');
    switch (status()?.phase) {
      case 'waiting':
        return tr('Waiting for this Host to become idle');
      case 'updating':
        return tr('Updating…');
      case 'failed':
        return tr('Failed');
      case 'idle':
        return message() || undefined;
    }
  };
  return (
    <ModalDialog
      open={modal.open()}
      size="form"
      dismissOnBackdrop={!confirming()}
      accessibilityLabel={tr('Update {name}', { name: name })}
      onOpen={refresh}
      onCancel={cancel}
      onClose={modal.onClose}
    >
      <DialogHeader
        title={name}
        detail={rootId.slice(0, 8) + '…' + rootId.slice(-4)}
        trailing={
          <If when={!confirming()}>
            <DialogClose onPress={modal.dismiss} />
          </If>
        }
      />
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <If when={error()}>
          <SettingsProblem message={error()} />
        </If>
        <If when={busy() && !status()}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Loading…')}</Text>
        </If>
        <If when={status()}>
          {(current) => (
            <SettingsSection>
              <SettingsRow
                line={false}
                label={tr('Version {version}', { version: current().currentVersion })}
                description={[
                  tr('Active calls: {count}', { count: current().activeCalls }),
                  phase(),
                ]
                  .filter(Boolean)
                  .join(' · ')}
              />
              <If when={current().lastError}>
                {(message) => <SettingsProblem message={message()} />}
              </If>
              <If
                when={
                  !confirming() && (current().nightlySupported || current().policy === 'nightly')
                }
              >
                <SettingsSwitch
                  label={tr('Automatically install nightly updates')}
                  checked={current().policy === 'nightly'}
                  disabled={!modal.open() || busy() || pending()}
                  onPress={() => {
                    if (!modal.open()) return;
                    void run({
                      kind: 'setPolicy',
                      target: current().target,
                      policy: current().policy === 'manual' ? 'nightly' : 'manual',
                    });
                  }}
                />
              </If>
              <If when={current().availableVersion}>
                {(version) => (
                  <SettingsRow
                    label={tr('Version {version}', { version: version() })}
                    trailing={
                      <If when={!confirming() && !current().canCancel && !pending()}>
                        <SettingsButton
                          label={tr('Update')}
                          tone="primary"
                          disabled={!modal.open() || busy()}
                          onPress={() => {
                            if (!modal.open()) return;
                            confirming.set({
                              kind: 'apply',
                              target: current().target,
                              version: version(),
                              whenIdle: true,
                            });
                          }}
                        />
                      </If>
                    }
                  />
                )}
              </If>
              <If when={confirming()}>
                {(request) => (
                  <SettingsSwitch
                    label={tr('Update when idle')}
                    checked={request().whenIdle}
                    onPress={() => confirming.set({ ...request(), whenIdle: !request().whenIdle })}
                    description={tr(
                      'The Host will restart. Immediate updates require an idle Host.',
                    )}
                  />
                )}
              </If>
            </SettingsSection>
          )}
        </If>
      </Scroll>
      <DialogFooter>
        <If when={!confirming()}>
          <SettingsButton
            label={tr('Refresh')}
            disabled={!modal.open() || busy()}
            onPress={refresh}
          />
          <If when={status()}>
            {(current) => (
              <If
                when={current().canCancel && !reconnecting()}
                else={
                  <SettingsButton
                    label={tr('Check for updates')}
                    disabled={!modal.open() || busy() || pending()}
                    onPress={() => {
                      if (modal.open()) void run({ kind: 'check' });
                    }}
                  />
                }
              >
                <SettingsButton
                  label={tr('Cancel update')}
                  disabled={!modal.open() || busy()}
                  onPress={() => {
                    if (modal.open()) void run({ kind: 'cancel', target: current().target });
                  }}
                />
              </If>
            )}
          </If>
        </If>
        <If when={confirming()}>
          {(request) => (
            <>
              <SettingsButton
                label={tr('Cancel')}
                tone="quiet"
                disabled={!modal.open()}
                onPress={cancel}
              />
              <SettingsButton
                label={request().whenIdle ? tr('Update when idle') : tr('Update now')}
                tone={request().whenIdle ? 'primary' : 'danger'}
                disabled={!modal.open() || busy()}
                onPress={() => {
                  if (modal.open()) void run(request());
                }}
              />
            </>
          )}
        </If>
      </DialogFooter>
    </ModalDialog>
  );
}
