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
import type { MutationProgress } from '../../bridge';
import { LocalizedSettingsError, type SettingsRpc } from './rpc';
type Settings = ServiceMethods['settings'];
export type Grant = Settings['listModelShares']['output']['shares'][number];
export type Scope = Grant['scope'];
export type Source = Settings['listModelShares']['output']['sources'][number];
export type Expiry = 'keep' | 'never' | '1' | '7' | '30';
export function grantInput(scope: Scope, note: string, limit: string, expiry: Expiry) {
  const tokenLimit = limit.trim() ? Number(limit) : null;
  if (
    tokenLimit !== null &&
    (!/^\d+$/.test(limit.trim()) || !Number.isSafeInteger(tokenLimit) || tokenLimit < 1)
  )
    return null;
  const { models, externalAgents } = scope;
  if (models.mode === 'selected' && !models.connectionIds.length && !models.models.length)
    return null;
  if (externalAgents.mode === 'selected' && !externalAgents.runtimes.length) return null;
  if (models.mode === 'none' && externalAgents.mode === 'none') return null;
  return {
    scope,
    note: note.trim(),
    tokenLimit,
    ...(expiry === 'keep'
      ? {}
      : { grantExpiresAtMs: expiry === 'never' ? null : Date.now() + Number(expiry) * 86400000 }),
  };
}
export async function invite(
  rpc: SettingsRpc,
  input: Settings['createModelShareInvite']['input'] | { shareId: string },
) {
  let delivery: { shareId: string; uri: string; inviteExpiresAtMs: number } | undefined;
  const onProgress = ({ value }: MutationProgress) => {
    if (
      value &&
      typeof value === 'object' &&
      'shareId' in value &&
      typeof value.shareId === 'string' &&
      'uri' in value &&
      typeof value.uri === 'string' &&
      /^maka:\/\/model\/\S+$/.test(value.uri) &&
      'inviteExpiresAtMs' in value &&
      typeof value.inviteExpiresAtMs === 'number'
    ) {
      delivery = {
        shareId: value.shareId,
        uri: value.uri,
        inviteExpiresAtMs: value.inviteExpiresAtMs,
      };
    }
  };
  const summary =
    'shareId' in input
      ? await rpc.mutate('settings', 'reissueModelShareInvite', input, { onProgress })
      : await rpc.mutate('settings', 'createModelShareInvite', input, { onProgress });
  if (!delivery || delivery.shareId !== summary.shareId || delivery.inviteExpiresAtMs <= Date.now())
    return null;
  return delivery.uri;
}

export type Preview = Settings['previewModelShare']['output'];
export async function acceptInvite(
  rpc: SettingsRpc,
  raw: string,
  current: () => boolean,
  review: (preview: Preview) => Promise<boolean>,
) {
  const uri = raw.trim();
  if (uri.length > 16384 || !/^maka:\/\/model\/v1\?payload=[A-Za-z0-9_-]+$/.test(uri))
    throw new LocalizedSettingsError('Invalid model invitation.');
  const preview = await rpc.query('settings', 'previewModelShare', { uri });
  if (!current()) return false;
  if (preview.isSelf || !/^[a-f0-9]{32}$/i.test(preview.shareId))
    throw new LocalizedSettingsError('Invalid model invitation.');
  if (preview.expired) throw new LocalizedSettingsError('Expired');
  if (!(await review(preview)) || !current()) return false;
  if (
    preview.inviteExpiresAtMs <= Date.now() ||
    (preview.grantExpiresAtMs != null && preview.grantExpiresAtMs <= Date.now())
  )
    throw new LocalizedSettingsError('Expired');
  await rpc.mutate(
    'settings',
    'connectModelShare',
    { expectedShareId: preview.shareId },
    { secret: uri },
  );
  return true;
}
