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

import { computed, effect, signal } from 'nsh';
import {
  isExternalUsageRuntime,
  watchUsageLimits,
  type UsageLimitsHost,
  type UsageObservation,
} from '../../../../workbench/app/usageLimitsReading';
import type { UsageLimit } from '../../../../workbench/app/usageLimitsPresentation';
import { activeHostInfo } from '../../state/hostPool';
import { hostQuery, type AgentBackendPreference } from '../../bridge';

export type ChatUsage = { source: string; limits: UsageLimit[] } | null;

export function chatUsage(
  rootId: string,
  active: () => boolean,
  backend: () => AgentBackendPreference | null,
) {
  const observation = signal<UsageObservation | null>(null);
  const connection = computed(() => {
    const current = backend();
    return current?.kind === 'model' ? current.connectionId : null;
  });
  const runtime = computed(() => {
    const current = backend();
    return current?.kind === 'executor' ? current.selection.settings.runtime : null;
  });
  const generation = computed(() => {
    if (!active()) return;
    const info = activeHostInfo(rootId);
    return info?.endpoints.includes(connection() ? 'settings' : 'agent')
      ? info.generation
      : undefined;
  });
  effect(() => {
    observation.set(null);
    const session = generation();
    if (session === undefined) return;
    const connectionId = connection();
    const external = runtime();
    const host: UsageLimitsHost = {
      query<T>(endpoint: string, method: string, input: object) {
        return hostQuery<T>(endpoint, method, { ...input }, rootId, session);
      },
    };
    if (connectionId) {
      return watchUsageLimits(host, { kind: 'connection', connectionId }, observation.set);
    }
    if (isExternalUsageRuntime(external)) {
      return watchUsageLimits(host, { kind: 'external', runtime: external }, observation.set);
    }
  });
  return computed<ChatUsage>(() => {
    const current = observation();
    if (!current || current.reading.refreshFailed) return null;
    const result = current.reading.result;
    return result.kind === 'ready' && result.limits.length
      ? { source: current.sourceName, limits: result.limits }
      : null;
  });
}
