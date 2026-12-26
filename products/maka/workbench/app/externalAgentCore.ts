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
  AgentExternalAcpCandidate,
  AgentExternalRuntimeOption,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

export function filterAcpCandidates(
  candidates: readonly AgentExternalAcpCandidate[],
  query: string,
): AgentExternalAcpCandidate[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...candidates];
  return candidates.filter(
    (candidate) =>
      candidate.name.toLowerCase().includes(needle) ||
      candidate.executable.toLowerCase().includes(needle) ||
      candidate.args.some((arg) => arg.toLowerCase().includes(needle)),
  );
}

export function resolveConfiguredAcpCandidateId(
  candidate: Pick<AgentExternalAcpCandidate, 'configuredId'>,
  runtimes: readonly Pick<AgentExternalRuntimeOption, 'id' | 'kind'>[],
): string | null {
  const id = candidate.configuredId;
  if (!id) return null;
  return runtimes.some((runtime) => runtime.id === id && runtime.kind === 'acp') ? id : null;
}

export function canUseAcpCandidate(
  candidate: Pick<AgentExternalAcpCandidate, 'name' | 'executable' | 'configuredId'>,
  runtimes: readonly Pick<AgentExternalRuntimeOption, 'id' | 'kind'>[],
): boolean {
  return (
    resolveConfiguredAcpCandidateId(candidate, runtimes) === null &&
    candidate.name.trim().length > 0 &&
    candidate.executable.trim().length > 0
  );
}

export function needsAcpExecutionConsent(draft: {
  wasEnabled: boolean;
  acknowledged: boolean;
}): boolean {
  return !draft.wasEnabled && !draft.acknowledged;
}

export function needsAcpSaveConsent(draft: {
  enabled: boolean;
  wasEnabled: boolean;
  acknowledged: boolean;
}): boolean {
  return draft.enabled && needsAcpExecutionConsent(draft);
}

export type ExternalAcpTestOutcome =
  | { kind: 'connected'; protocolVersion: string; agent?: string | null }
  | { kind: 'not_found' }
  | { kind: 'unsupported'; detail: string }
  | { kind: 'failed'; detail: string };

export type AcpConnectionTestState =
  | { kind: 'idle' }
  | { kind: 'testing' }
  | { kind: 'connected'; protocolVersion: string; agent: string | null }
  | { kind: 'failed'; reason: 'not_found' | 'unsupported' | 'failed'; detail: string | null };

export function connectionTestFromOutcome(result: ExternalAcpTestOutcome): AcpConnectionTestState {
  switch (result.kind) {
    case 'connected':
      return {
        kind: 'connected',
        protocolVersion: result.protocolVersion,
        agent: result.agent ?? null,
      };
    case 'not_found':
      return { kind: 'failed', reason: 'not_found', detail: null };
    case 'unsupported':
      return { kind: 'failed', reason: 'unsupported', detail: result.detail };
    case 'failed':
      return { kind: 'failed', reason: 'failed', detail: result.detail };
  }
}

export function formatConnectedAcpSummary(protocolVersion: string, agent: string | null): string {
  return agent ? `${agent} (${protocolVersion})` : protocolVersion;
}

export function shouldResetConnectionTest(patch: {
  executable?: unknown;
  argsText?: unknown;
  envText?: unknown;
}): boolean {
  return (
    patch.executable !== undefined || patch.argsText !== undefined || patch.envText !== undefined
  );
}
