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

import type {
  SpaceModelShareCommand,
  SpaceModelShareResult,
  SpaceShareableModels,
  SpaceShareSource,
  SpaceShareSummary,
} from '../../../../packages/plugin-sdk/src/index.js';
import { validateSpaceShareLimits } from '../../../../packages/plugin-sdk/src/space.ts';
import type { Host, Input, Output } from './host';
import type { ModelShareSourceSummary, ModelShareSummary } from './modelShareCore';
import { runInviteWithProgress } from './modelShareCore.ts';
import type { RoomModelShareRequest } from './roomSpacesCore';
import { readSettingsModels } from './settingsModels.ts';
import { settingsValue } from './settingsReply.ts';
import { ActionPending } from './text-value.ts';

function summary(share: ModelShareSummary): SpaceShareSummary {
  return {
    shareId: share.shareId,
    label: share.note,
    status: share.status,
    tokenLimit: share.tokenLimit ?? null,
    tokensUsed: share.tokensUsed,
    expiresAtMs: share.grantExpiresAtMs ?? null,
  };
}

function sourceSummary(source: ModelShareSourceSummary): SpaceShareSource {
  return {
    sourceId: source.sourceId,
    shareId: source.shareId,
    providerName: source.providerName,
    connectionStatus: source.connectionStatus,
    label: source.note,
    status: source.state,
    tokenLimit: source.tokenLimit ?? null,
    tokensUsed: source.tokensUsed,
    expiresAtMs: source.expiresAtMs ?? null,
  };
}

async function listShareableModels(host: Host): Promise<SpaceShareableModels> {
  const [catalog, agents] = await Promise.all([
    readSettingsModels(host, () => true),
    host.query('agent', 'externalAgents', { inspect: true }),
  ]);
  const connections = new Map<string, SpaceShareableModels['connections'][number]>();
  for (const { selection, connectionName, label } of catalog!.choices) {
    const { connectionId, modelId } = selection;
    let connection = connections.get(connectionId);
    if (!connection) {
      connection = { connectionId, connectionName, models: [] };
      connections.set(connectionId, connection);
    }
    connection.models.push({ id: modelId, label });
  }
  return {
    connections: [...connections.values()],
    externalAgents: agents.runtimes
      .filter((agent) => agent.enabled)
      .map(({ id, name }) => ({ id, name })),
  };
}

async function mutate<M extends 'connectModelShare' | 'updateModelShare' | 'revokeModelShare'>(
  host: Host,
  method: M,
  input: Input<'settings', M>,
  ticket?: string,
): Promise<Output<'settings', M>> {
  const { reply } = await host.settingsMutation('settings', method, input, ticket);
  return settingsValue(reply) as Output<'settings', M>;
}

async function execute(host: Host, command: SpaceModelShareCommand) {
  switch (command.op) {
    case 'listShareableModels':
      return listShareableModels(host);
    case 'createInvite': {
      validateSpaceShareLimits(command.input);
      const { scopes, models, label, tokenLimit, expiresAtMs } = command.input;
      const { summary: share, delivery } = await runInviteWithProgress(
        host,
        'createModelShareInvite',
        {
          scope: scopes ?? {
            models: { mode: 'selected', models },
            externalAgents: { mode: 'none' },
          },
          note: label,
          tokenLimit,
          grantExpiresAtMs: expiresAtMs,
        },
      );
      if (!delivery || delivery.shareId !== share.shareId)
        throw new Error('invite_delivery_missing');
      return { ...summary(share), inviteToken: delivery.uri };
    }
    case 'updateShareLimit': {
      validateSpaceShareLimits(command.input);
      const { shareId, tokenLimit, expiresAtMs } = command.input;
      return summary(
        await mutate(host, 'updateModelShare', {
          shareId,
          ...(tokenLimit !== undefined && { tokenLimit }),
          ...(expiresAtMs !== undefined && { grantExpiresAtMs: expiresAtMs }),
        }),
      );
    }
    case 'acceptInvite': {
      const token = command.input?.inviteToken;
      if (typeof token !== 'string' || !token.trim()) throw new Error('model_share_ticket_invalid');
      return sourceSummary(await mutate(host, 'connectModelShare', {}, token));
    }
    case 'listShares': {
      const { shares, sources } = await host.query('settings', 'listModelShares', {});
      return { shares: shares.map(summary), sources: sources.map(sourceSummary) };
    }
    case 'revokeShare': {
      const { revoked } = await mutate(host, 'revokeModelShare', {
        shareId: command.input.shareId,
      });
      return { revoked };
    }
    default:
      throw new Error('settings_input_invalid');
  }
}

const publicErrors = new Set([
  'invite_delivery_missing',
  'settings_input_invalid',
  'model_sharing_unavailable',
  'model_share_ticket_invalid',
  'model share not found',
  'tokenLimit must be positive',
  'expiresAtMs must be positive',
  'invalid pairing URI',
  'invalid Host pairing signature',
  'pairing ticket has expired',
  'invalid pairing JSON',
  'invalid pairing ticket field: note',
  'share scope must select at least one model or external agent',
  'share not found',
  'invalid share secret',
  'share has been revoked',
  'share has expired',
  'share already redeemed',
  'share already redeemed by another peer',
  'invite has expired',
  'model share source was revoked',
  'model share has been revoked',
  'model share has expired',
  'grantExpiresAtMs must be in the future',
  'cannot connect a model share issued by this same Host',
]);

export async function dispatchRoomModelShare(
  host: Host,
  { requestId, command }: RoomModelShareRequest,
  currentToken: () => string | null,
): Promise<SpaceModelShareResult> {
  try {
    const token = currentToken();
    if (!token) throw new Error('model_sharing_unavailable');
    const data = await execute(host, command);
    if (currentToken() !== token) throw new Error('model_sharing_unavailable');
    return { type: 'model_share_result', requestId, ok: true, data };
  } catch (cause) {
    let error = 'model_share_request_failed';
    if (cause instanceof ActionPending) error = 'settings_operation_pending';
    else if (cause instanceof Error && publicErrors.has(cause.message)) error = cause.message;
    return { type: 'model_share_result', requestId, ok: false, error };
  }
}
