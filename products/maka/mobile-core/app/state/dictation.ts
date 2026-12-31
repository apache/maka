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

import { platform } from 'nsh';
import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods';
import { type DictationBasis, hostMutate, hostQuery, MutationNotSubmitted } from '../bridge';
import { tr } from '../locale';
import {
  type DictationPolishReply,
  type HostPolishContext,
  isUnsupportedPolishRejection,
  runDictationPolish,
  shouldAttemptHostPolish,
  supportsCloudDictation,
} from './dictationPolicy';
import { activeHostInfo } from './hostPool';

type Connections = ServiceMethods['settings']['dictationConnections']['output'];
type AssistantPreferences = ServiceMethods['settings']['assistantPreferences']['output'];

export interface CachedHostDictationPolicy {
  language?: string | null;
  polishEnabled?: boolean;
}

const hostPolicyCache = new Map<string, CachedHostDictationPolicy>();
const hostPolicyInFlight = new Set<string>();
const unsupportedPolishHosts = new Set<string>();

function hostKey(rootId: string, generation: number): string {
  return JSON.stringify([rootId, generation]);
}

export function choiceId(basis: DictationBasis | null) {
  return basis ? JSON.stringify([basis.connectionId, basis.revision]) : 'local';
}

export function connections(rootId: string, generation: number) {
  return hostQuery<Connections>('settings', 'dictationConnections', {}, rootId, generation);
}

export async function dictationSource(rootId: string, generation: number) {
  if (!supportsCloudDictation(platform.os)) return null;
  const saved = activeHostInfo(rootId)?.dictation;
  if (!saved) return null;
  const options = await connections(rootId, generation);
  const match = options.find((option) => choiceId(option.basis) === choiceId(saved));
  const active = activeHostInfo(rootId);
  if (
    !match ||
    active?.generation !== generation ||
    !active.dictation ||
    choiceId(active.dictation) !== choiceId(saved)
  )
    throw new Error(tr('Connection is unavailable'));
  return match.basis;
}

export function cachedHostDictationPolicy(
  rootId: string,
  generation: number | undefined,
): CachedHostDictationPolicy | undefined {
  if (generation === undefined) return undefined;
  return hostPolicyCache.get(hostKey(rootId, generation));
}

/**
 * Quietly fetches Host dictation policy (language & polish toggle) in the
 * background when connected so dictation start stays zero-latency and offline-safe.
 */
export function prefetchHostDictationPolicy(rootId: string, generation: number): void {
  const key = hostKey(rootId, generation);
  if (hostPolicyCache.has(key) || hostPolicyInFlight.has(key)) return;
  const info = activeHostInfo(rootId);
  if (!info || info.generation !== generation || !info.endpoints.includes('settings')) return;
  hostPolicyInFlight.add(key);
  void hostQuery<AssistantPreferences>('settings', 'assistantPreferences', {}, rootId, generation)
    .then(
      (prefs) => {
        if (activeHostInfo(rootId)?.generation !== generation) return;
        hostPolicyCache.set(key, {
          language: prefs.dictation?.language ?? null,
          polishEnabled: prefs.dictation?.polish?.enabled,
        });
      },
      () => {
        // Offline or older Host without dictation policy; fall back smoothly.
      },
    )
    .finally(() => {
      hostPolicyInFlight.delete(key);
    });
}

function polishContext(rootId: string, generation: number): HostPolishContext {
  const info = activeHostInfo(rootId);
  const connected = Boolean(info && info.generation === generation);
  const policy = cachedHostDictationPolicy(rootId, generation);
  return {
    connected,
    hasAgentEndpoint: Boolean(connected && info?.endpoints.includes('agent')),
    hostPolishEnabled: policy?.polishEnabled,
    unsupported: unsupportedPolishHosts.has(hostKey(rootId, generation)),
  };
}

export function canAttemptHostPolish(rootId: string, generation: number, rawText: string): boolean {
  return shouldAttemptHostPolish(rawText, polishContext(rootId, generation));
}

/**
 * Safely invokes `agent.polishDictation` on the paired Host when connected and
 * supported. Falls back smoothly to `rawText` when offline, unpaired, disabled,
 * timed out, or unsupported.
 */
export async function polishMobileDictation(
  rootId: string,
  generation: number,
  rawText: string,
): Promise<string> {
  const key = hostKey(rootId, generation);
  const outcome = await runDictationPolish(
    rawText,
    polishContext(rootId, generation),
    (text) =>
      hostMutate<DictationPolishReply>(
        'agent',
        'polishDictation',
        { rawText: text },
        {
          rootId,
          generation,
        },
      ),
    {
      isRejected: (cause) =>
        cause instanceof MutationNotSubmitted && isUnsupportedPolishRejection(cause),
    },
  );
  if (outcome.unsupported) {
    unsupportedPolishHosts.add(key);
  }
  return outcome.text;
}
