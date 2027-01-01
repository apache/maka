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

import { WechatLogin, type LoginSession } from './WechatLogin';
import { effect, signal, untracked, lifecycle, platform } from 'nsh';
import { activeHostInfo, showToast } from '../../state/hostPool';
import { hostQuery } from '../../bridge';
import { accountStatus } from '../../state/settings/channels';
import { resolveDisplayText } from '../../../../../../packages/plugin-sdk/src/index.js';
import { currentLocale, tr } from '../../locale';
import { GroupRow, InsetGroup } from '../../ui';
import { settingsRpc, settingsWork } from '../../state/settings/rpc';
import {
  accountDraft,
  credential,
  prepareAccount,
  readTarget,
  scopes,
  submitAccount,
  type AccountDraft,
  type AccountTarget,
} from '../../state/settings/channelAccount';
import {
  SettingsForm,
  SettingField,
  SettingChoice,
  SettingSwitch,
  confirmSettingAction,
  type SettingsPageProps,
} from './SettingsForm';
export function ChannelEditor(props: SettingsPageProps & { target: AccountTarget }) {
  const { target } = props;
  const { kind } = target;
  const provider = () => resolveDisplayText(target.title, currentLocale());
  const id = target.id ?? crypto.randomUUID();
  const work = settingsWork(props.rootId, props.active);
  const rpc = settingsRpc(props.rootId, work.writeGeneration, work.writeGeneration);
  const login = signal<LoginSession | null>(null);
  const canLogin = () =>
    platform.os === 'ios' &&
    kind === 'wechat.ilink' &&
    activeHostInfo(props.rootId)?.endpoints.includes('channelAccess');
  const data = signal<Awaited<ReturnType<typeof readTarget>> | null>(null);
  const draft = signal<AccountDraft | null>(null);
  const value = () => draft()!;
  const edit = (patch: Partial<AccountDraft>) => draft.set({ ...value(), ...patch });
  const selected = signal('');
  const token = work.secret('settings', 'management'),
    appToken = work.secret('settings', 'management');
  const clear = () => {
    token.set('');
    appToken.set('');
  };
  const failure = () => tr('Could not read or update settings.');
  const reload = () =>
    void work.run(async () => {
      const next = await readTarget(rpc, target);
      if (!work.canWrite()) return;
      draft.set(accountDraft(kind, next.account));
      selected.set(JSON.stringify(next.account?.installationId ?? next.installations[0]?.id ?? []));
      data.set(next);
    }, failure());
  effect(() => {
    if (props.active?.() !== false && !login()) untracked(reload);
  });
  const account = () => data()?.account;
  const installation = () => data()?.installations.find((i) => JSON.stringify(i.id) === selected());
  const dirty = () =>
    !!data() &&
    ((!target.id && kind === 'wechat.ilink') ||
      !!token() ||
      !!appToken() ||
      JSON.stringify(value()) !== JSON.stringify(accountDraft(kind, account())) ||
      (!target.id && selected() !== JSON.stringify(data()!.installations[0]?.id)));
  const save = () =>
    void work.run(async () => {
      const current = account();
      const draft = value();
      const secret =
        token() || appToken() ? () => credential(kind, token(), appToken()) : undefined;
      const change = prepareAccount(kind, draft, current, secret);
      const bot = installation()!;
      const signIn = canLogin() && !current && draft.enabled;
      if (
        !(await confirmSettingAction(
          tr(signIn ? 'Save and sign in to WeChat' : 'Save account'),
          tr('Save'),
          false,
          [
            provider(),
            bot.name,
            draft.identity.trim(),
            change.config.baseUrl || change.config.apiBaseUrl || change.config.domain,
            change.resetPairings
              ? tr('All pairings will be removed. Senders must pair again.')
              : null,
            current && kind === 'telegram' && secret && !change.resetPairings
              ? tr('Changing the Telegram bot removes all pairings and cancels pending deliveries.')
              : current
                ? tr('Configuration changes can close pending deliveries.')
                : null,
          ]
            .filter(Boolean)
            .join('\n'),
        ))
      ) {
        clear();
        return;
      }
      if (!work.canWrite()) return;
      const result = await submitAccount(rpc, target, current, {
        id,
        installationId: bot.id,
        ...change,
      });
      const connection = work.writeGeneration();
      if (connection === undefined) return;
      clear();
      if (signIn && lifecycle() === 'active')
        login.set({ accountId: id, generation: result.generation, connection });
      else props.onBack();
    }, tr('Check the channel settings and credentials.'));
  const signIn = () =>
    void work.run(async () => {
      const current = account();
      if (
        !canLogin() ||
        !current?.enabled ||
        dirty() ||
        !(await confirmSettingAction(tr('Sign in to WeChat'), tr('Sign in to WeChat'), false, id))
      )
        return;
      const connection = work.writeGeneration();
      if (connection !== undefined && lifecycle() === 'active')
        login.set({ accountId: id, generation: current.generation, connection });
    }, failure());
  const testSaved = () =>
    void work.run(async () => {
      const current = account();
      if (
        !current?.credentialConfigured ||
        !current.enabled ||
        dirty() ||
        kind === 'wechat.ilink' ||
        !work.canWrite()
      )
        return;
      const { ok } = await hostQuery<{ ok: boolean }>(
        'channelAccess',
        'testSaved',
        { provider: kind, accountId: current.id, generation: current.generation },
        props.rootId,
        work.writeGeneration(),
      );
      if (work.canWrite()) showToast(tr(ok ? 'Connected' : 'Connection failed'));
    }, tr('Connection failed'));
  const remove = () =>
    void work.run(async () => {
      if (
        !(await confirmSettingAction(
          tr('Delete account'),
          tr('Delete'),
          true,
          provider() + '\n' + id,
        )) ||
        !work.canWrite()
      )
        return;
      await submitAccount(rpc, target, account(), null);
      if (work.canWrite()) props.onBack();
    }, failure());
  const title = () => tr(target.id ? 'Edit account' : 'Add account');
  const secretLabel = () =>
    kind === 'feishu' ? 'App Secret' : kind === 'dingtalk' ? 'Client Secret' : 'Bot Token';
  return (
    <SettingsForm
      rootId={props.rootId}
      active={props.active}
      onBack={props.onBack}
      backLabel={tr('Channels')}
      title={title()}
      work={work}
      ready={!!data()}
      reload={reload}
      save={login() ? undefined : save}
      dirty={!login() && dirty()}
      saveDisabled={
        !installation() ||
        (!account()?.credentialConfigured && kind !== 'wechat.ilink' && !token().trim()) ||
        (kind === 'slack' && !!token().trim() !== !!appToken().trim())
      }
    >
      <If when={login()}>
        {(session) => (
          <WechatLogin
            session={session()}
            rootId={props.rootId}
            active={props.active}
            onBack={props.onBack}
          />
        )}
      </If>
      <If when={!login()}>
        <If when={account()}>
          {(a) => (
            <InsetGroup>
              <GroupRow
                title={tr(accountStatus(a()))}
                multiline
                subtitle={tr('Account ID: {id}', { id: a().id })}
              />
            </InsetGroup>
          )}
        </If>
        <If when={canLogin() && account()?.enabled}>
          <InsetGroup>
            <GroupRow
              title={tr('Sign in to WeChat')}
              tone="primary"
              disabled={work.busy() || dirty()}
              onPress={signIn}
            />
          </InsetGroup>
        </If>
        <InsetGroup header={provider()}>
          <SettingChoice
            title={tr('Assistant')}
            multiline
            value={selected()}
            options={data()!.installations.map((i) => ({
              id: JSON.stringify(i.id),
              label: i.name,
            }))}
            change={(id) => selected.set(id)}
            disabled={!!target.id || work.busy()}
            divider
          />
          <SettingField
            label={tr('Account name')}
            value={value().label}
            edit={(label) => edit({ label })}
            disabled={work.busy()}
            divider
          />
          <SettingSwitch
            title={tr('Enabled')}
            checked={value().enabled}
            change={(enabled) => edit({ enabled })}
            disabled={work.busy()}
          />
        </InsetGroup>
        <If when={kind !== 'wechat.ilink'}>
          <InsetGroup>
            <If when={kind === 'feishu' || kind === 'dingtalk'}>
              <SettingField
                label={kind === 'feishu' ? 'App ID' : 'Client ID'}
                value={value().identity}
                edit={(identity) => edit({ identity })}
                disabled={work.busy()}
                divider
              />
            </If>
            <If when={kind === 'feishu'}>
              <SettingChoice
                title={tr('Domain')}
                options={[
                  { id: 'feishu', label: tr('Feishu') },
                  { id: 'lark', label: 'Lark' },
                  { id: 'custom', label: tr('Custom') },
                ]}
                value={value().domain}
                change={(domain) => edit({ domain, url: '' })}
                disabled={work.busy()}
                divider
              />
            </If>
            <If when={kind !== 'feishu' || value().domain === 'custom'}>
              <SettingField
                label={tr('Endpoint URL')}
                keyboard="url"
                placeholder={kind === 'feishu' ? 'https://' : tr('Default')}
                value={value().url}
                edit={(url) => edit({ url })}
                disabled={work.busy()}
                divider
              />
            </If>
            <SettingChoice
              title={tr('Chat scope')}
              multiline
              value={value().scope}
              options={scopes[kind].map((id, i) => ({
                id,
                label: tr(i ? 'Direct messages and group mentions' : 'Direct messages only'),
              }))}
              change={(scope) => edit({ scope })}
              disabled={work.busy()}
            />
          </InsetGroup>
          <InsetGroup
            footer={
              account()?.credentialConfigured
                ? tr('Leave blank to keep credentials. A new destination requires new credentials.')
                : undefined
            }
          >
            <SettingField
              label={
                secretLabel() + (account()?.credentialConfigured ? ' · ' + tr('Configured') : '')
              }
              value={token()}
              edit={(s) => token.set(s)}
              secret
              disabled={work.busy()}
              divider={kind === 'slack'}
            />
            <If when={kind === 'slack'}>
              <SettingField
                label={
                  'App-Level Token' +
                  (account()?.credentialConfigured ? ' · ' + tr('Configured') : '')
                }
                value={appToken()}
                edit={(s) => appToken.set(s)}
                secret
                disabled={work.busy()}
              />
            </If>
          </InsetGroup>
        </If>
        <If
          when={
            kind !== 'wechat.ilink' &&
            account()?.enabled &&
            account()?.credentialConfigured &&
            activeHostInfo(props.rootId)?.endpoints.includes('channelAccess')
          }
        >
          <InsetGroup>
            <GroupRow
              title={tr('Test connection')}
              tone="primary"
              disabled={work.busy() || dirty()}
              onPress={testSaved}
            />
          </InsetGroup>
        </If>
        <If when={!!target.id}>
          <InsetGroup>
            <GroupRow
              title={tr('Delete account')}
              tone="destructive"
              onPress={remove}
              disabled={work.busy() || dirty()}
            />
          </InsetGroup>
        </If>
      </If>
    </SettingsForm>
  );
}
