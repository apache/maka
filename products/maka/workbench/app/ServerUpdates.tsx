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
  classify,
}: {
  classify(cause: unknown, request: ServerUpdateRequest): 'disconnected' | 'unsupported' | 'failed';
  send(request: ServerUpdateRequest): Promise<ServerUpdateStatus>;
}) {
  const status = signal<ServerUpdateStatus | null>(null);
  const confirming = signal<Install | null>(null);
  const operation = signal<ServerUpdateRequest['kind'] | null>(null);
  const error = signal('');
  const message = signal('');
  const waiting = signal(false);
  const expected = signal<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let deadline: ReturnType<typeof setTimeout> | undefined;
  let generation = 0;
  const clearDeadline = () => {
    clearTimeout(deadline);
    deadline = undefined;
  };
  const stop = () => {
    generation++;
    clearTimeout(timer);
    clearDeadline();
    waiting.set(false);
    operation.set(null);
  };
  cleanup(stop);

  const watchConnection = () => {
    if (deadline === undefined) {
      deadline = setTimeout(() => {
        status.set(null);
        if (!error()) error.set(tr('Connection timed out.'));
        stop();
      }, 120_000);
    }
  };
  const poll = () => {
    waiting.set(true);
    timer = setTimeout(() => void run({ kind: 'status' }), 3000);
  };
  const run = async (request: ServerUpdateRequest) => {
    if (operation()) return;
    const current = generation;
    operation.set(request.kind);
    confirming.set(null);
    message.set('');
    if (request.kind === 'apply') expected.set(request.version);
    if (request.kind === 'status' && (waiting() || expected())) {
      waiting.set(true);
      watchConnection();
    }
    try {
      const result = await send(request);
      if (current !== generation) return;
      clearDeadline();
      status.set(result);
      error.set('');
      if (result.phase === 'updating') {
        expected.set(expected() ?? result.availableVersion);
        poll();
        return;
      }
      const version = expected();
      if (result.phase === 'failed') {
        message.set(tr('Failed'));
      } else if (version) {
        if (result.version === version) {
          message.set(tr('Updated to {version}', { version: result.version }));
        } else {
          error.set(
            tr('Expected version {expected}, but the server is running {actual}.', {
              expected: version,
              actual: result.version,
            }),
          );
        }
      } else if (request.kind === 'check' && !result.availableVersion) {
        message.set(tr('Already up to date.'));
      }
      expected.set(null);
    } catch (cause) {
      if (current !== generation) return;
      const kind = classify(cause, request);
      error.set(
        kind === 'unsupported'
          ? tr('This Server version does not support remote updates.')
          : String(cause),
      );
      if ((request.kind === 'apply' || waiting()) && kind === 'disconnected') {
        watchConnection();
        poll();
        return;
      }
      if (request.kind === 'apply') expected.set(null);
      status.set(null);
    } finally {
      if (current === generation) operation.set(null);
    }
    stop();
  };
  void run({ kind: 'status' });

  const description = () => {
    if (waiting()) return error() ? tr('Reconnecting…') : tr('Updating…');
    if (operation() === 'apply') return tr('Updating…');
    if (message()) return message();
    switch (status()?.mode) {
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
              <If
                when={
                  current().mode === 'standalone' &&
                  !current().canInstall &&
                  current().lastError === null
                }
              >
                <SettingsRow
                  label={tr('Only Admin and Control users can install Server updates.')}
                  tone="muted"
                />
              </If>
              <If when={current().lastError}>
                {(reason) => <SettingsProblem message={reason()} surface="group" />}
              </If>
              <If
                when={
                  current().mode === 'standalone' && !waiting() && !error()
                    ? current().availableVersion
                    : null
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
        <If when={!status() && !waiting() && !!operation()}>
          <SettingsRow label={tr('Loading…')} />
        </If>
        <If when={!status() && waiting()}>
          <SettingsRow label={tr('Reconnecting…')} />
        </If>
        <If when={error() && !waiting() ? expected() : null}>
          {(version) => (
            <SettingsRow
              label={tr('Could not confirm the update to {version}.', { version: version() })}
              description={tr('Check the Server locally or over SSH, then retry the status check.')}
            />
          )}
        </If>
        <If when={error() && !waiting()}>
          <SettingsProblem
            message={error()}
            retry={() => void run({ kind: 'status' })}
            surface="group"
          />
        </If>
      </SettingsSection>
      <If when={confirming()}>
        {(target) => (
          <SettingsConfirm
            title={tr('Update Maka Server to {version}?', { version: target().version })}
            body={tr('Restarting Maka Server will briefly disconnect all computers and devices.')}
            note={tr(
              'There is no automatic rollback. If the Server fails to restart, you must recover it locally or over SSH.',
            )}
            confirm={tr('Update')}
            onConfirm={() => void run(target())}
            onCancel={() => confirming.set(null)}
          />
        )}
      </If>
    </>
  );
}
