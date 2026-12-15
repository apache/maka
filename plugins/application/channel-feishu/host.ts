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
  HostInstanceContext,
  HostObservation,
  RequestContext,
} from '../../../packages/plugin-sdk/src/index.js';
import { FEISHU_CONTROL_CONTRACT, type TestConnectionInput } from './contract.js';
import type { HttpClient } from './protocol.js';
import {
  FeishuRuntimeCoordinator,
  type AdmissionResult,
  type ChannelRuntimeClient,
  type CoordinatorOptions,
  type CredentialReadResult,
  type FenceResult,
  type OutboxAckResult,
  type OutboxPullResult,
  type WebSocketClient,
  type WorkerAccountRecord,
} from './worker.js';

const isRecord = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v);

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
  if (!isRecord(result)) throw new Error('channel_runtime_invalid_result');
  if (result.kind === 'failure' && typeof result.diagnostic === 'string') {
    throw new Error(result.diagnostic);
  }
  if (result.kind !== 'success') {
    throw new Error(`channel_runtime_unexpected_result:${String(result.kind)}`);
  }
  return result.value as T;
}

function createHostChannelRuntimeClient(host: HostInstanceContext): ChannelRuntimeClient {
  const mutate = async <T>(method: string, input: Record<string, unknown>): Promise<T> =>
    unwrapMutationReply<T>(
      await host.invoke({
        operation: 'mutate',
        import: 'channelRuntime',
        method,
        operationId: crypto.randomUUID(),
        input,
      }),
    );

  return {
    async listWorkerAccounts(channelKind?: string): Promise<WorkerAccountRecord[]> {
      const res = (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelWorkerAccounts',
        input: channelKind ? { channelKind } : {},
      })) as { accounts?: WorkerAccountRecord[] };
      return Array.isArray(res?.accounts) ? res.accounts : [];
    },
    async readCredential(id: string, generation: number): Promise<CredentialReadResult> {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelCredentialRead',
        input: { id, generation },
      })) as CredentialReadResult;
    },
    reportStatus: (id, generation, status, detail) =>
      mutate<FenceResult>(
        'channelStatusReport',
        detail ? { id, generation, status, detail } : { id, generation, status },
      ),
    submitInbound: (input) => mutate<AdmissionResult>('channelInboundSubmit', input),
    async pullOutbox(id: string, generation: number, limit?: number): Promise<OutboxPullResult> {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelOutboxPull',
        input: limit === undefined ? { id, generation } : { id, generation, limit },
      })) as OutboxPullResult;
    },
    ackOutbox: (input) =>
      mutate<OutboxAckResult>(
        'channelOutboxAck',
        input.error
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
      ),
    ackFeedback: (id, generation, throughSequence) =>
      mutate<FenceResult>('channelFeedbackAck', { id, generation, throughSequence }),
    async putMedia(input) {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelMediaPut',
        input,
      })) as Awaited<ReturnType<NonNullable<ChannelRuntimeClient['putMedia']>>>;
    },
    async getMedia(id, generation, mediaId) {
      return (await host.invoke({
        operation: 'call',
        import: 'channelRuntime',
        method: 'channelMediaGet',
        input: { id, generation, mediaId },
      })) as Awaited<ReturnType<NonNullable<ChannelRuntimeClient['getMedia']>>>;
    },
  };
}

const createHostHttpClient = (host: RequestContext): HttpClient => ({
  fetch: (req) =>
    host.invoke({
      operation: 'fetch',
      url: req.url,
      method: req.method ?? 'GET',
      headers: req.headers ?? {},
      body: req.body ?? null,
      ...(req.bodyBinary ? { bodyBinary: true } : {}),
      ...(req.responseBinary ? { responseBinary: true } : {}),
      ...(req.maxResponseBytes !== undefined ? { maxResponseBytes: req.maxResponseBytes } : {}),
      timeoutMs: req.timeoutMs,
    }),
});

const createHostWebSocketClient = (host: HostInstanceContext): WebSocketClient => ({
  connect: (url, headers, protocols) =>
    host.invoke({
      operation: 'webSocketConnect',
      url,
      ...(headers ? { headers } : {}),
      ...(protocols ? { protocols } : {}),
    }),
  async send(socketId, data, binary) {
    await host.invoke({ operation: 'webSocketSend', socketId, data, binary });
  },
  recv: (socketId) => host.invoke({ operation: 'webSocketRecv', socketId }),
  async close(socketId, code, reason) {
    await host.invoke({
      operation: 'webSocketClose',
      socketId,
      code: code ?? null,
      reason: reason ?? null,
    });
  },
});

let coordinator: FeishuRuntimeCoordinator | null = null;

function activeCoordinator(): FeishuRuntimeCoordinator {
  if (!coordinator) throw new Error('feishu_channel_not_active');
  return coordinator;
}

export async function activate(configuration: unknown, host: HostInstanceContext) {
  if (coordinator) await coordinator.cleanup();
  const options: CoordinatorOptions | undefined =
    isRecord(configuration) && configuration.allowLoopbackHttp === true
      ? { allowLoopbackHttp: true }
      : undefined;
  coordinator = new FeishuRuntimeCoordinator(
    createHostChannelRuntimeClient(host),
    createHostHttpClient(host),
    createHostWebSocketClient(host),
    options,
  );
  coordinator.start();
  return {
    feishu: {
      contract: FEISHU_CONTROL_CONTRACT,
      service: ['service'],
    },
  };
}

export async function cleanup(): Promise<void> {
  const current = coordinator;
  coordinator = null;
  if (current) await current.cleanup();
}

export async function close(): Promise<void> {
  await cleanup();
}

export const service = {
  testConnection(input: unknown, _observation: HostObservation, context: RequestContext) {
    return activeCoordinator().testConnection(
      input as TestConnectionInput,
      createHostHttpClient(context),
    );
  },
  async reconcileNow(_input: unknown, _observation: HostObservation, _context: RequestContext) {
    return { activeAccounts: await activeCoordinator().reconcileNow() };
  },
  accountProfiles(_input: unknown, _observation: HostObservation, _context: RequestContext) {
    return activeCoordinator().accountProfiles();
  },
};
