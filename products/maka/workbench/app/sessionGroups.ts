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

import type { Host, Input, Output } from './host';
import { errorMessage, message as uiMessage, UiError } from './text';

export type SessionGroup = Output<'agent', 'sessionGroups'>['groups'][number];
export type SessionGroupsView = Output<'agent', 'sessionGroups'>;
export type SessionGroupChange = Input<'agent', 'changeSessionGroup'>;
export type SessionGroupResult = Output<'agent', 'changeSessionGroup'>;

type GroupControlHost = Pick<
  Host,
  'control' | 'pendingControls' | 'recoverControl' | 'dismissControl'
>;

const UNCONFIRMED = 'The original result is unconfirmed. Check its receipt.' as const;
const ENDED_BEFORE_DISPATCH = 'client operation ended before dispatch';

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function recordedOutcome(reply: unknown): Record<string, unknown> {
  const receipt = record(reply) && record(reply.receipt) ? reply.receipt : null;
  if (receipt?.kind === 'unavailable' && typeof receipt.diagnostic === 'string')
    throw new Error(receipt.diagnostic);
  if (receipt?.kind !== 'recorded' || !record(receipt.outcome)) throw new UiError(UNCONFIRMED);
  return receipt.outcome;
}

async function reconcilePendingGroupControls(host: GroupControlHost): Promise<void> {
  const originals = (await host.pendingControls()).filter(
    (op) => op.method === 'changeSessionGroup',
  );
  for (const original of originals) {
    let reply: unknown;
    try {
      reply = await host.recoverControl(original.id);
    } catch (reason) {
      if (errorMessage(reason) === ENDED_BEFORE_DISPATCH) continue;
      throw reason;
    }
    const outcome = recordedOutcome(reply);
    if (outcome.kind === 'unresolved') throw new UiError(UNCONFIRMED);
    if (outcome.kind === 'unknown') await host.dismissControl(original.id);
  }
}

async function mutateSessionGroup(
  host: GroupControlHost,
  change: SessionGroupChange,
): Promise<SessionGroupResult> {
  await reconcilePendingGroupControls(host);
  const { operationId, reply } = await host.control('changeSessionGroup', change);
  const outcome = recordedOutcome(reply);
  if (outcome.kind === 'unknown' && typeof operationId === 'string')
    await host.dismissControl(operationId).catch(() => {});
  if (outcome.kind === 'not_executed')
    throw new UiError('{action} did not run. Try again.', { action: uiMessage('Update group') });
  if (outcome.kind !== 'returned' || !record(outcome.result)) throw new UiError(UNCONFIRMED);
  const { result } = outcome;
  if (result.kind === 'failure' && typeof result.diagnostic === 'string')
    throw new Error(result.diagnostic);
  if (result.kind !== 'success' || !record(result.value)) throw new UiError(UNCONFIRMED);
  return result.value as SessionGroupResult;
}

export async function createSessionGroup(
  host: GroupControlHost,
  rawName: string,
): Promise<SessionGroup> {
  const name = rawName.trim();
  if (!name) throw new UiError('Enter a group name.');
  const result = await mutateSessionGroup(host, { kind: 'create', name });
  if (result.kind === 'group') return result.group;
  throw new UiError('Could not create the group.');
}

export async function renameSessionGroup(
  host: GroupControlHost,
  groupId: string,
  rawName: string,
): Promise<SessionGroup> {
  const name = rawName.trim();
  if (!name) throw new UiError('Enter a group name.');
  const result = await mutateSessionGroup(host, { kind: 'rename', groupId, name });
  if (result.kind === 'group') return result.group;
  if (result.kind === 'not_found') throw new UiError('Group not found.');
  throw new UiError('Could not rename the group.');
}

export async function deleteSessionGroup(host: GroupControlHost, groupId: string): Promise<void> {
  const result = await mutateSessionGroup(host, { kind: 'delete', groupId });
  if (result.kind === 'deleted' || result.kind === 'not_found') return;
  throw new UiError('Could not delete the group.');
}

export async function assignSessionToGroup(
  host: GroupControlHost,
  sessionId: string,
  groupId: string | null,
): Promise<void> {
  const result = await mutateSessionGroup(host, { kind: 'assign_session', sessionId, groupId });
  if (result.kind === 'session_updated') return;
  if (result.kind === 'not_found') throw new UiError('Group or conversation not found.');
  throw new UiError('Could not update the conversation group.');
}
