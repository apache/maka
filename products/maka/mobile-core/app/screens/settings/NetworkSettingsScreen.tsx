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

import { cleanup, effect, platform, signal } from 'nsh';
import type {
  NetworkProxy,
  SettingsNetworkSnapshot,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { tr } from '../../locale';
import { InsetGroup } from '../../ui';
import { isHostConnected } from '../../state/hostPool';
import {
  credentialBasis,
  LocalizedSettingsError,
  settingsRpc,
  settingsWork,
} from '../../state/settings/rpc';
import { networkChange } from '../../state/settings/network';
import {
  SettingChoice,
  SettingField,
  SettingsForm,
  SettingSwitch,
  type SettingsPageProps,
} from './SettingsForm';

export function NetworkSettingsScreen(props: SettingsPageProps) {
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration, work.writeGeneration);
  const basis = signal<SettingsNetworkSnapshot | null>(null);
  const draft = signal<NetworkProxy | null>(null);
  const port = signal('');
  const bypass = signal('');
  const password = signal('');
  cleanup(() => password.set(''));
  const accept = (value: SettingsNetworkSnapshot) => {
    basis.set(value);
    draft.set(value.proxy);
    port.set(value.proxy.port ? String(value.proxy.port) : '');
    bypass.set(value.proxy.bypassList.join('\n'));
  };
  const load = async () => {
    const value = await rpc.query('settings', 'network', {});
    if (work.canWrite()) accept(value);
  };
  const reload = () => void work.run(load);
  effect(() => {
    if (!(props.active?.() ?? true) || draft() || work.busy() || work.error()) return;
    if (!isHostConnected(props.rootId)) return;
    // Let settingsWork advance its activation fence before starting the read.
    let current = true;
    queueMicrotask(() => {
      if (current) reload();
    });
    cleanup(() => {
      current = false;
    });
  });
  const proxy = () => draft()!;
  const edit = (changes: Partial<NetworkProxy>) => draft.set({ ...proxy(), ...changes });
  const showFields = () => platform.os !== 'ios' || proxy().enabled;
  const pendingChange = () => {
    const original = basis();
    if (!original || !draft()) return null;
    return networkChange(
      original,
      { proxy: proxy(), port: port(), bypass: bypass(), password: password() },
      showFields() ? 'expanded' : 'collapsed',
    );
  };
  let validationFailed = false;
  const toggleProxy = (enabled: boolean) => {
    edit({ enabled });
    if (!showFields() && validationFailed) {
      validationFailed = false;
      work.error.set('');
    }
  };
  const save = () => {
    const change = pendingChange();
    if (change === null) return;
    if (typeof change === 'string') {
      validationFailed = true;
      return work.error.set(tr(change));
    }
    validationFailed = false;
    const original = basis()!;
    void work.run(
      async () => {
        const result = await rpc.mutate(
          'settings',
          'updateNetwork',
          {
            expectedPolicyRevision: original.revision,
            expectedCredential: credentialBasis(original.credential),
            networkProxy: change.networkProxy,
            credential: change.credential,
          },
          change.credential === 'replace' ? { secret: change.secret } : undefined,
        );
        if (result.kind !== 'applied' || result.result.kind !== 'committed') {
          throw new Error(tr('Could not read or update settings.'), {
            cause: result.kind === 'applied' ? result.result.kind : result.kind,
          });
        }
        password.set('');
        basis.set(null);
        draft.set(null);
        try {
          await load();
        } catch (cause) {
          throw new LocalizedSettingsError('Could not read or update settings.', { cause });
        }
      },
      change.credential === 'replace' ? tr('Could not save the proxy password.') : undefined,
    );
  };
  const passwordWarning = () =>
    basis()?.credential.configured && !proxy().authEnabled
      ? tr('Saving removes the stored password.')
      : undefined;
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={props.backLabel}
      title={tr('Network Proxy')}
      work={work}
      ready={!!draft()}
      reload={reload}
      dirty={pendingChange() !== null}
      save={save}
    >
      <InsetGroup footer={!showFields() ? passwordWarning() : undefined}>
        <SettingSwitch
          title={tr('Enable proxy')}
          checked={proxy().enabled}
          disabled={work.busy()}
          divider={showFields()}
          change={toggleProxy}
        />
        <If when={showFields()}>
          <SettingChoice
            title={tr('Protocol')}
            divider
            value={proxy().protocol}
            disabled={work.busy()}
            options={[
              { id: 'http', label: 'HTTP' },
              { id: 'https', label: 'HTTPS' },
              { id: 'socks5', label: 'SOCKS5' },
            ]}
            change={(protocol) => edit({ protocol })}
          />
          <SettingField
            label={tr('Host')}
            value={proxy().host}
            disabled={work.busy()}
            edit={(host) => edit({ host })}
            divider
          />
          <SettingField
            label={tr('Port')}
            value={port()}
            disabled={work.busy()}
            edit={port.set}
            keyboard="number-pad"
            divider
          />
          <SettingField
            label={tr('Bypass list')}
            value={bypass()}
            disabled={work.busy()}
            edit={bypass.set}
            multiline
          />
        </If>
      </InsetGroup>
      <If when={showFields()}>
        <InsetGroup header={tr('Authentication')} footer={passwordWarning()}>
          <SettingSwitch
            title={tr('Proxy authentication')}
            checked={proxy().authEnabled}
            disabled={work.busy()}
            divider={proxy().authEnabled}
            change={(authEnabled) => {
              edit({ authEnabled });
              if (!authEnabled) password.set('');
            }}
          />
          <If when={proxy().authEnabled}>
            <SettingField
              label={tr('Username')}
              value={proxy().username}
              disabled={work.busy()}
              edit={(username) => edit({ username })}
              divider
            />
            <SettingField
              label={basis()?.credential.configured ? tr('Replace password') : tr('Password')}
              value={password()}
              disabled={work.busy()}
              edit={password.set}
              secret
            />
          </If>
        </InsetGroup>
      </If>
    </SettingsForm>
  );
}
