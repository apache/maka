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
  DictationAudioDestination,
  DictationPolicy,
  DictationProtocol,
  SettingsDictationChoice,
  SettingsDictationResolved,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

export const LEGACY_DICTATION_CONNECTION_ID = 'legacy';

const NON_OPENAI_AUDIO_PROVIDERS = new Set([
  'anthropic',
  'google',
  'cohere',
  'kimi-coding-plan',
  'minimax-coding-plan',
  'MiniMax',
  'MiniMax-cn',
  'openai-codex',
  'github-copilot',
  'xai-oauth',
]);

export function isOfficialDeepSeekBaseUrl(baseUrl: string): boolean {
  const normalized = baseUrl.trim().replace(/\/+$/, '');
  return normalized === 'https://api.deepseek.com' || normalized === 'https://api.deepseek.com/v1';
}

export function isLoopbackBaseUrl(baseUrl: string): boolean {
  try {
    const parsed = new URL(baseUrl.trim());
    const host = parsed.hostname.toLowerCase().replace(/^\[|\]$/g, '');
    if (host === 'localhost' || host === 'localhost.' || host === '::1') return true;
    if (/^127(?:\.\d{1,3}){3}$/.test(host)) return true;
    return false;
  } catch {
    return false;
  }
}

export function isConnectionEligibleForDictationForm(
  providerName: string,
  baseUrl: string,
): { eligible: boolean; apiKeyRequired: boolean; isLoopback: boolean } {
  const trimmed = baseUrl.trim();
  if (!trimmed) return { eligible: false, apiKeyRequired: true, isLoopback: false };
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return { eligible: false, apiKeyRequired: true, isLoopback: false };
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return { eligible: false, apiKeyRequired: true, isLoopback: false };
  }
  if (parsed.username || parsed.password || parsed.search || parsed.hash) {
    return { eligible: false, apiKeyRequired: true, isLoopback: false };
  }
  if (providerName === 'deepseek' && isOfficialDeepSeekBaseUrl(trimmed)) {
    return { eligible: true, apiKeyRequired: true, isLoopback: false };
  }
  if (NON_OPENAI_AUDIO_PROVIDERS.has(providerName)) {
    return { eligible: false, apiKeyRequired: true, isLoopback: false };
  }
  const loopback = isLoopbackBaseUrl(trimmed);
  if (!loopback && parsed.protocol !== 'https:') {
    return { eligible: false, apiKeyRequired: true, isLoopback: false };
  }
  const keylessProvider =
    providerName === 'ollama' || providerName === 'lm-studio' || providerName === 'localai';
  return {
    eligible: true,
    apiKeyRequired: !loopback && !keylessProvider,
    isLoopback: loopback,
  };
}

export function normalizeOptionalHint(value: string | null | undefined): string | undefined {
  const trimmed = (value ?? '').trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

export function canonicalDictationPolicy(policy: DictationPolicy): DictationPolicy {
  const next: DictationPolicy = {};
  if (policy.target) {
    const model =
      policy.target.protocol === 'openai_audio_transcriptions'
        ? normalizeOptionalHint(policy.target.model)
        : undefined;
    next.target = {
      kind: 'connection',
      connectionId: policy.target.connectionId.trim(),
      protocol: policy.target.protocol,
      ...(model ? { model } : {}),
    };
  }
  if (policy.allowLoopback) next.allowLoopback = true;
  const language = normalizeOptionalHint(policy.language);
  if (language) next.language = language;
  const prompt = normalizeOptionalHint(policy.prompt);
  if (prompt) next.prompt = prompt;
  return next;
}

export function buildDictationPolicyForConnection(
  current: DictationPolicy,
  choice: SettingsDictationChoice,
  protocolOverride?: DictationProtocol,
  modelOverride?: string | null,
): DictationPolicy {
  const protocol =
    protocolOverride && choice.supportedProtocols.includes(protocolOverride)
      ? protocolOverride
      : choice.defaultProtocol;
  const sameConnection = current.target?.connectionId === choice.basis.connectionId;
  const rawModel =
    modelOverride !== undefined
      ? modelOverride
      : sameConnection && current.target?.protocol === protocol
        ? current.target.model
        : choice.defaultModel;
  return canonicalDictationPolicy({
    ...current,
    target: {
      kind: 'connection',
      connectionId: choice.basis.connectionId,
      protocol,
      model: protocol === 'openai_audio_transcriptions' ? rawModel : undefined,
    },
  });
}

export type EffectiveDictationSelection =
  | {
      kind: 'choice';
      choice: SettingsDictationChoice;
      protocol: DictationProtocol;
      model: string | null;
      audioDestination: DictationAudioDestination;
      ready: boolean;
      blockedReason: string | null;
    }
  | {
      kind: 'legacy';
      audioDestination: 'remote_endpoint';
    }
  | {
      kind: 'none';
    };

export function resolveEffectiveDictationSelection(params: {
  policy: DictationPolicy;
  choices: readonly SettingsDictationChoice[];
  resolved: SettingsDictationResolved | null;
  legacyStorageSelection: string;
  hasLegacyKey: boolean;
}): EffectiveDictationSelection {
  const { policy, choices, resolved, legacyStorageSelection, hasLegacyKey } = params;

  if (legacyStorageSelection === LEGACY_DICTATION_CONNECTION_ID && !policy.target && hasLegacyKey) {
    return { kind: 'legacy', audioDestination: 'remote_endpoint' };
  }

  const targetId = policy.target?.connectionId ?? '';
  if (targetId) {
    const choice = choices.find((item) => item.basis.connectionId === targetId);
    if (choice) {
      const protocol = policy.target!.protocol;
      const model =
        protocol === 'deepseek_tools_asr'
          ? null
          : (normalizeOptionalHint(policy.target!.model) ?? choice.defaultModel ?? null);
      const blockedReason = !choice.supportedProtocols.includes(protocol)
        ? 'unsupported_protocol'
        : choice.blockedReason
          ? choice.blockedReason
          : protocol === 'openai_audio_transcriptions' && !model
            ? 'missing_model'
            : null;
      return {
        kind: 'choice',
        choice,
        protocol,
        model,
        audioDestination: choice.audioDestination,
        ready: blockedReason === null,
        blockedReason,
      };
    }
  }

  if (legacyStorageSelection && legacyStorageSelection !== LEGACY_DICTATION_CONNECTION_ID) {
    const legacyChoice = choices.find((item) => item.basis.connectionId === legacyStorageSelection);
    if (legacyChoice) {
      return {
        kind: 'choice',
        choice: legacyChoice,
        protocol: legacyChoice.defaultProtocol,
        model: legacyChoice.defaultModel ?? null,
        audioDestination: legacyChoice.audioDestination,
        ready: legacyChoice.ready,
        blockedReason: legacyChoice.blockedReason ?? null,
      };
    }
  }

  if (resolved) {
    const choice = choices.find((item) => item.basis.connectionId === resolved.basis.connectionId);
    if (choice) {
      return {
        kind: 'choice',
        choice,
        protocol: resolved.protocol,
        model: resolved.model ?? null,
        audioDestination: resolved.audioDestination,
        ready: resolved.ready,
        blockedReason: resolved.blockedReason ?? null,
      };
    }
  }

  const readyChoices = choices.filter((item) => item.ready);
  if (readyChoices.length === 1) {
    const only = readyChoices[0]!;
    return {
      kind: 'choice',
      choice: only,
      protocol: only.defaultProtocol,
      model: only.defaultModel ?? null,
      audioDestination: only.audioDestination,
      ready: true,
      blockedReason: null,
    };
  }

  if (hasLegacyKey && !choices.length) {
    return { kind: 'legacy', audioDestination: 'remote_endpoint' };
  }

  return { kind: 'none' };
}

export function dictationProtocolLabelKey(protocol: DictationProtocol): string {
  return protocol === 'deepseek_tools_asr'
    ? 'DeepSeek ASR'
    : 'OpenAI-compatible (/v1/audio/transcriptions)';
}

export function dictationSummaryParts(
  enabled: boolean,
  selection: EffectiveDictationSelection,
):
  | { kind: 'off' }
  | { kind: 'legacy' }
  | { kind: 'unconfigured' }
  | { kind: 'configured'; name: string; detail: string | null } {
  if (!enabled) return { kind: 'off' };
  if (selection.kind === 'legacy') return { kind: 'legacy' };
  if (selection.kind === 'none') return { kind: 'unconfigured' };
  const detail =
    selection.protocol === 'openai_audio_transcriptions'
      ? (selection.model ?? selection.choice.endpointHost ?? null)
      : (selection.choice.endpointHost ?? null);
  return {
    kind: 'configured',
    name: selection.choice.name,
    detail,
  };
}
