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
import {
  type DictationBasis,
  hostMutate,
  hostQuery,
  MutationNotSubmitted,
  onWatchAvailability,
  watchHost,
} from '../bridge';
import { tr } from '../locale';
import {
  type DictationPolishReply,
  type HostDictationPolicySnapshot,
  HostDictationPolicyStore,
  type HostPolishContext,
  isUnsupportedPolishRejection,
  runDictationPolish,
  SharedHostPolicyWatchManager,
  shouldAttemptHostPolish,
  supportsCloudDictation,
} from './dictationPolicy';
import { activeHostInfo } from './hostPool';

type Connections = ServiceMethods['settings']['dictationConnections']['output'];
type WatchedPreferences = ServiceMethods['settings']['watchAssistantPreferences']['output'];

const policyStore = new HostDictationPolicyStore();
const watchManager = new SharedHostPolicyWatchManager(policyStore);
let watchSeq = 0;

export function choiceId(basis: DictationBasis | null) {
  return basis ? JSON.stringify([basis.connectionId, basis.revision]) : 'local';
}

export function connections(rootId: string, generation: number) {
  return hostQuery<Connections>('settings', 'dictationConnections', {}, rootId, generation);
}

export async function dictationSource(rootId: string, generation: number | undefined) {
  if (generation === undefined || !supportsCloudDictation(platform.os)) return null;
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
): HostDictationPolicySnapshot | undefined {
  return policyStore.getPolicy(rootId, generation);
}

/**
 * Subscribes to the Host's `settings.watchAssistantPreferences` stream so
 * changes to dictation language or polish enablement on desktop sync to mobile
 * immediately, without leaking older connection generations.
 */
export function subscribeHostDictationPolicy(
  rootId: string,
  generation: number | undefined,
): () => void {
  if (generation === undefined) {
    if (!watchManager.hasActiveWatch(rootId)) {
      policyStore.deleteHost(rootId);
    }
    return () => {};
  }
  const info = activeHostInfo(rootId);
  if (!info || info.generation !== generation || !info.endpoints.includes('settings')) {
    if (watchManager.refCount(rootId, generation) === 0) {
      policyStore.clearPolicy(rootId, generation);
    }
    return () => {};
  }
  return watchManager.acquire(rootId, generation, (onPolicy, onError) => {
    const stop = watchHost<WatchedPreferences>(
      rootId,
      generation,
      'dictationPolicy:' + rootId + ':' + ++watchSeq,
      'watchAssistantPreferences',
      {},
      (prefs) => {
        if (activeHostInfo(rootId)?.generation !== generation) return;
        onPolicy({
          language: prefs.dictation?.language ?? null,
          polishEnabled: prefs.dictation?.polish?.enabled,
        });
      },
      () => {
        // Clear cached policy if the live stream ends or is unavailable so
        // stale polish enablement never keeps uploading transcripts.
        onError();
      },
      undefined,
      'settings',
    );
    onWatchAvailability(stop.setAvailable);
    return { stop };
  });
}

function polishContext(rootId: string, generation: number): HostPolishContext {
  const info = activeHostInfo(rootId);
  const connected = Boolean(info && info.generation === generation);
  const policy = policyStore.getPolicy(rootId, generation);
  return {
    connected,
    hasAgentEndpoint: Boolean(connected && info?.endpoints.includes('agent')),
    hostPolishEnabled: policy?.polishEnabled,
    unsupported: policyStore.isPolishUnsupported(rootId, generation),
  };
}

export function canAttemptHostPolish(
  rootId: string,
  generation: number | undefined,
  rawText: string,
): boolean {
  if (generation === undefined) return false;
  return shouldAttemptHostPolish(rawText, polishContext(rootId, generation));
}

/**
 * Safely invokes `agent.polishDictation` on the paired Host when connected,
 * explicitly enabled, and supported. Falls back smoothly to `rawText` when
 * offline, unpaired, disabled, timed out, or unsupported.
 */
export async function polishMobileDictation(
  rootId: string,
  generation: number,
  rawText: string,
): Promise<string> {
  const outcome = await runDictationPolish(
    rawText,
    polishContext(rootId, generation),
    (text) =>
      hostMutate<DictationPolishReply>(
        'agent',
        'polishDictation',
        { rawText: text },
        { rootId, generation },
      ),
    {
      isRejected: (cause) =>
        cause instanceof MutationNotSubmitted && isUnsupportedPolishRejection(cause),
    },
  );
  if (outcome.unsupported) {
    policyStore.markPolishUnsupported(rootId, generation);
  }
  return outcome.text;
}
