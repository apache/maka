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

import { cleanup, signal } from 'nsh';
import { tr } from './locale';
import {
  SettingsButton,
  SettingsConfirm,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
} from './SettingsPage';

type Install = { kind: 'apply'; instanceId: string; version: string };
export type ServerUpdateRequest = { kind: 'status' | 'check' } | Install;
export type ServerUpdateStatus = {
  instanceId: string;
  version: string;
  mode: 'builtin' | 'development' | 'standalone';
  canInstall: boolean;
  availableVersion: string | null;
  phase: 'idle' | 'updating' | 'failed';
  lastError: string | null;
};

export function ServerUpdates({
  send,
  disconnected,
}: {
  disconnected(cause: unknown): boolean;
  send(request: ServerUpdateRequest): Promise<ServerUpdateStatus>;
}) {
  const status = signal<ServerUpdateStatus | null>(null);
  const confirming = signal<Install | null>(null);
  const operation = signal<ServerUpdateRequest['kind'] | null>(null);
  const error = signal('');
  const message = signal('');
  const waiting = signal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let alive = true;
  cleanup(() => {
    alive = false;
    clearTimeout(timer);
  });

  let expected: string | null = null;
  const poll = () => {
    waiting.set(true);
    timer = setTimeout(() => void run({ kind: 'status' }), 3000);
  };
  const run = async (request: ServerUpdateRequest) => {
    if (!alive || operation()) return;
    operation.set(request.kind);
    confirming.set(null);
    message.set('');
    try {
      const result = await send(request);
      if (!alive) return;
      status.set(result);
      error.set('');
      if (request.kind === 'apply') expected = request.version;
      if (result.phase === 'updating' || (request.kind === 'apply' && result.phase === 'idle')) {
        poll();
        return;
      }
      if (result.phase === 'failed') {
        message.set(tr('Failed'));
      } else if (expected) {
        if (result.version === expected) {
          message.set(tr('Updated to {version}', { version: result.version }));
        } else {
          error.set(
            tr('Expected version {expected}, but the server is running {actual}.', {
              expected,
              actual: result.version,
            }),
          );
        }
      } else if (request.kind === 'check' && !result.availableVersion) {
        message.set(tr('Already up to date.'));
      }
      expected = null;
    } catch (cause) {
      if (!alive) return;
      const restarting = request.kind === 'apply' || (waiting() && !error());
      error.set(String(cause));
      if (restarting && disconnected(cause)) {
        if (request.kind === 'apply') expected = request.version;
        poll();
        return;
      }
      status.set(null);
    } finally {
      operation.set(null);
    }
    waiting.set(false);
  };
  void run({ kind: 'status' });

  const description = () => {
    if (waiting()) return error() ? tr('Reconnecting…') : tr('Updating…');
    if (operation() === 'apply') return tr('Updating…');
    if (message()) return message();
    switch (status()?.mode) {
      case 'standalone':
        if (!status()?.canInstall) {
          return tr(
            'On the server, stop Maka Server, run maka update, then restart it with the same command.',
          );
        }
        return undefined;
      case 'builtin':
        return tr('Update Maka Desktop to update this server.');
      case 'development':
        return tr('Automatic updates are disabled for local development builds.');
    }
  };

  return (
    <>
      <SettingsSection
        title={status()?.mode === 'builtin' ? tr('Built-in Maka Server') : tr('Maka Server')}
        trailing={
          <If when={status()?.mode === 'standalone' && !waiting()}>
            <SettingsButton
              label={
                operation() === 'check' ? tr('Checking for updates…') : tr('Check for updates')
              }
              disabled={!!operation()}
              onPress={() => void run({ kind: 'check' })}
            />
          </If>
        }
      >
        <If when={status()}>
          {(current) => (
            <>
              <SettingsRow
                label={tr('Version {version}', { version: current().version })}
                description={description()}
              />
              <If when={current().lastError}>
                {(reason) => <SettingsProblem message={reason()} />}
              </If>
              <If
                when={
                  current().mode === 'standalone' &&
                  !waiting() &&
                  !error() &&
                  current().availableVersion
                }
              >
                {(version) => (
                  <SettingsRow
                    label={tr('Update available')}
                    description={tr('Version {version}', { version: version() })}
                    trailing={
                      <If when={current().canInstall}>
                        <SettingsButton
                          label={tr('Update')}
                          tone="primary"
                          disabled={!!operation()}
                          onPress={() =>
                            confirming.set({
                              kind: 'apply',
                              instanceId: current().instanceId,
                              version: version(),
                            })
                          }
                        />
                      </If>
                    }
                  />
                )}
              </If>
            </>
          )}
        </If>
        <If when={!status() && !!operation()}>
          <SettingsRow label={tr('Loading…')} />
        </If>
        <If when={error()}>
          <SettingsProblem
            message={error()}
            retry={waiting() ? undefined : () => void run({ kind: 'status' })}
          />
        </If>
      </SettingsSection>
      <If when={confirming()}>
        {(target) => (
          <SettingsConfirm
            title={tr('Update Maka Server to {version}?', { version: target().version })}
            body={tr('Restarting Maka Server will briefly disconnect all computers and devices.')}
            confirm={tr('Update')}
            onConfirm={() => void run(target())}
            onCancel={() => confirming.set(null)}
          />
        )}
      </If>
    </>
  );
}
