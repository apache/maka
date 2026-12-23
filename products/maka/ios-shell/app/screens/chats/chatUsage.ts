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

import { cleanup, computed, effect, signal } from 'nsh';
import {
  isExternalUsageRuntime,
  createUsageLimitsSubscription,
  type UsageTarget,
  type UsageObservation,
} from '../../../../workbench/app/usageLimitsReading';
import type { UsageLimit } from '../../../../workbench/app/usageLimitsPresentation';
import { activeHostInfo, usageHosts } from '../../state/hostPool';
import type { AgentBackendPreference } from '../../bridge';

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
    const info = activeHostInfo(rootId);
    return info?.endpoints.includes(connection() ? 'settings' : 'agent') ? info.generation : null;
  });
  const target = computed<UsageTarget | null>(() => {
    const connectionId = connection();
    if (connectionId) return { kind: 'connection', connectionId };
    const external = runtime();
    return isExternalUsageRuntime(external) ? { kind: 'external', runtime: external } : null;
  });
  effect(() => {
    const current = generation();
    observation.set(null);
    if (current === null) return;
    const subscription = createUsageLimitsSubscription(
      usageHosts.get(rootId, current),
      observation.set,
    );
    cleanup(subscription.dispose);
    effect(() => subscription.sync(target(), active()));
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
