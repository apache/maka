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

import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  DeploymentRef,
  ManagedInstance,
  UiText,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import type { MessageKey } from '../../locale';
import { providerKind, type AccountTarget } from './channelAccount';
import { readPlugins } from './plugins';
import { LocalizedSettingsError, type SettingsRpc } from './rpc';

type Channels = ServiceMethods['settings']['channelQuery']['output'];
type Account = Channels['channels'][number];
type Request = Pick<Account, 'id' | 'revision' | 'generation' | 'providerPackage'> &
  Pick<Account['pairings'][number], 'senderId' | 'conversationId' | 'updatedAt'> & {
    bot: string;
  };

export type BotChat = {
  id: string;
  domain: 'feishu' | 'lark';
  appId: string;
};

function botChat(account: Account): BotChat | undefined {
  const { config } = account;
  if (
    account.providerPackage !== 'maka.channel.feishu' ||
    account.channelKind !== 'feishu' ||
    !account.enabled ||
    !account.credentialConfigured ||
    account.status !== 'connected' ||
    !config ||
    typeof config !== 'object' ||
    'baseUrl' in config ||
    !('domain' in config) ||
    !('appId' in config)
  )
    return;
  const { domain, appId } = config;
  if (domain !== 'feishu' && domain !== 'lark') return;
  if (typeof appId !== 'string' || !/^cli_[0-9a-f]{16}$/.test(appId)) return;
  return { id: account.id, domain, appId };
}

export type ChannelRow = { key: string; title: UiText } & (
  | { request: Request }
  | {
      request?: never;
      status: MessageKey;
      target?: Omit<AccountTarget, 'source'>;

      account?: { label?: string; id: string; bot?: string; pending: number; chat?: BotChat };
    }
);

export function accountStatus(account: Account): MessageKey {
  if (!account.enabled) return 'Disabled';
  switch (account.status) {
    case 'connected':
      return 'Connected';
    case 'connecting':
      return 'Connecting…';
    case 'reconnecting':
      return 'Reconnecting…';
    case 'stopped':
      return 'Offline';
    case 'error':
    case 'session_expired':
      return 'Connection error';
    default:
      return 'Unknown';
  }
}

function botName(data: Channels, account: Account) {
  return data.installations.find(
    ({ id }) => JSON.stringify(id) === JSON.stringify(account.installationId),
  )?.name;
}

function channelRows(instances: ManagedInstance[], data: Channels, wechatLogin: boolean) {
  const providers = new Map<string, { title: UiText; accounts: Account[] }>();
  const hosts = new Set<string>();
  for (const item of instances) {
    const id = item.package.id;
    for (const entry of Object.values(item.contributions ?? {})) {
      if (entry?.kind === 'settings' && entry.section === 'channels')
        providers.set(id, { title: entry.title, accounts: [] });
    }
    if (
      !item.disabled &&
      !item.parentDisabled &&
      (item.usePackage === 'host' || typeof item.usePackage === 'object')
    )
      hosts.add(id);
  }
  for (const account of data.channels) {
    const id = account.providerPackage;
    const provider = providers.get(id);
    if (provider) provider.accounts.push(account);
    else providers.set(id, { title: { fallback: id }, accounts: [account] });
  }

  const rows: ChannelRow[] = [];
  const requests: ChannelRow[] = [];
  const available: Omit<AccountTarget, 'source'>[] = [];
  for (const [providerPackage, { title, accounts }] of providers) {
    const active = hosts.has(providerPackage);
    const kind = active ? providerKind(providerPackage) : undefined;
    const add =
      kind && (kind !== 'wechat.ilink' || wechatLogin) && data.installations.length
        ? { kind, providerPackage, title }
        : undefined;
    if (add) available.push(add);
    if (!accounts.length)
      rows.push({
        key: 'provider:' + providerPackage,
        title,
        status: active ? 'No accounts' : 'Disabled',
      });
    for (const channel of accounts) {
      const { id, revision, generation } = channel;
      const bot = botName(data, channel);
      const pending = channel.pairings.filter(
        (p) => p.decision === 'pending' && p.generation === generation,
      );
      rows.push({
        key: id,
        title,
        target:
          kind && kind === channel.channelKind ? { kind, providerPackage, id, title } : undefined,
        status: active && bot ? accountStatus(channel) : 'Unavailable',
        account: {
          label:
            channel.config &&
            typeof channel.config === 'object' &&
            'label' in channel.config &&
            typeof channel.config.label === 'string'
              ? channel.config.label
              : undefined,
          id,
          bot,
          pending: pending.length,
          chat: active && bot ? botChat(channel) : undefined,
        },
      });
      if (!active || !channel.enabled || !bot) continue;
      for (const { senderId, conversationId, updatedAt } of pending) {
        requests.push({
          key: JSON.stringify([id, conversationId, senderId]),
          title,
          request: {
            id,
            revision,
            generation,
            providerPackage,
            bot,
            senderId,
            conversationId,
            updatedAt,
          },
        });
      }
    }
  }
  return { rows: [...requests, ...rows], available };
}

export async function readChannels(rpc: SettingsRpc, wechatLogin: boolean) {
  const [inventory, data] = await Promise.all([
    readPlugins(rpc),
    rpc.query('settings', 'channelQuery', {}),
  ]);
  return { source: inventory.source, ...channelRows(inventory.rows, data, wechatLogin) };
}

async function currentAccount(rpc: SettingsRpc, expected: DeploymentRef, id: string) {
  const [{ source }, data] = await Promise.all([
    rpc.query('deploymentManager', 'instances', { kind: 'start' }),
    rpc.query('settings', 'channelQuery', {}),
  ]);
  const account = data.channels.find((channel) => channel.id === id);
  if (
    source.stateDomain !== expected.stateDomain ||
    source.deployment !== expected.deployment ||
    source.revision !== expected.revision ||
    !account?.enabled
  )
    throw new LocalizedSettingsError('Request is unavailable');
  return { account, bot: botName(data, account) };
}

export async function botChatUrl(rpc: SettingsRpc, expected: DeploymentRef, chat: BotChat) {
  const { account, bot } = await currentAccount(rpc, expected, chat.id);
  const target = botChat(account);
  if (!bot || !target || target.domain !== chat.domain || target.appId !== chat.appId)
    throw new LocalizedSettingsError('Refresh and try again.');
  const host = target.domain === 'feishu' ? 'applink.feishu.cn' : 'applink.larksuite.com';
  return `https://${host}/client/bot/open?appId=${target.appId}`;
}

// channelPair is an upsert. Only submit the exact pending request the user reviewed,
// with its original account revision guarding changes after the re-read.
export async function decidePairing(
  rpc: SettingsRpc,
  expected: DeploymentRef,
  request: Request,
  decision: 'approved' | 'denied',
  current: () => boolean,
) {
  const { account, bot } = await currentAccount(rpc, expected, request.id);
  if (!current()) return;
  const { senderId, conversationId, generation, revision } = request;
  if (
    account.revision !== revision ||
    account.generation !== generation ||
    account.providerPackage !== request.providerPackage ||
    bot !== request.bot ||
    !account.pairings.some(
      (p) =>
        p.decision === 'pending' &&
        p.generation === generation &&
        p.conversationId === conversationId &&
        p.senderId === senderId &&
        p.updatedAt === request.updatedAt,
    )
  )
    throw new LocalizedSettingsError('Request is unavailable');
  const result = await rpc.mutate('settings', 'channelPair', {
    id: request.id,
    expectedRevision: revision,
    senderId,
    conversationId,
    decision,
    proactiveEnabled: false,
  });
  if (result.kind !== 'applied')
    throw new LocalizedSettingsError(
      result.kind === 'conflict' ? 'Request is unavailable' : 'Rejected',
    );
}
