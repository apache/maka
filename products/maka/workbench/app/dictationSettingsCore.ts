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
  DictationPolicy,
  DictationProtocol,
  DictationTarget,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Output } from './host';

export type DictationStatus = Output<'settings', 'dictationStatus'>;
export type DictationChoice = DictationStatus['choices'][number];
export type DictationResolved = NonNullable<DictationStatus['resolved']>;
export type DictationAudioDestination = DictationChoice['audioDestination'];

export type DictationPolicyPatch = {
  target?: DictationTarget | null;
  allowLoopback?: boolean;
  language?: string | null;
  prompt?: string | null;
};

export type DictationTextDraft = {
  model: string;
  language: string;
  prompt: string;
};

export function emptyDictationPolicy(): DictationPolicy {
  return {
    target: null,
    allowLoopback: false,
    language: null,
    prompt: null,
  };
}

export function normalizeDictationPolicy(policy?: DictationPolicy | null): DictationPolicy {
  if (!policy) return emptyDictationPolicy();
  const target: DictationTarget | null = policy.target
    ? {
        kind: 'connection',
        connectionId: policy.target.connectionId.trim(),
        protocol: policy.target.protocol,
        model:
          policy.target.protocol === 'deepseek_tools_asr'
            ? null
            : normalizeOptionalText(policy.target.model),
      }
    : null;
  return {
    target,
    allowLoopback: Boolean(policy.allowLoopback),
    language: normalizeOptionalText(policy.language),
    prompt: normalizeOptionalText(policy.prompt),
  };
}

export function normalizeOptionalText(value?: string | null): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Applies a field-level patch onto the latest authoritative DictationPolicy,
 * preserving concurrent changes to untouched fields.
 */
export function applyDictationPolicyPatch(
  base: DictationPolicy | null | undefined,
  patch: DictationPolicyPatch,
): DictationPolicy {
  const current = normalizeDictationPolicy(base);
  const nextTarget = patch.target !== undefined ? patch.target : current.target;
  return normalizeDictationPolicy({
    target: nextTarget,
    allowLoopback:
      patch.allowLoopback !== undefined ? patch.allowLoopback : Boolean(current.allowLoopback),
    language: patch.language !== undefined ? patch.language : current.language,
    prompt: patch.prompt !== undefined ? patch.prompt : current.prompt,
  });
}

export function isLoopbackDestination(
  destination: DictationAudioDestination | null | undefined,
): boolean {
  return destination === 'host_loopback';
}

/**
 * Progressive disclosure: show the local-connection authorization toggle only when
 * a loopback connection exists in the catalog, the pinned target is loopback, or
 * loopback authorization is currently turned on.
 */
export function hasRelevantLoopback(status: DictationStatus | null): boolean {
  if (!status) return false;
  if (status.policy.allowLoopback) return true;
  if (isLoopbackDestination(status.resolved?.audioDestination)) return true;
  return status.choices.some((choice) => isLoopbackDestination(choice.audioDestination));
}

export function buildConnectionTarget(
  choice: DictationChoice,
  previousTarget?: DictationTarget | null,
): DictationTarget {
  const protocol: DictationProtocol = choice.defaultProtocol;
  const preservedModel =
    previousTarget &&
    previousTarget.connectionId === choice.basis.connectionId &&
    previousTarget.protocol === protocol
      ? normalizeOptionalText(previousTarget.model)
      : null;
  return {
    kind: 'connection',
    connectionId: choice.basis.connectionId,
    protocol,
    model:
      protocol === 'deepseek_tools_asr'
        ? null
        : (preservedModel ?? normalizeOptionalText(choice.defaultModel)),
  };
}

export type DictationBlockedMessageKey =
  | 'Turn on "Allow local connections" to use this endpoint.'
  | 'Add an API key for this connection in Models settings.'
  | 'Enter a transcription model name and save.'
  | 'The selected connection is disabled. Re-enable it in Models or choose another.'
  | 'The selected connection was removed. Choose another connection.'
  | 'The selected connection no longer supports transcription. Choose another connection.'
  | 'The selected transcription connection is unavailable.';

export function blockedReasonMessageKey(
  reason: string | null | undefined,
): DictationBlockedMessageKey | null {
  switch (reason) {
    case 'loopback_not_authorized':
      return 'Turn on "Allow local connections" to use this endpoint.';
    case 'missing_credential':
      return 'Add an API key for this connection in Models settings.';
    case 'missing_model':
      return 'Enter a transcription model name and save.';
    case 'connection_disabled':
      return 'The selected connection is disabled. Re-enable it in Models or choose another.';
    case 'connection_missing':
      return 'The selected connection was removed. Choose another connection.';
    case 'connection_not_eligible':
    case 'unsupported_protocol':
      return 'The selected connection no longer supports transcription. Choose another connection.';
    case null:
    case undefined:
    case '':
      return null;
    default:
      return 'The selected transcription connection is unavailable.';
  }
}

export function savedTextDraft(status: DictationStatus | null): DictationTextDraft {
  const policy = normalizeDictationPolicy(status?.policy);
  const resolved = status?.resolved ?? null;
  const model =
    policy.target?.protocol === 'openai_audio_transcriptions'
      ? (policy.target.model ?? resolved?.model ?? '')
      : resolved?.protocol === 'openai_audio_transcriptions'
        ? (resolved.model ?? '')
        : '';
  return {
    model,
    language: policy.language ?? '',
    prompt: policy.prompt ?? '',
  };
}

export function isTextDraftDirty(draft: DictationTextDraft, saved: DictationTextDraft): boolean {
  return (
    draft.model.trim() !== saved.model.trim() ||
    draft.language.trim() !== saved.language.trim() ||
    draft.prompt.trim() !== saved.prompt.trim()
  );
}

/**
 * Resolves the expected revision for a text-field commit without treating
 * revision 0 as falsy.
 */
export function resolveExpectedTextRevision(
  baselineRevision: number | null,
  statusRevision: number | null | undefined,
): number {
  return baselineRevision ?? statusRevision ?? 0;
}

/**
 * Advances a dirty text draft's baseline revision after a same-page discrete
 * commit (e.g. toggling Allow local connections) ONLY when:
 * - the discrete commit succeeded without hitting a concurrent revision_conflict,
 * - the baseline was still aligned with the pre-commit revision, and
 * - server-side text fields remained unchanged.
 */
export function nextBaselineAfterLocalDiscreteCommit(args: {
  baselineRevision: number | null;
  previousRevision: number;
  committedRevision: number;
  hadConflict: boolean;
  previousTextSignature: string;
  committedTextSignature: string;
}): number | null {
  if (args.hadConflict) return args.baselineRevision;
  if (args.baselineRevision !== args.previousRevision) return args.baselineRevision;
  if (args.committedTextSignature !== args.previousTextSignature) return args.baselineRevision;
  return args.committedRevision;
}

/**
 * Authoritative fail-closed recording decision derived solely from backend
 * settings.dictationStatus. Never falls back to another cloud connection when
 * an explicit policy.target is blocked or unavailable.
 */
export type RecordingResolution =
  | { kind: 'ready'; basis: DictationChoice['basis'] }
  | { kind: 'legacy' }
  | { kind: 'blocked'; messageKey: DictationBlockedMessageKey }
  | { kind: 'unconfigured' };

export function resolveRecordingTarget(
  status: DictationStatus,
  hasLegacyEnvKey: boolean,
): RecordingResolution {
  const resolved = status.resolved;
  if (resolved) {
    if (resolved.ready && resolved.basis) {
      return { kind: 'ready', basis: resolved.basis };
    }
    return {
      kind: 'blocked',
      messageKey:
        blockedReasonMessageKey(resolved.blockedReason) ??
        'The selected transcription connection is unavailable.',
    };
  }
  if (!status.policy.target && status.choices.length === 0 && hasLegacyEnvKey) {
    return { kind: 'legacy' };
  }
  return { kind: 'unconfigured' };
}
