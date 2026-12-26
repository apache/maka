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
