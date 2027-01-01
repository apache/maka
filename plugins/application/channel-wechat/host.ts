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

import type { SavedAccount, LoginEvent } from '../channel-access/contract.js';
import type {
  HostInstanceContext,
  HostObservation,
  RequestContext,
} from '../../../packages/plugin-sdk/src/index.js';
import {
  WECHAT_CONTROL_CONTRACT,
  type CancelQrLoginInput,
  type PollQrLoginInput,
  type StartQrLoginInput,
} from './contract.js';
import {
  WechatRuntimeCoordinator,
  type AdmissionResult,
  type ChannelRuntimeClient,
  type CoordinatorOptions,
  type CredentialReadResult,
  type FenceResult,
  type HttpClient,
  type OutboxAckResult,
  type OutboxPullResult,
  type WorkerAccountRecord,
} from './worker.js';

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

function unwrapMutationReply<T>(reply: unknown): T {
  const receipt = isRecord(reply) && isRecord(reply.receipt) ? reply.receipt : null;
  if (receipt?.kind === 'unavailable' && typeof receipt.diagnostic === 'string') {
    throw new Error(receipt.diagnostic);
  }
  const outcome =
    receipt?.kind === 'recorded' && isRecord(receipt.outcome) ? receipt.outcome : null;
  if (outcome?.kind !== 'returned') {
    throw new Error(`channel_runtime_mutation_failed:${String(outcome?.kind ?? 'unknown')}`);
  }
  const result = outcome.result;
  if (!isRecord(result)) {
    throw new Error('channel_runtime_invalid_result');
  }
  if (result.kind === 'failure' && typeof result.diagnostic === 'string') {
    throw new Error(result.diagnostic);
  }
  if (result.kind !== 'success') {
    throw new Error(`channel_runtime_unexpected_result:${String(result.kind)}`);
  }
  return result.value as T;
}

function createHostChannelRuntimeClient(host: HostInstanceContext): ChannelRuntimeClient {
  return {
    async listWorkerAccounts(channelKind?: string): Promise<WorkerAccountRecord[]> {
      const response = (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelWorkerAccounts',
        input: channelKind ? { channelKind } : {},
      })) as { accounts?: WorkerAccountRecord[] };
      return Array.isArray(response?.accounts) ? response.accounts : [];
    },
    async readCredential(id: string, generation: number): Promise<CredentialReadResult> {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelCredentialRead',
        input: { id, generation },
      })) as CredentialReadResult;
    },
    async writeCredential(id: string, generation: number, secret: string): Promise<FenceResult> {
      const reply = await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method: 'channelCredentialWrite',
        operationId: crypto.randomUUID(),
        input: { id, generation, clear: false },
        attachments: { secret: { text: secret } },
      });
      return unwrapMutationReply<FenceResult>(reply);
    },
    async reportStatus(
      id: string,
      generation: number,
      status: string,
      detail?: string | null,
    ): Promise<FenceResult> {
      const reply = await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method: 'channelStatusReport',
        operationId: crypto.randomUUID(),
        input: detail ? { id, generation, status, detail } : { id, generation, status },
      });
      return unwrapMutationReply<FenceResult>(reply);
    },
    async submitInbound(input): Promise<AdmissionResult> {
      const reply = await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method: 'channelInboundSubmit',
        operationId: crypto.randomUUID(),
        input,
      });
      return unwrapMutationReply<AdmissionResult>(reply);
    },
    async pullOutbox(id: string, generation: number, limit?: number): Promise<OutboxPullResult> {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelOutboxPull',
        input: limit === undefined ? { id, generation } : { id, generation, limit },
      })) as OutboxPullResult;
    },
    async ackOutbox(input): Promise<OutboxAckResult> {
      const reply = await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method: 'channelOutboxAck',
        operationId: crypto.randomUUID(),
        input: input.error
          ? {
              id: input.id,
              generation: input.generation,
              outboxId: input.outboxId,
              outcome: input.outcome,
              error: input.error,
            }
          : {
              id: input.id,
              generation: input.generation,
              outboxId: input.outboxId,
              outcome: input.outcome,
            },
      });
      return unwrapMutationReply<OutboxAckResult>(reply);
    },
    async ackFeedback(
      id: string,
      generation: number,
      throughSequence: number,
    ): Promise<FenceResult> {
      const reply = await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method: 'channelFeedbackAck',
        operationId: crypto.randomUUID(),
        input: { id, generation, throughSequence },
      });
      return unwrapMutationReply<FenceResult>(reply);
    },
  };
}

function createHostHttpClient(host: RequestContext): HttpClient {
  return {
    async fetch(request) {
      return await host.invoke({
        operation: 'fetch',
        url: request.url,
        method: request.method ?? 'GET',
        headers: request.headers ?? {},
        body: request.body ?? null,
        timeoutMs: request.timeoutMs,
      });
    },
  };
}

let coordinator: WechatRuntimeCoordinator | null = null;

function activeCoordinator(): WechatRuntimeCoordinator {
  if (!coordinator) {
    throw new Error('wechat_channel_not_active');
  }
  return coordinator;
}

function positiveNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : undefined;
}

function coordinatorOptionsFromConfiguration(
  configuration: unknown,
): CoordinatorOptions | undefined {
  if (!isRecord(configuration)) return undefined;
  const options: CoordinatorOptions = {};
  if (configuration.allowLoopbackHttp === true) options.allowLoopbackHttp = true;
  const reconcileIntervalMs = positiveNumber(configuration.reconcileIntervalMs);
  if (reconcileIntervalMs !== undefined) options.reconcileIntervalMs = reconcileIntervalMs;
  const longPollTimeoutMs = positiveNumber(configuration.longPollTimeoutMs);
  if (longPollTimeoutMs !== undefined) options.longPollTimeoutMs = longPollTimeoutMs;
  const sendMessageTimeoutMs = positiveNumber(configuration.sendMessageTimeoutMs);
  if (sendMessageTimeoutMs !== undefined) options.sendMessageTimeoutMs = sendMessageTimeoutMs;
  const outboxIdlePollMs = positiveNumber(configuration.outboxIdlePollMs);
  if (outboxIdlePollMs !== undefined) options.outboxIdlePollMs = outboxIdlePollMs;
  const outboxBusyPollMs = positiveNumber(configuration.outboxBusyPollMs);
  if (outboxBusyPollMs !== undefined) options.outboxBusyPollMs = outboxBusyPollMs;
  const backoffBaseMs = positiveNumber(configuration.backoffBaseMs);
  if (backoffBaseMs !== undefined) options.backoffBaseMs = backoffBaseMs;
  const backoffMaxMs = positiveNumber(configuration.backoffMaxMs);
  if (backoffMaxMs !== undefined) options.backoffMaxMs = backoffMaxMs;
  return Object.keys(options).length > 0 ? options : undefined;
}

export async function activate(configuration: unknown, host: HostInstanceContext) {
  if (coordinator) {
    await coordinator.cleanup();
  }
  const runtime = createHostChannelRuntimeClient(host);
  const http = createHostHttpClient(host);
  coordinator = new WechatRuntimeCoordinator(
    runtime,
    http,
    coordinatorOptionsFromConfiguration(configuration),
  );
  coordinator.start();
  return {
    wechat: {
      contract: WECHAT_CONTROL_CONTRACT,
      service: ['service'],
    },
  };
}

export async function cleanup(): Promise<void> {
  const current = coordinator;
  coordinator = null;
  if (current) {
    await current.cleanup();
  }
}

export async function close(): Promise<void> {
  await cleanup();
}

export const service = {
  async wechatLogin(input: unknown, _observation: HostObservation, context: RequestContext) {
    const { accountId, generation } = input as SavedAccount;
    const owner = activeCoordinator();
    const http = createHostHttpClient(context);
    const emit = (value: LoginEvent) => context.invoke({ operation: 'emit', value });
    let loginId: string | undefined;
    let stopped = false;
    const stop = () => {
      stopped = true;
      if (loginId) owner.cancelQrLogin(loginId);
      loginId = undefined;
    };
    void context.invoke({ operation: 'waitCancelled' }).then(stop, stop);
    try {
      const started = await owner.startQrLogin({ accountId, generation }, http);
      loginId = started.loginId;
      if (stopped) return null;
      await emit({ status: 'waiting', qrContent: started.qrContent, expiresAt: started.expiresAt });
      let scanned = false;
      while (!stopped) {
        const result = await owner.pollQrLogin(started.loginId, http);
        if (stopped) break;
        if (result.status !== 'waiting' && result.status !== 'scanned') {
          await emit({
            status:
              result.status === 'confirmed' || result.status === 'expired'
                ? result.status
                : 'failed',
          });
          break;
        }
        if (result.status === 'scanned' && !scanned) {
          scanned = true;
          await emit({ status: 'scanned' });
        }
        await new Promise((resolve) => setTimeout(resolve, 1200));
      }
      return null;
    } finally {
      stop();
    }
  },
  async startQrLogin(input: unknown, _observation: HostObservation, context: RequestContext) {
    const requestHttp = createHostHttpClient(context);
    return await activeCoordinator().startQrLogin(input as StartQrLoginInput, requestHttp);
  },
  async pollQrLogin(input: unknown, _observation: HostObservation, context: RequestContext) {
    const { loginId } = input as PollQrLoginInput;
    const requestHttp = createHostHttpClient(context);
    return await activeCoordinator().pollQrLogin(loginId, requestHttp);
  },
  async cancelQrLogin(input: unknown, _observation: HostObservation, _context: RequestContext) {
    const { loginId } = input as CancelQrLoginInput;
    return activeCoordinator().cancelQrLogin(loginId);
  },
  async reconcileNow(_input: unknown, _observation: HostObservation, _context: RequestContext) {
    const activeAccounts = await activeCoordinator().reconcileNow();
    return { activeAccounts };
  },
  accountProfiles(_input: unknown, _observation: HostObservation, _context: RequestContext) {
    return activeCoordinator().accountProfiles();
  },
};
