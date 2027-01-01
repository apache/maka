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
  normalizeApiBaseUrl,
  serializeDingTalkCredential,
} from '../../../../../../plugins/application/channel-dingtalk/protocol';
import {
  validateApiBaseUrl,
  serializeCredential,
} from '../../../../../../plugins/application/channel-discord/protocol';
import {
  resolveFeishuBaseUrl,
  serializeFeishuCredential,
} from '../../../../../../plugins/application/channel-feishu/protocol';
import {
  normalizeSlackApiBaseUrl,
  serializeSlackCredentials,
} from '../../../../../../plugins/application/channel-slack/protocol';
import {
  normalizeTelegramApiBaseUrl,
  normalizeTelegramBotToken,
  serializeVaultCredential,
} from '../../../../../../plugins/application/channel-telegram/protocol';
import type { ServiceMethods } from '../../../../../../packages/plugin-sdk/src/generated/methods';
import type {
  DeploymentRef,
  UiText,
} from '../../../../../../packages/plugin-sdk/src/generated/runtime';
import { LocalizedSettingsError, type SettingsRpc } from './rpc';

type Channels = ServiceMethods['settings']['channelQuery']['output'];
type Account = Channels['channels'][number];
export const scopes = {
  feishu: ['p2p', 'p2p_and_group_mentions'],
  dingtalk: ['p2p', 'p2p_and_group_mentions'],
  discord: ['dm', 'dm_and_mentions'],
  slack: ['dm', 'dm_and_mentions'],
  telegram: ['private', 'private_and_mentions'],
  'wechat.ilink': [],
} as const;
type Kind = keyof typeof scopes;
export type AccountTarget = {
  kind: Kind;
  title: UiText;
  providerPackage: string;
  source: DeploymentRef;
  id?: string;
};
export function providerKind(pkg: string) {
  return (Object.keys(scopes) as Kind[]).find((k) => pkg === 'maka.channel.' + k.split('.')[0]);
}
export type Domain = 'feishu' | 'lark' | 'custom';
export function accountDraft(kind: Kind, account?: Account) {
  const config = account?.config ?? {};
  if (typeof config !== 'object' || Array.isArray(config))
    throw new LocalizedSettingsError('Unavailable');
  const field = (key: string) => {
    const v = (config as Record<string, unknown>)[key];
    if (v === undefined) return '';
    if (typeof v !== 'string') throw new LocalizedSettingsError('Unavailable');
    return v;
  };
  const domain = field('domain') || 'feishu';
  if (domain !== 'feishu' && domain !== 'lark' && domain !== 'custom')
    throw new LocalizedSettingsError('Unavailable');
  const scope =
    field('chatScope') || (kind === 'dingtalk' ? scopes.dingtalk[1] : (scopes[kind][0] ?? ''));
  if (scope && !scopes[kind].some((s) => s === scope))
    throw new LocalizedSettingsError('Unavailable');
  return {
    enabled: account?.enabled ?? true,
    label: field('label'),
    domain: domain as Domain,
    url:
      kind === 'feishu' && domain !== 'custom'
        ? ''
        : field(kind === 'feishu' ? 'baseUrl' : 'apiBaseUrl'),
    identity: field(kind === 'feishu' ? 'appId' : 'clientId'),
    scope,
  };
}
export type AccountDraft = ReturnType<typeof accountDraft>;
export function credential(kind: Kind, token: string, appToken: string) {
  if (!token.trim() && !appToken.trim()) return undefined;
  switch (kind) {
    case 'feishu':
      return serializeFeishuCredential(token);
    case 'dingtalk':
      return serializeDingTalkCredential(token);
    case 'discord':
      return serializeCredential(token);
    case 'slack':
      return serializeSlackCredentials({ botToken: token, appToken });
    case 'telegram':
      return serializeVaultCredential({ token: normalizeTelegramBotToken(token) });
    case 'wechat.ilink':
      throw new LocalizedSettingsError('Unavailable');
  }
}
function endpoint(kind: Kind, draft: AccountDraft) {
  if (kind === 'wechat.ilink') return '';
  const url = draft.url.trim();
  if (kind === 'feishu') return resolveFeishuBaseUrl(draft.domain, url);
  return {
    dingtalk: normalizeApiBaseUrl,
    discord: validateApiBaseUrl,
    slack: normalizeSlackApiBaseUrl,
    telegram: normalizeTelegramApiBaseUrl,
  }[kind](url);
}

function savedEndpoint(kind: Kind, draft: AccountDraft) {
  try {
    return endpoint(kind, draft);
  } catch (error) {
    if (
      error instanceof Error &&
      'kind' in error &&
      (error.kind === 'invalid_endpoint' || error.kind === 'invalid_config')
    )
      return undefined;
    throw error;
  }
}

function publicConfig(kind: Kind, draft: AccountDraft, url: string, account?: Account) {
  const label = draft.label.trim();
  const config: Record<string, string> = {};
  if (label) config.label = label;
  if (kind === 'wechat.ilink') {
    if (!account) throw new LocalizedSettingsError('Unavailable');
    const data = account.config;
    if (data && typeof data === 'object' && 'botId' in data && typeof data.botId === 'string')
      config.botId = data.botId;
    return config;
  }
  if (!scopes[kind].some((s) => s === draft.scope)) throw new LocalizedSettingsError('Unavailable');
  config.chatScope = draft.scope;
  const identity = draft.identity.trim();
  if ((kind === 'feishu' || kind === 'dingtalk') && !identity)
    throw new LocalizedSettingsError('Enter the application ID.');
  if (kind === 'feishu') {
    config.appId = identity;
    config.domain = draft.domain;
    if (draft.domain === 'custom') config.baseUrl = url;
  } else {
    if (kind === 'dingtalk') config.clientId = identity;
    if (draft.url.trim()) config.apiBaseUrl = url;
  }
  return config;
}

export function prepareAccount(
  kind: Kind,
  draft: AccountDraft,
  account: Account | undefined,
  secret?: () => string | undefined,
) {
  const url = endpoint(kind, draft);
  const config = publicConfig(kind, draft, url, account);
  const old = account && accountDraft(kind, account);
  const resetPairings =
    !!old && (old.identity.trim() !== draft.identity.trim() || savedEndpoint(kind, old) !== url);
  if (kind !== 'wechat.ilink' && !secret && (!account?.credentialConfigured || resetPairings))
    throw new LocalizedSettingsError('Enter new credentials for this destination.');
  return { config, enabled: draft.enabled, resetPairings, secret };
}

export async function readTarget(rpc: SettingsRpc, target: AccountTarget) {
  const [{ source }, data] = await Promise.all([
    rpc.query('deploymentManager', 'instances', { kind: 'start' }),
    rpc.query('settings', 'channelQuery', {}),
  ]);
  const expected = target.source;
  const account = data.channels.find((a) => a.id === target.id);
  if (
    source.stateDomain !== expected.stateDomain ||
    source.deployment !== expected.deployment ||
    source.revision !== expected.revision ||
    providerKind(target.providerPackage) !== target.kind ||
    (target.id &&
      (!account ||
        account.providerPackage !== target.providerPackage ||
        account.channelKind !== target.kind))
  )
    throw new LocalizedSettingsError('Refresh and try again.');
  return { account, installations: data.installations };
}
export async function submitAccount(
  rpc: SettingsRpc,
  target: AccountTarget,
  account: Account | undefined,
  change: (ReturnType<typeof prepareAccount> & { id: string; installationId: string[] }) | null,
) {
  const current = await readTarget(rpc, target);
  if (
    account?.revision !== current.account?.revision ||
    account?.generation !== current.account?.generation
  )
    throw new LocalizedSettingsError('Refresh and try again.');
  let result;
  if (change) {
    const { config, enabled, resetPairings, installationId, id } = change;
    const secret = change.secret?.();
    if (change.secret && !secret)
      throw new LocalizedSettingsError('Enter new credentials for this destination.');
    if (!current.installations.some((i) => JSON.stringify(i.id) === JSON.stringify(installationId)))
      throw new LocalizedSettingsError('Refresh and try again.');
    const kind = target.kind;
    result = await rpc.mutate(
      'settings',
      'channelSave',
      {
        id,
        expectedRevision: account?.revision ?? 0,
        installationId,
        providerPackage: target.providerPackage,
        channelKind: kind,
        enabled,
        config,
        credential: secret ? 'replace' : 'keep',
        resetGeneration:
          ((kind === 'slack' || kind === 'dingtalk') && account?.status === 'error') ||
          (kind === 'telegram' && !!account && !!secret),
        resetPairings,
      },
      { secret },
    );
  } else {
    if (!account) throw new LocalizedSettingsError('Unavailable');
    result = await rpc.mutate('settings', 'channelRemove', {
      id: account.id,
      expectedRevision: account.revision,
    });
  }
  if (result.kind !== 'applied')
    throw new LocalizedSettingsError(
      result.kind === 'conflict' ? 'Refresh and try again.' : 'Rejected',
    );
}
