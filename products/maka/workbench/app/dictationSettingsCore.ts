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
  ConnectionVersionBasis,
  DictationPolicy,
  DictationPolishPolicy,
  DictationProtocol,
  DictationTarget,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Output } from './host';

export type DictationStatus = Output<'settings', 'dictationStatus'>;
export type DictationPolishTargetSummary = NonNullable<DictationStatus['polishTarget']>;
export type DictationPolishResult = Output<'agent', 'polishDictation'>;
export type { DictationPolishPolicy };
export type DictationChoice = DictationStatus['choices'][number];
export type DictationResolved = NonNullable<DictationStatus['resolved']>;
export type DictationLocalNativeStatus = NonNullable<DictationStatus['localNative']>;
export type DictationAudioDestination = DictationChoice['audioDestination'];
export type VoiceAssetsStatus = Output<'settings', 'voiceAssetsStatus'>;
export type VoiceAssetItemSummary = VoiceAssetsStatus['assets'][number];
export type DictationRecordingTarget =
  | ConnectionVersionBasis
  | { localNative: true; modelId: string; language?: string };

export const DEFAULT_LOCAL_VOICE_MODEL_ID = 'whisper-base-int8';
export const WHISPER_BASE_BUNDLE_IDS = [
  'whisper-base-int8-encoder',
  'whisper-base-int8-decoder',
  'whisper-base-int8-tokens',
] as const;
export const WHISPER_SMALL_LOCAL_VOICE_MODEL_ID = 'whisper-small-int8';
export const WHISPER_SMALL_BUNDLE_IDS = [
  'whisper-small-int8-encoder',
  'whisper-small-int8-decoder',
  'whisper-small-int8-tokens',
] as const;
export const QWEN3_ASR_LOCAL_VOICE_MODEL_ID = 'qwen3-asr-0.6b-q8';
export const QWEN3_ASR_BUNDLE_IDS = [
  'qwen3-asr-0.6b-config',
  'qwen3-asr-0.6b-vocab',
  'qwen3-asr-0.6b-merges',
  'qwen3-asr-0.6b-weights',
] as const;
export const QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID = 'qwen3-asr-1.7b-q8';
export const QWEN3_ASR_1_7B_BUNDLE_IDS = [
  'qwen3-asr-1.7b-config',
  'qwen3-asr-1.7b-vocab',
  'qwen3-asr-1.7b-merges',
  'qwen3-asr-1.7b-weights-1',
  'qwen3-asr-1.7b-weights-2',
] as const;
export const MAX_DICTATION_POLISH_DICTIONARY_TERMS = 200;
export const MAX_DICTATION_POLISH_TERM_CHARS = 64;
export const POLISH_DEFAULT_MODEL_VALUE = '__default__';

export type DictationDictionaryErrorKey =
  | 'Each dictionary term can be at most 64 characters.'
  | 'You can add up to 200 dictionary terms.'
  | 'Dictionary terms cannot contain control characters.';

export type DictationPolicyPatch = {
  target?: DictationTarget | null;
  allowLoopback?: boolean;
  language?: string | null;
  prompt?: string | null;
  polish?: DictationPolishPolicy | null;
};

export type DictationTextDraft = {
  model: string;
  language: string;
  prompt: string;
};

export type LocalPreference = 'enabled' | 'listenOnOpen' | 'holdToDictate' | 'microphone';
export type DictationErrorKind = 'load' | 'save' | null;
export type TextSaveOutcome = { kind: 'committed' } | { kind: 'conflict' } | { kind: 'rejected' };

export type DiscreteCommitOutcome = {
  previousRevision: number;
  committedRevision: number;
  hadConflict: boolean;
  status: DictationStatus;
};

export type DictationSignal<T> = {
  (): T;
  set(value: T): void;
};

export type DictationStorage = {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
};

export type DictationPreferencesHost = {
  dictationStoragePrefix(): string;
  legacyDictationKey(): boolean;
  query(
    endpoint: 'settings',
    method: 'dictationStatus',
    input: Record<string, never>,
  ): Promise<unknown>;
  mutation?(
    endpoint: 'agent',
    method: 'polishDictation',
    input: { rawText: string },
  ): Promise<unknown>;
  settingsMutation(
    endpoint: 'settings',
    method: 'updateAssistantPreferences',
    input: {
      expectedRevision: number;
      mutation: { kind: 'dictation'; value: DictationPolicy };
    },
  ): Promise<unknown>;
};

export type DictationPreferenceMessageKey =
  | DictationBlockedMessageKey
  | 'Dictation settings are being saved.'
  | 'Could not save dictation settings.'
  | 'Dictation settings were updated elsewhere. Try again.'
  | 'Dictation settings were updated elsewhere. Review your changes and save again.'
  | 'Dictation is off'
  | 'Choose a transcription connection in Dictation settings.';

export type DictationPreferencesDeps = {
  host: DictationPreferencesHost;
  storage: DictationStorage;
  signal: <T>(initial: T) => DictationSignal<T>;
  tr: (key: DictationPreferenceMessageKey) => string;
  extractMutationValue: (reply: unknown) => SettingsPreferencesUpdated;
};

export function emptyDictationPolishPolicy(): DictationPolishPolicy {
  return {
    enabled: false,
    connectionId: null,
    modelId: null,
    dictionaryTerms: [],
  };
}

export function normalizeDictationPolishPolicy(
  polish?: DictationPolishPolicy | null,
): DictationPolishPolicy {
  if (!polish) return emptyDictationPolishPolicy();
  const connectionId = normalizeOptionalText(polish.connectionId);
  const modelId = normalizeOptionalText(polish.modelId);
  const paired = connectionId !== null && modelId !== null;
  const seen = new Set<string>();
  const dictionaryTerms: string[] = [];
  if (Array.isArray(polish.dictionaryTerms)) {
    for (const raw of polish.dictionaryTerms) {
      if (typeof raw !== 'string') continue;
      const trimmed = raw.trim();
      if (!trimmed || seen.has(trimmed)) continue;
      seen.add(trimmed);
      dictionaryTerms.push(trimmed);
    }
  }
  return {
    enabled: Boolean(polish.enabled),
    connectionId: paired ? connectionId : null,
    modelId: paired ? modelId : null,
    dictionaryTerms,
  };
}

export function isDefaultDictationPolishPolicy(polish?: DictationPolishPolicy | null): boolean {
  const norm = normalizeDictationPolishPolicy(polish);
  return (
    !norm.enabled &&
    norm.connectionId === null &&
    norm.modelId === null &&
    (norm.dictionaryTerms?.length ?? 0) === 0
  );
}

const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f-\u009f]/;

/**
 * Parses user-entered custom dictionary text (strictly one term per line) into
 * deduplicated trimmed terms and validates length/count limits matching the Rust codec.
 */
export function parsePolishDictionaryTerms(raw: string): {
  terms: string[];
  errorKey: DictationDictionaryErrorKey | null;
} {
  if (!raw) return { terms: [], errorKey: null };
  const parts = raw.split(/\r\n|\n|\r/);
  const seen = new Set<string>();
  const terms: string[] = [];
  for (const part of parts) {
    if (CONTROL_CHAR_RE.test(part)) {
      return { terms, errorKey: 'Dictionary terms cannot contain control characters.' };
    }
    const trimmed = part.trim();
    if (!trimmed) continue;
    if (Array.from(trimmed).length > MAX_DICTATION_POLISH_TERM_CHARS) {
      return { terms, errorKey: 'Each dictionary term can be at most 64 characters.' };
    }
    if (!seen.has(trimmed)) {
      if (terms.length >= MAX_DICTATION_POLISH_DICTIONARY_TERMS) {
        return { terms, errorKey: 'You can add up to 200 dictionary terms.' };
      }
      seen.add(trimmed);
      terms.push(trimmed);
    }
  }
  return { terms, errorKey: null };
}

export function formatPolishDictionaryTerms(terms?: readonly string[] | null): string {
  if (!Array.isArray(terms) || terms.length === 0) return '';
  return terms
    .map((term) => (typeof term === 'string' ? term.trim() : ''))
    .filter((term) => term.length > 0)
    .join('\n');
}

export function encodePolishModelChoice(
  connectionId?: string | null,
  modelId?: string | null,
): string {
  const conn = normalizeOptionalText(connectionId);
  const model = normalizeOptionalText(modelId);
  if (!conn || !model) return POLISH_DEFAULT_MODEL_VALUE;
  return JSON.stringify([conn, model]);
}

export function decodePolishModelChoice(value: string): {
  connectionId: string | null;
  modelId: string | null;
} {
  if (!value || value === POLISH_DEFAULT_MODEL_VALUE) {
    return { connectionId: null, modelId: null };
  }
  try {
    const parsed = JSON.parse(value);
    if (Array.isArray(parsed) && parsed.length === 2) {
      const connectionId = normalizeOptionalText(typeof parsed[0] === 'string' ? parsed[0] : null);
      const modelId = normalizeOptionalText(typeof parsed[1] === 'string' ? parsed[1] : null);
      if (connectionId && modelId) {
        return { connectionId, modelId };
      }
    }
  } catch {
    // Fall back to default model if encoded selection is invalid.
  }
  return { connectionId: null, modelId: null };
}

export function savedPolishDictionaryDraft(status: DictationStatus | null): string {
  const polish = normalizeDictationPolishPolicy(status?.policy?.polish);
  return formatPolishDictionaryTerms(polish.dictionaryTerms);
}

export function isPolishDictionaryDirty(draftText: string, savedText: string): boolean {
  const draftParsed = parsePolishDictionaryTerms(draftText);
  const savedParsed = parsePolishDictionaryTerms(savedText);
  if (draftParsed.errorKey !== null) return true;
  if (draftParsed.terms.length !== savedParsed.terms.length) return true;
  return draftParsed.terms.some((term, index) => term !== savedParsed.terms[index]);
}

export function emptyDictationPolicy(): DictationPolicy {
  return {
    target: null,
    allowLoopback: false,
    language: null,
    prompt: null,
  };
}

export function isLocalNativeTarget(target?: DictationTarget | null): boolean {
  return target?.kind === 'local_native';
}

export function buildLocalNativeTarget(modelId?: string | null): DictationTarget {
  return {
    kind: 'local_native',
    modelId: normalizeOptionalText(modelId) ?? DEFAULT_LOCAL_VOICE_MODEL_ID,
  };
}

export function selectedLocalVoiceModelId(target?: DictationTarget | null): string {
  if (target?.kind === 'local_native') {
    return normalizeOptionalText(target.modelId) ?? DEFAULT_LOCAL_VOICE_MODEL_ID;
  }
  return DEFAULT_LOCAL_VOICE_MODEL_ID;
}

export function isOnnxWhisperModelId(modelId?: string | null): boolean {
  const normalized = normalizeOptionalText(modelId) ?? DEFAULT_LOCAL_VOICE_MODEL_ID;
  return (
    normalized === DEFAULT_LOCAL_VOICE_MODEL_ID || normalized === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
  );
}

export function isQwen3AsrModelId(modelId?: string | null): boolean {
  const normalized = normalizeOptionalText(modelId);
  return (
    normalized === QWEN3_ASR_LOCAL_VOICE_MODEL_ID ||
    normalized === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
  );
}

export function hasQwen3AsrAssets(status?: VoiceAssetsStatus | null): boolean {
  const assets = status?.assets ?? [];
  return assets.some((item) => (QWEN3_ASR_BUNDLE_IDS as readonly string[]).includes(item.id));
}

export function hasQwen3Asr17bAssets(status?: VoiceAssetsStatus | null): boolean {
  const assets = status?.assets ?? [];
  return assets.some((item) => (QWEN3_ASR_1_7B_BUNDLE_IDS as readonly string[]).includes(item.id));
}

export type Qwen3Acceleration = 'metal' | 'cpu';

export function resolveQwen3Acceleration(status?: VoiceAssetsStatus | null): Qwen3Acceleration {
  return status?.qwen3Acceleration === 'metal' ? 'metal' : 'cpu';
}

export type Qwen3ModelOptionTitleKey =
  | 'Qwen3-ASR 0.6B (Apple Silicon GPU · High quality)'
  | 'Qwen3-ASR 0.6B (CPU · High quality, slower)';

export function qwen3ModelOptionTitleKey(
  acceleration: Qwen3Acceleration,
): Qwen3ModelOptionTitleKey {
  return acceleration === 'metal'
    ? 'Qwen3-ASR 0.6B (Apple Silicon GPU · High quality)'
    : 'Qwen3-ASR 0.6B (CPU · High quality, slower)';
}

export type Qwen3ModelDescriptionKey =
  | 'High-quality offline recognition accelerated by Apple Silicon Metal GPU.'
  | 'High-quality cross-platform CPU offline recognition. Slower on CPU; 8+ cores recommended.';

export function qwen3ModelDescriptionKey(
  acceleration: Qwen3Acceleration,
): Qwen3ModelDescriptionKey {
  return acceleration === 'metal'
    ? 'High-quality offline recognition accelerated by Apple Silicon Metal GPU.'
    : 'High-quality cross-platform CPU offline recognition. Slower on CPU; 8+ cores recommended.';
}

export type Qwen3AssetDescriptionKey =
  | 'Apple Silicon Metal GPU (~1.75 GB download, ~950 MB on disk)'
  | 'Apple Silicon Metal GPU high-quality recognition'
  | 'Cross-platform CPU (~1.75 GB download, ~950 MB on disk · slower, 8+ cores recommended)'
  | 'Cross-platform CPU high-quality recognition (slower, 8+ cores recommended)';

export function qwen3AssetDescriptionKey(
  acceleration: Qwen3Acceleration,
  isNotInstalled: boolean,
): Qwen3AssetDescriptionKey {
  if (acceleration === 'metal') {
    return isNotInstalled
      ? 'Apple Silicon Metal GPU (~1.75 GB download, ~950 MB on disk)'
      : 'Apple Silicon Metal GPU high-quality recognition';
  }
  return isNotInstalled
    ? 'Cross-platform CPU (~1.75 GB download, ~950 MB on disk · slower, 8+ cores recommended)'
    : 'Cross-platform CPU high-quality recognition (slower, 8+ cores recommended)';
}

export type Qwen3_1_7bModelOptionTitleKey =
  | 'Qwen3-ASR 1.7B (Apple Silicon GPU · Highest accuracy)'
  | 'Qwen3-ASR 1.7B (CPU · Highest accuracy, slower)';

export function qwen3_1_7bModelOptionTitleKey(
  acceleration: Qwen3Acceleration,
): Qwen3_1_7bModelOptionTitleKey {
  return acceleration === 'metal'
    ? 'Qwen3-ASR 1.7B (Apple Silicon GPU · Highest accuracy)'
    : 'Qwen3-ASR 1.7B (CPU · Highest accuracy, slower)';
}

export type Qwen3_1_7bModelDescriptionKey =
  | 'Flagship highest-accuracy offline recognition accelerated by Apple Silicon Metal GPU.'
  | 'Flagship highest-accuracy cross-platform CPU offline recognition. Much slower on CPU; 16 GB RAM recommended.';

export function qwen3_1_7bModelDescriptionKey(
  acceleration: Qwen3Acceleration,
): Qwen3_1_7bModelDescriptionKey {
  return acceleration === 'metal'
    ? 'Flagship highest-accuracy offline recognition accelerated by Apple Silicon Metal GPU.'
    : 'Flagship highest-accuracy cross-platform CPU offline recognition. Much slower on CPU; 16 GB RAM recommended.';
}

export type Qwen3_1_7bAssetDescriptionKey =
  | 'Apple Silicon Metal GPU (~4.38 GB download, ~2.3 GB on disk)'
  | 'Apple Silicon Metal GPU highest-accuracy recognition'
  | 'Cross-platform CPU (~4.38 GB download, ~2.3 GB on disk · slower, 16 GB RAM recommended)'
  | 'Cross-platform CPU highest-accuracy recognition (slower, 16 GB RAM recommended)';

export function qwen3_1_7bAssetDescriptionKey(
  acceleration: Qwen3Acceleration,
  isNotInstalled: boolean,
): Qwen3_1_7bAssetDescriptionKey {
  if (acceleration === 'metal') {
    return isNotInstalled
      ? 'Apple Silicon Metal GPU (~4.38 GB download, ~2.3 GB on disk)'
      : 'Apple Silicon Metal GPU highest-accuracy recognition';
  }
  return isNotInstalled
    ? 'Cross-platform CPU (~4.38 GB download, ~2.3 GB on disk · slower, 16 GB RAM recommended)'
    : 'Cross-platform CPU highest-accuracy recognition (slower, 16 GB RAM recommended)';
}

export function normalizeDictationPolicy(policy?: DictationPolicy | null): DictationPolicy {
  if (!policy) return emptyDictationPolicy();
  let target: DictationTarget | null = null;
  if (policy.target) {
    if (policy.target.kind === 'local_native') {
      target = {
        kind: 'local_native',
        modelId: normalizeOptionalText(policy.target.modelId),
      };
    } else {
      target = {
        kind: 'connection',
        connectionId: policy.target.connectionId.trim(),
        protocol: policy.target.protocol,
        model:
          policy.target.protocol === 'deepseek_tools_asr'
            ? null
            : normalizeOptionalText(policy.target.model),
      };
    }
  }
  const polish = normalizeDictationPolishPolicy(policy.polish);
  return {
    target,
    allowLoopback: Boolean(policy.allowLoopback),
    language: normalizeOptionalText(policy.language),
    prompt: normalizeOptionalText(policy.prompt),
    ...(isDefaultDictationPolishPolicy(polish) ? {} : { polish }),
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
  const nextPolish =
    patch.polish !== undefined
      ? normalizeDictationPolishPolicy(patch.polish)
      : normalizeDictationPolishPolicy(current.polish);
  return normalizeDictationPolicy({
    target: nextTarget,
    allowLoopback:
      patch.allowLoopback !== undefined ? patch.allowLoopback : Boolean(current.allowLoopback),
    language: patch.language !== undefined ? patch.language : current.language,
    prompt: patch.prompt !== undefined ? patch.prompt : current.prompt,
    polish: nextPolish,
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

export function canAutoSelectDictationChoice(
  choice: Pick<DictationChoice, 'apiKeyRequired' | 'hasCredential'> | null | undefined,
): boolean {
  return Boolean(choice && (!choice.apiKeyRequired || choice.hasCredential));
}

export function buildConnectionTarget(
  choice: DictationChoice,
  previousTarget?: DictationTarget | null,
): DictationTarget {
  const protocol: DictationProtocol = choice.defaultProtocol;
  const preservedModel =
    previousTarget &&
    previousTarget.kind === 'connection' &&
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
  | 'The selected model is not supported for batch dictation. Choose a batch-compatible model.'
  | 'The selected connection is disabled. Re-enable it in Models or choose another.'
  | 'The selected connection was removed. Choose another connection.'
  | 'The selected connection no longer supports transcription. Choose another connection.'
  | 'The selected transcription connection is unavailable.'
  | 'Download the local voice model below to use on-device dictation.'
  | 'Local voice model failed verification. Reinstall it below.'
  | 'Install ONNX Runtime or configure ORT_DYLIB_PATH to use on-device dictation.'
  | 'The selected local voice model is not supported.';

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
    case 'incompatible_model':
      return 'The selected model is not supported for batch dictation. Choose a batch-compatible model.';
    case 'connection_disabled':
      return 'The selected connection is disabled. Re-enable it in Models or choose another.';
    case 'connection_missing':
      return 'The selected connection was removed. Choose another connection.';
    case 'connection_not_eligible':
    case 'unsupported_protocol':
      return 'The selected connection no longer supports transcription. Choose another connection.';
    case 'local_assets_not_installed':
      return 'Download the local voice model below to use on-device dictation.';
    case 'local_assets_corrupted':
      return 'Local voice model failed verification. Reinstall it below.';
    case 'local_runtime_missing':
      return 'Install ONNX Runtime or configure ORT_DYLIB_PATH to use on-device dictation.';
    case 'local_model_unknown':
      return 'The selected local voice model is not supported.';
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
  const connTarget = policy.target?.kind === 'connection' ? policy.target : null;
  const model = protocolSupportsModelAndHints(connTarget?.protocol)
    ? (connTarget?.model ?? resolved?.model ?? '')
    : protocolSupportsModelAndHints(resolved?.protocol)
      ? (resolved?.model ?? '')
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
 * Overlays a legacy per-device `connection` preference during the upgrade
 * transition before a Host `policy.target` has been recorded.
 *
 * - Once `status.policy.target` is non-null, Host policy is the sole authority.
 * - While `status.policy.target` is null and a legacy connection ID is present,
 *   that choice takes precedence over the Host's single-runnable default and
 *   fails closed if the connection is blocked or missing.
 */
export function applyLegacyConnectionFallback(
  status: DictationStatus,
  legacyConnection?: string | null,
): DictationStatus {
  if (status.policy.target !== null && status.policy.target !== undefined) {
    return status;
  }
  const legacyId = normalizeOptionalText(legacyConnection);
  if (!legacyId) {
    return status;
  }
  if (legacyId === 'legacy') {
    return {
      ...status,
      resolved: null,
    };
  }
  const match = status.choices.find((choice) => choice.basis.connectionId === legacyId);
  if (match) {
    return {
      ...status,
      resolved: {
        connectionId: match.basis.connectionId,
        name: match.name,
        providerName: match.providerName,
        basis: match.basis,
        protocol: match.defaultProtocol,
        model: match.defaultProtocol === 'deepseek_tools_asr' ? null : match.defaultModel,
        audioDestination: match.audioDestination,
        endpointHost: match.endpointHost,
        ready: match.ready,
        blockedReason: match.ready ? null : (match.blockedReason ?? 'connection_not_eligible'),
      },
    };
  }
  return {
    ...status,
    resolved: {
      connectionId: legacyId,
      name: null,
      providerName: null,
      basis: null,
      protocol: 'deepseek_tools_asr',
      model: null,
      audioDestination: null,
      endpointHost: null,
      ready: false,
      blockedReason: 'connection_missing',
    },
  };
}

/**
 * Authoritative fail-closed recording decision derived from backend
 * settings.dictationStatus, carrying forward any unmigrated legacy device
 * connection preference strictly fail-closed until Host policy records a target.
 */
export type RecordingResolution =
  | { kind: 'ready'; basis: DictationChoice['basis'] }
  | { kind: 'local_native'; modelId: string }
  | { kind: 'legacy' }
  | { kind: 'blocked'; messageKey: DictationBlockedMessageKey }
  | { kind: 'unconfigured' };

export function resolveRecordingTarget(
  status: DictationStatus,
  hasLegacyEnvKey: boolean,
  legacyConnection?: string | null,
): RecordingResolution {
  const effective = applyLegacyConnectionFallback(status, legacyConnection);
  if (effective.policy.target?.kind === 'local_native') {
    const local = effective.localNative;
    if (local?.ready) {
      return {
        kind: 'local_native',
        modelId: local.modelId || DEFAULT_LOCAL_VOICE_MODEL_ID,
      };
    }
    return {
      kind: 'blocked',
      messageKey:
        blockedReasonMessageKey(local?.blockedReason ?? 'local_assets_not_installed') ??
        'Download the local voice model below to use on-device dictation.',
    };
  }
  const legacyId = normalizeOptionalText(legacyConnection);
  if (
    (effective.policy.target === null || effective.policy.target === undefined) &&
    legacyId === 'legacy'
  ) {
    if (hasLegacyEnvKey) {
      return { kind: 'legacy' };
    }
    return {
      kind: 'blocked',
      messageKey: 'The selected transcription connection is unavailable.',
    };
  }
  const resolved = effective.resolved;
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
  if (!effective.policy.target && effective.choices.length === 0 && hasLegacyEnvKey) {
    return { kind: 'legacy' };
  }
  return { kind: 'unconfigured' };
}

export function createDictationPreferences(deps: DictationPreferencesDeps) {
  const { host, storage, signal, tr, extractMutationValue } = deps;
  const enabled = signal(false);
  const listenOnOpen = signal(true);
  const holdToDictate = signal(false);
  const microphone = signal('');
  const legacyConnection = signal('');
  const rawStatus = signal<DictationStatus | null>(null);
  const loading = signal(false);
  const busy = signal(false);
  const error = signal('');
  const errorKind = signal<DictationErrorKind>(null);
  const committedListeners = new Set<(revision: number) => void>();
  let initialization: Promise<void> | undefined;
  let generation = 0;
  let inFlightRefresh: Promise<DictationStatus | null> | null = null;

  const setError = (message: string, kind: Exclude<DictationErrorKind, null>) => {
    error.set(message);
    errorKind.set(kind);
  };

  const clearError = () => {
    error.set('');
    errorKind.set(null);
  };

  const subscribeCommittedRevision = (listener: (revision: number) => void) => {
    committedListeners.add(listener);
    return () => {
      committedListeners.delete(listener);
    };
  };

  const notifyCommittedRevision = (revision: number) => {
    for (const listener of committedListeners) {
      listener(revision);
    }
  };

  const syncRevision = (nextRevision: number) => {
    const current = rawStatus();
    if (current && nextRevision > current.revision) {
      rawStatus.set({ ...current, revision: nextRevision });
    }
  };

  const prefix = () => host.dictationStoragePrefix();
  const initialize = () =>
    (initialization ??= Promise.all([
      storage.getItem(prefix() + 'listenOnOpen').then((v) => listenOnOpen.set(v !== 'false')),
      storage.getItem(prefix() + 'enabled').then((v) => enabled.set(v === 'true')),
      storage.getItem(prefix() + 'holdToDictate').then((v) => holdToDictate.set(v === 'true')),
      storage.getItem(prefix() + 'microphone').then((v) => microphone.set(v ?? '')),
      storage
        .getItem(prefix() + 'connection')
        .then((v) => legacyConnection.set(normalizeOptionalText(v) ?? '')),
    ])
      .then(() => {})
      .catch((e) => setError(String(e), 'load')));

  const retireLegacyConnection = () => {
    if (!legacyConnection()) return;
    legacyConnection.set('');
    void storage.removeItem(prefix() + 'connection').catch(() => {});
  };

  const applyHostStatus = (raw: DictationStatus): DictationStatus => {
    if (raw.policy.target !== null && raw.policy.target !== undefined) {
      retireLegacyConnection();
    }
    rawStatus.set(raw);
    return applyLegacyConnectionFallback(raw, legacyConnection());
  };

  const status = (): DictationStatus | null => {
    const raw = rawStatus();
    return raw ? applyLegacyConnectionFallback(raw, legacyConnection()) : null;
  };

  const fetchStatus = async (): Promise<DictationStatus> =>
    (await host.query('settings', 'dictationStatus', {})) as DictationStatus;

  const refresh = (options?: { force?: boolean }): Promise<DictationStatus | null> => {
    if (inFlightRefresh && !options?.force) {
      return inFlightRefresh;
    }
    const run = ++generation;
    let task: Promise<DictationStatus | null> | null = null;
    task = (async (): Promise<DictationStatus | null> => {
      await initialize();
      loading.set(true);
      try {
        const next = await fetchStatus();
        if (run === generation) {
          const effective = applyHostStatus(next);
          clearError();
          return effective;
        }
        return applyLegacyConnectionFallback(next, legacyConnection());
      } catch (reason) {
        if (run === generation) setError(String(reason), 'load');
        throw reason;
      } finally {
        if (run === generation) loading.set(false);
        if (inFlightRefresh === task) inFlightRefresh = null;
      }
    })();
    inFlightRefresh = task;
    return task;
  };

  const commitPolicy = async (
    expectedRevision: number,
    value: DictationPolicy,
  ): Promise<SettingsPreferencesUpdated> => {
    inFlightRefresh = null;
    const { reply } = (await host.settingsMutation('settings', 'updateAssistantPreferences', {
      expectedRevision,
      mutation: { kind: 'dictation', value },
    })) as { reply: unknown };
    const response = extractMutationValue(reply);
    if (response.kind === 'committed') {
      if (value.target !== null && value.target !== undefined) {
        // Retire legacy per-device connection key only AFTER Host policy records an explicit target.
        retireLegacyConnection();
      }
      notifyCommittedRevision(response.revision);
    }
    return response;
  };

  const saveLocal = async (field: LocalPreference, value: string) => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      await storage.setItem(prefix() + field, value);
      if (field === 'enabled') enabled.set(value === 'true');
      else if (field === 'listenOnOpen') listenOnOpen.set(value === 'true');
      else if (field === 'holdToDictate') holdToDictate.set(value === 'true');
      else microphone.set(value);
      clearError();
      if (field === 'enabled' && value === 'true') {
        await refresh();
      }
    } finally {
      busy.set(false);
    }
  };

  /**
   * Field-level commit for discrete switches and pickers. On revision_conflict,
   * refreshes the latest server snapshot and reapplies ONLY the changed field so
   * concurrent edits to other fields are never overwritten.
   */
  const patchDiscreteField = async (
    computePatch: (latest: DictationStatus) => DictationPolicyPatch | null,
    needsFresh?: (latest: DictationStatus) => boolean,
  ): Promise<DiscreteCommitOutcome | null> => {
    if (busy()) throw new Error(tr('Dictation settings are being saved.'));
    busy.set(true);
    try {
      await initialize();
      let latest = rawStatus() ?? (await fetchStatus());
      if (needsFresh?.(latest)) {
        latest = await fetchStatus();
      }
      let hadConflict = false;
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const patch = computePatch(latest);
        if (!patch) {
          applyHostStatus(latest);
          clearError();
          return null;
        }
        const previousRevision = latest.revision;
        const nextPolicy = applyDictationPolicyPatch(latest.policy, patch);
        const result = await commitPolicy(previousRevision, nextPolicy);
        if (result.kind === 'committed') {
          const refreshed = await fetchStatus();
          const effective = applyHostStatus(refreshed);
          clearError();
          return {
            previousRevision,
            committedRevision: result.revision,
            hadConflict: hadConflict || refreshed.revision !== result.revision,
            status: effective,
          };
        }
        if (result.kind === 'revision_conflict') {
          hadConflict = true;
          latest = await fetchStatus();
          applyHostStatus(latest);
          continue;
        }
        setError(tr('Could not save dictation settings.'), 'save');
        return null;
      }
      setError(tr('Dictation settings were updated elsewhere. Try again.'), 'save');
      return null;
    } catch (reason) {
      setError(String(reason), 'save');
      throw reason;
    } finally {
      busy.set(false);
    }
  };

  const selectConnection = (connectionId: string) =>
    patchDiscreteField(
      (latest) => {
        const choice = latest.choices.find((item) => item.basis.connectionId === connectionId);
        if (!choice) return null;
        return { target: buildConnectionTarget(choice, latest.policy.target) };
      },
      (latest) => !latest.choices.some((item) => item.basis.connectionId === connectionId),
    );

  const selectLocalNative = (modelId?: string | null) =>
    patchDiscreteField(() => ({ target: buildLocalNativeTarget(modelId) }));

  const selectConnectionMode = () =>
    patchDiscreteField((latest) => {
      if (latest.policy.target?.kind !== 'local_native') return null;
      const runnable = latest.choices.find((item) => item.ready) ?? latest.choices[0] ?? null;
      return {
        target: runnable ? buildConnectionTarget(runnable, latest.policy.target) : null,
      };
    });

  const setAllowLoopback = (allowLoopback: boolean) =>
    patchDiscreteField(() => ({ allowLoopback }));

  const setPolishEnabled = (polishEnabled: boolean) =>
    patchDiscreteField((latest) => {
      const currentPolish = normalizeDictationPolishPolicy(latest.policy.polish);
      return {
        polish: {
          ...currentPolish,
          enabled: polishEnabled,
        },
      };
    });

  const setPolishModel = (selection: { connectionId: string; modelId: string } | null) =>
    patchDiscreteField((latest) => {
      const currentPolish = normalizeDictationPolishPolicy(latest.policy.polish);
      return {
        polish: {
          ...currentPolish,
          connectionId: selection?.connectionId ?? null,
          modelId: selection?.modelId ?? null,
        },
      };
    });

  /**
   * Atomically enable dictation polishing and bind a specific target model in one
   * revision-checked write so concurrent edits cannot enable a cloud model unexpectedly.
   */
  const enablePolishWithModel = (selection: { connectionId: string; modelId: string }) =>
    patchDiscreteField((latest) => {
      const currentPolish = normalizeDictationPolishPolicy(latest.policy.polish);
      return {
        polish: {
          ...currentPolish,
          enabled: true,
          connectionId: selection.connectionId,
          modelId: selection.modelId,
        },
      };
    });

  /**
   * Multi-field text save (model, language, prompt, optional polish dictionary)
   * against the revision the user edited from. Never blindly replays on
   * revision_conflict: refreshes the latest snapshot and returns { kind: 'conflict' }
   * so the caller keeps the user's draft and surfaces an explicit conflict notice.
   * Never rethrows IPC errors so UI fire-and-forget callers cannot trigger
   * unhandled Promise rejections.
   */
  const saveTextFields = async (
    fields: {
      model?: string | null;
      language: string | null;
      prompt: string | null;
      polishDictionaryTerms?: string[];
    },
    expectedRevision: number,
  ): Promise<TextSaveOutcome> => {
    if (busy()) {
      setError(tr('Dictation settings are being saved.'), 'save');
      return { kind: 'rejected' };
    }
    busy.set(true);
    try {
      await initialize();
      const currentRaw = rawStatus() ?? (await fetchStatus());
      const currentEffective = applyLegacyConnectionFallback(currentRaw, legacyConnection());
      const basePolicy = normalizeDictationPolicy(currentRaw.policy);
      let nextTarget = basePolicy.target;
      if (fields.model !== undefined) {
        if (
          nextTarget &&
          nextTarget.kind === 'connection' &&
          protocolSupportsModelAndHints(nextTarget.protocol)
        ) {
          nextTarget = {
            ...nextTarget,
            model: normalizeOptionalText(fields.model),
          };
        } else if (
          !nextTarget &&
          currentEffective.resolved &&
          protocolSupportsModelAndHints(currentEffective.resolved.protocol) &&
          currentEffective.resolved.basis !== null
        ) {
          nextTarget = {
            kind: 'connection',
            connectionId: currentEffective.resolved.connectionId,
            protocol: currentEffective.resolved.protocol,
            model: normalizeOptionalText(fields.model),
          };
        }
      }
      const nextPolish =
        fields.polishDictionaryTerms !== undefined
          ? {
              ...normalizeDictationPolishPolicy(basePolicy.polish),
              dictionaryTerms: fields.polishDictionaryTerms,
            }
          : undefined;
      const nextPolicy = applyDictationPolicyPatch(basePolicy, {
        target: nextTarget,
        language: fields.language,
        prompt: fields.prompt,
        ...(nextPolish !== undefined ? { polish: nextPolish } : {}),
      });
      const result = await commitPolicy(expectedRevision, nextPolicy);
      const refreshed = await fetchStatus();
      applyHostStatus(refreshed);
      if (result.kind === 'committed') {
        clearError();
        return { kind: 'committed' };
      }
      if (result.kind === 'revision_conflict') {
        setError(
          tr('Dictation settings were updated elsewhere. Review your changes and save again.'),
          'save',
        );
        return { kind: 'conflict' };
      }
      setError(tr('Could not save dictation settings.'), 'save');
      return { kind: 'rejected' };
    } catch (reason) {
      setError(String(reason), 'save');
      return { kind: 'rejected' };
    } finally {
      busy.set(false);
    }
  };

  const autoSelectConnection = async (connectionId: string): Promise<boolean> => {
    const latest = await refresh({ force: true });
    const choice = latest?.choices.find((item) => item.basis.connectionId === connectionId);
    if (!canAutoSelectDictationChoice(choice)) return false;
    return (await selectConnection(connectionId)) !== null;
  };

  const enableForConnection = async (connectionId: string): Promise<boolean> => {
    await initialize();
    const latest = await refresh({ force: true });
    const choice = latest?.choices.find((item) => item.basis.connectionId === connectionId);
    if (!canAutoSelectDictationChoice(choice)) return false;
    if (!enabled()) {
      await storage.setItem(prefix() + 'enabled', 'true');
      enabled.set(true);
    }
    return (await selectConnection(connectionId)) !== null;
  };

  const policy = (): DictationPolicy => status()?.policy ?? emptyDictationPolicy();
  const choices = (): DictationChoice[] => status()?.choices ?? [];
  const resolved = (): DictationResolved | null => status()?.resolved ?? null;

  return {
    enabled,
    listenOnOpen,
    holdToDictate,
    microphone,
    legacyConnection,
    status,
    policy,
    choices,
    resolved,
    loading,
    busy,
    error,
    errorKind,
    initialize,
    refresh,
    syncRevision,
    subscribeCommittedRevision,
    saveLocal: (field: LocalPreference, value: string) =>
      saveLocal(field, value).catch((e) => setError(String(e), 'save')),
    selectConnection: (connectionId: string): Promise<DiscreteCommitOutcome | null> =>
      selectConnection(connectionId).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    selectLocalNative: (modelId?: string | null): Promise<DiscreteCommitOutcome | null> =>
      selectLocalNative(modelId).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    selectConnectionMode: (): Promise<DiscreteCommitOutcome | null> =>
      selectConnectionMode().catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    setAllowLoopback: (allowed: boolean): Promise<DiscreteCommitOutcome | null> =>
      setAllowLoopback(allowed).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    setPolishEnabled: (polishEnabled: boolean): Promise<DiscreteCommitOutcome | null> =>
      setPolishEnabled(polishEnabled).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    setPolishModel: (
      selection: { connectionId: string; modelId: string } | null,
    ): Promise<DiscreteCommitOutcome | null> =>
      setPolishModel(selection).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    enablePolishWithModel: (selection: {
      connectionId: string;
      modelId: string;
    }): Promise<DiscreteCommitOutcome | null> =>
      enablePolishWithModel(selection).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    saveTextFields,
    autoSelectConnection,
    enableForConnection,
    /**
     * Post-processes a raw speech-to-text transcript using the configured polish
     * model and custom dictionary. Strictly fail-open: when polish is disabled,
     * rawText is blank, or the IPC fails, returns rawText with polished: false.
     */
    async polishTranscript(rawText: string): Promise<DictationPolishResult> {
      const fallback: DictationPolishResult = { text: rawText, rawText, polished: false };
      if (!rawText.trim()) return fallback;
      const currentStatus = status();
      if (!currentStatus?.policy.polish?.enabled) return fallback;
      if (typeof host.mutation !== 'function') return fallback;
      try {
        const attempt = (await host.mutation('agent', 'polishDictation', {
          rawText,
        })) as { reply?: unknown } | null;
        const value = (
          attempt && typeof attempt === 'object' && 'reply' in attempt
            ? extractMutationValue(attempt.reply)
            : attempt
        ) as Partial<DictationPolishResult> | null;
        if (
          value &&
          typeof value.text === 'string' &&
          typeof value.rawText === 'string' &&
          typeof value.polished === 'boolean' &&
          value.text.trim().length > 0
        ) {
          return {
            text: value.text,
            rawText: value.rawText,
            polished: value.polished,
          };
        }
        return fallback;
      } catch {
        return fallback;
      }
    },
    async recordingConnection(): Promise<DictationRecordingTarget | undefined> {
      await initialize();
      if (!enabled()) throw new Error(tr('Dictation is off'));
      const latest = await refresh({ force: true });
      if (!enabled()) throw new Error(tr('Dictation is off'));
      if (!latest) throw new Error(tr('Choose a transcription connection in Dictation settings.'));
      const outcome = resolveRecordingTarget(
        latest,
        Boolean(host.legacyDictationKey()),
        legacyConnection(),
      );
      switch (outcome.kind) {
        case 'ready':
          return outcome.basis;
        case 'local_native':
          return latest.policy.language
            ? { localNative: true, modelId: outcome.modelId, language: latest.policy.language }
            : { localNative: true, modelId: outcome.modelId };
        case 'legacy':
          return undefined;
        case 'blocked':
          throw new Error(tr(outcome.messageKey));
        case 'unconfigured':
          throw new Error(tr('Choose a transcription connection in Dictation settings.'));
      }
    },
  };
}

export const supportsDictationOnPlatform = (os: string, idiom: string): boolean =>
  (os === 'macos' || os === 'windows') && idiom !== 'terminal';

export function protocolSupportsModelAndHints(
  protocol: DictationProtocol | null | undefined,
): boolean {
  return protocol !== null && protocol !== undefined && protocol !== 'deepseek_tools_asr';
}

export function defaultModelPlaceholder(protocol: DictationProtocol | null | undefined): string {
  switch (protocol) {
    case 'deepgram_listen_v1':
      return 'nova-3';
    case 'dashscope_asr':
      return 'qwen3-asr-flash';
    case 'volcengine_asr_flash':
      return 'volc.bigasr.auc_turbo';
    default:
      return 'whisper-1';
  }
}

export function defaultLanguagePlaceholder(protocol: DictationProtocol | null | undefined): string {
  return protocol === 'volcengine_asr_flash' ? 'zh-CN' : 'en';
}

export type DictationProtocolLabelKey = 'Deepgram' | 'DashScope' | 'Volcengine Doubao';

export function proprietaryProtocolLabelKey(
  protocol: DictationProtocol | null | undefined,
): DictationProtocolLabelKey | null {
  switch (protocol) {
    case 'deepgram_listen_v1':
      return 'Deepgram';
    case 'dashscope_asr':
      return 'DashScope';
    case 'volcengine_asr_flash':
      return 'Volcengine Doubao';
    default:
      return null;
  }
}

export const ONNX_RUNTIME_ASSET_ID = 'onnxruntime';

export type AssetDisplayState =
  | 'not_installed'
  | 'partial'
  | 'downloading'
  | 'installed'
  | 'corrupted';

export interface SummarizedAssetGroup {
  state: AssetDisplayState;
  verified: boolean;
  installedBytes: number;
  downloadedBytes: number;
  expectedBytes: number;
  percent: number;
}

export function summarizeVoiceAssetGroup(items: VoiceAssetItemSummary[]): SummarizedAssetGroup {
  if (items.length === 0) {
    return {
      state: 'not_installed',
      verified: false,
      installedBytes: 0,
      downloadedBytes: 0,
      expectedBytes: 0,
      percent: 0,
    };
  }
  const expectedBytes = items.reduce((sum, item) => sum + (item.expectedBytes || 0), 0);
  const installedBytes = items.reduce((sum, item) => sum + (item.installedBytes || 0), 0);
  const downloadedBytes = items.reduce((sum, item) => sum + (item.downloadedBytes || 0), 0);
  const percent =
    expectedBytes > 0
      ? Math.min(100, Math.max(0, Math.round((downloadedBytes / expectedBytes) * 100)))
      : 0;
  if (items.some((item) => item.state === 'downloading')) {
    return {
      state: 'downloading',
      verified: false,
      installedBytes,
      downloadedBytes,
      expectedBytes,
      percent,
    };
  }
  if (items.some((item) => item.state === 'corrupted')) {
    return {
      state: 'corrupted',
      verified: false,
      installedBytes,
      downloadedBytes,
      expectedBytes,
      percent,
    };
  }
  if (items.every((item) => item.state === 'installed')) {
    return {
      state: 'installed',
      verified: items.every((item) => item.verified),
      installedBytes,
      downloadedBytes,
      expectedBytes,
      percent: 100,
    };
  }
  if (installedBytes > 0 || items.some((item) => item.state === 'installed')) {
    return {
      state: 'partial',
      verified: false,
      installedBytes,
      downloadedBytes,
      expectedBytes,
      percent,
    };
  }
  return {
    state: 'not_installed',
    verified: false,
    installedBytes,
    downloadedBytes,
    expectedBytes,
    percent,
  };
}

export type VoiceAssetActionResult = Output<'settings', 'voiceAssetInstall'>;

export type VoiceAssetOriginalMutationEvent =
  | { kind: 'progress'; value: unknown }
  | { kind: 'not_dispatched' }
  | { kind: 'finished'; reply: unknown; cleanupError: string | null };

export type VoiceAssetOriginalMutation = {
  readonly operationId: string;
  next(): Promise<unknown>;
  cancel(): void;
};

export type VoiceAssetsHost = {
  query(
    endpoint: 'settings',
    method: 'voiceAssetsStatus',
    input: { verify: boolean },
  ): Promise<unknown>;
  beginSetting(
    endpoint: 'settings',
    method: 'voiceAssetInstall',
    input: { assetId: string },
    secret?: string | null,
  ): Promise<VoiceAssetOriginalMutation>;
  settingsMutation(
    endpoint: 'settings',
    method: 'voiceAssetRemove',
    input: { assetId: string },
  ): Promise<unknown>;
};

export type VoiceAssetRecoveredOperation = {
  endpoint: string;
  method: string;
};

export type VoiceAssetSettingsOperations = {
  busy(): boolean;
  pending(): readonly unknown[];
  pendingKnown(): boolean;
  run(operation: () => Promise<void>, options?: { background?: boolean }): Promise<void>;
  onRecovered?(
    listener: (original: VoiceAssetRecoveredOperation, value: unknown) => Promise<void> | void,
  ): () => void;
  onRecoveryError?(
    listener: (reason: unknown, original?: VoiceAssetRecoveredOperation) => void,
  ): () => void;
};

export type VoiceAssetsControllerBinding = {
  operations?: VoiceAssetSettingsOperations;
  externalBusy?: () => boolean;
  onAfterMutation?: () => Promise<void> | void;
  onDownloadingChange?: (downloading: boolean) => void;
};

export type VoiceAssetsControllerDeps = VoiceAssetsControllerBinding & {
  host: VoiceAssetsHost;
  signal: <T>(initial: T) => DictationSignal<T>;
  extractMutationValue?: (reply: unknown) => VoiceAssetActionResult | null;
};

/**
 * Shared controller for on-device voice asset status, install, cancel, and remove.
 *
 * Guarantees:
 * - Runs `install` and `remove` inside `SettingsOperations.run(..., { background: true })`
 *   so Settings navigation stays responsive (`navigationBusy() === false`) while
 *   `operations.busy()` still disables conflicting writes across Settings.
 * - Owns the in-flight `OriginalMutation` Call independently of page mount/unmount:
 *   pages call `attach(...)` / `detach()` so leaving Settings mid-download keeps the
 *   download running (pausing UI polling) and returning re-subscribes with working Cancel.
 * - Subscribes to `SettingsOperations.onRecovered` / `onRecoveryError` so reconnected
 *   recovery of `voiceAssetInstall` / `voiceAssetRemove` refreshes status cleanly.
 * - Uses `host.beginSetting('settings', 'voiceAssetInstall', ...)` so mid-download
 *   cancellation cancels the original reserved Settings call directly and consumes its
 *   final receipt (never colliding with the single-owner Settings journal reservation).
 * - Checks both `install` and `remove` receipts via `extractMutationValue` (`settingsValue`)
 *   so resolved promises carrying failed operation receipts always surface errors.
 * - Separate `loadError` vs `mutationError` so a succeeding status refresh never
 *   swallows an operation error; `mutationError` clears only on a new user action.
 * - Independent `installingId`, `removingId`, and `cancellingId` states so clicking
 *   Cancel disables only the Cancel button without prematurely unlocking other actions.
 * - `verify: true` is requested ONLY when an install actually finishes with
 *   `status === 'installed'` (skipping redundant 153 MB SHA-256 passes on cancel/error).
 * - Deduplicates overlapping non-forced `refresh()` calls and guards against stale
 *   responses overwriting newer snapshots via a monotonic request sequence number.
 */
export function createVoiceAssetsController(deps: VoiceAssetsControllerDeps) {
  const {
    host,
    signal,
    operations: baseOperations,
    externalBusy: baseExternalBusy,
    extractMutationValue,
    onAfterMutation: baseOnAfterMutation,
    onDownloadingChange: baseOnDownloadingChange,
  } = deps;
  const status = signal<VoiceAssetsStatus | null>(null);
  const loading = signal(false);
  const loadError = signal('');
  const mutationError = signal('');
  const installingId = signal<string | null>(null);
  const removingId = signal<string | null>(null);
  const cancellingId = signal<string | null>(null);

  type AttachmentEntry = {
    binding: VoiceAssetsControllerBinding;
    stopRecovered?: () => void;
    stopRecoveryError?: () => void;
  };

  let alive = true;
  let requestSeq = 0;
  let inFlightRefresh: Promise<VoiceAssetsStatus | null> | null = null;
  let inFlightVerify = false;
  let activeInstallMutation: VoiceAssetOriginalMutation | null = null;
  let cancelRequestedFor: string | null = null;
  const attachments = new Set<AttachmentEntry>();

  const activeOperations = (): VoiceAssetSettingsOperations | undefined => {
    let latest: VoiceAssetSettingsOperations | undefined = baseOperations;
    for (const entry of attachments) {
      if (entry.binding.operations) latest = entry.binding.operations;
    }
    return latest;
  };

  const hasExternalBusy = (): boolean => {
    if (baseExternalBusy?.()) return true;
    for (const entry of attachments) {
      if (entry.binding.externalBusy?.()) return true;
    }
    return false;
  };

  const notifyDownloading = (downloading: boolean) => {
    baseOnDownloadingChange?.(downloading);
    for (const entry of attachments) {
      entry.binding.onDownloadingChange?.(downloading);
    }
  };

  const notifyAfterMutation = async () => {
    await baseOnAfterMutation?.();
    for (const entry of [...attachments]) {
      await entry.binding.onAfterMutation?.();
    }
  };

  const hasActiveDownload = (snapshot: VoiceAssetsStatus | null = status()): boolean =>
    installingId() !== null ||
    Boolean(snapshot?.assets.some((item) => item.state === 'downloading'));

  const parseActionResult = (raw: unknown): VoiceAssetActionResult | null => {
    const reply =
      raw && typeof raw === 'object' && 'reply' in raw ? (raw as { reply: unknown }).reply : raw;
    if (extractMutationValue) {
      return extractMutationValue(reply);
    }
    if (
      reply &&
      typeof reply === 'object' &&
      'status' in reply &&
      typeof (reply as { status: unknown }).status === 'string'
    ) {
      return reply as VoiceAssetActionResult;
    }
    return null;
  };

  const refresh = (options?: {
    verify?: boolean;
    force?: boolean;
  }): Promise<VoiceAssetsStatus | null> => {
    if (!alive) return Promise.resolve(null);
    const verify = Boolean(options?.verify);
    const force = Boolean(options?.force);
    if (inFlightRefresh && !force && (!verify || inFlightVerify)) {
      return inFlightRefresh;
    }
    const seq = ++requestSeq;
    loading.set(true);
    inFlightVerify = verify;

    let task: Promise<VoiceAssetsStatus | null> | null = null;
    task = (async (): Promise<VoiceAssetsStatus | null> => {
      try {
        const next = (await host.query('settings', 'voiceAssetsStatus', {
          verify,
        })) as VoiceAssetsStatus;
        if (!alive || seq !== requestSeq) return status();
        status.set(next);
        loadError.set('');
        notifyDownloading(hasActiveDownload(next));
        return next;
      } catch (reason) {
        if (alive && seq === requestSeq) {
          loadError.set(reason instanceof Error ? reason.message : String(reason));
        }
        return null;
      } finally {
        if (alive && seq === requestSeq) {
          loading.set(false);
        }
        if (inFlightRefresh === task) {
          inFlightRefresh = null;
          inFlightVerify = false;
        }
      }
    })();

    inFlightRefresh = task;
    return task;
  };

  const operationsBlocked = () => {
    const ops = activeOperations();
    return Boolean(ops && (ops.busy() || !ops.pendingKnown() || ops.pending().length > 0));
  };
  const mutating = () => installingId() !== null || removingId() !== null;
  const blocked = () => mutating() || operationsBlocked() || hasExternalBusy();
  const canCancel = (assetId: string) => installingId() === assetId && cancellingId() === null;

  const isVoiceAssetOperation = (original?: VoiceAssetRecoveredOperation): boolean =>
    original?.endpoint === 'settings' &&
    (original.method === 'voiceAssetInstall' || original.method === 'voiceAssetRemove');

  const subscribeOperations = (ops?: VoiceAssetSettingsOperations) => {
    const stopRecovered = ops?.onRecovered?.((original) => {
      if (!alive || !isVoiceAssetOperation(original)) return;
      void refresh({ verify: false, force: true });
      void notifyAfterMutation();
    });
    const stopRecoveryError = ops?.onRecoveryError?.((reason, original) => {
      if (!alive || !isVoiceAssetOperation(original)) return;
      mutationError.set(reason instanceof Error ? reason.message : String(reason));
    });
    return { stopRecovered, stopRecoveryError };
  };

  const baseSubscriptions = subscribeOperations(baseOperations);

  const attach = (binding: VoiceAssetsControllerBinding): (() => void) => {
    if (!alive) return () => {};
    const subs: { stopRecovered?: () => void; stopRecoveryError?: () => void } =
      binding.operations && binding.operations !== baseOperations
        ? subscribeOperations(binding.operations)
        : {};
    const entry: AttachmentEntry = {
      binding,
      stopRecovered: subs.stopRecovered,
      stopRecoveryError: subs.stopRecoveryError,
    };
    attachments.add(entry);
    binding.onDownloadingChange?.(hasActiveDownload());
    let detached = false;
    return () => {
      if (detached) return;
      detached = true;
      attachments.delete(entry);
      entry.stopRecovered?.();
      entry.stopRecoveryError?.();
      entry.binding.onDownloadingChange?.(false);
    };
  };

  const runWithOperations = (work: () => Promise<void>): Promise<void> => {
    const ops = activeOperations();
    return ops ? ops.run(work, { background: true }) : work();
  };

  const install = async (assetId: string): Promise<void> => {
    if (!alive || blocked()) return;
    await runWithOperations(async () => {
      if (!alive || mutating()) return;
      mutationError.set('');
      installingId.set(assetId);
      cancelRequestedFor = null;
      notifyDownloading(true);
      let installedOk = false;
      try {
        const mutation = await host.beginSetting(
          'settings',
          'voiceAssetInstall',
          { assetId },
          null,
        );
        activeInstallMutation = mutation;
        if (!alive || cancelRequestedFor === assetId) {
          mutation.cancel();
        }
        for (;;) {
          const event = (await mutation.next()) as VoiceAssetOriginalMutationEvent | null;
          if (!event || typeof event !== 'object' || !('kind' in event)) {
            throw new Error('The download did not finish cleanly.');
          }
          if (event.kind === 'not_dispatched') {
            break;
          }
          if (event.kind === 'progress') {
            continue;
          }
          if (event.kind !== 'finished') {
            throw new Error('The download did not finish cleanly.');
          }
          const parsed = parseActionResult(event.reply);
          if (event.cleanupError) {
            throw new Error(event.cleanupError);
          }
          if (parsed?.status === 'installed') {
            installedOk = true;
          } else if (parsed?.status === 'failed') {
            throw new Error(parsed.message || 'Voice asset installation failed.');
          }
          break;
        }
      } catch (reason) {
        if (alive) {
          mutationError.set(reason instanceof Error ? reason.message : String(reason));
        }
      } finally {
        activeInstallMutation = null;
        cancelRequestedFor = null;
        if (alive) {
          installingId.set(null);
          cancellingId.set(null);
          await refresh({ verify: installedOk, force: true });
          await notifyAfterMutation();
        }
      }
    });
  };

  const cancel = async (assetId: string): Promise<void> => {
    if (!alive || !canCancel(assetId)) return;
    cancellingId.set(assetId);
    cancelRequestedFor = assetId;
    activeInstallMutation?.cancel();
  };

  const remove = async (assetId: string): Promise<void> => {
    if (!alive || blocked()) return;
    await runWithOperations(async () => {
      if (!alive || mutating()) return;
      mutationError.set('');
      removingId.set(assetId);
      try {
        const reply = await host.settingsMutation('settings', 'voiceAssetRemove', { assetId });
        const parsed = parseActionResult(reply);
        if (parsed?.status === 'failed') {
          throw new Error(parsed.message || 'Failed to remove voice asset.');
        }
      } catch (reason) {
        if (alive) {
          mutationError.set(reason instanceof Error ? reason.message : String(reason));
        }
      } finally {
        if (alive) {
          removingId.set(null);
          await refresh({ verify: false, force: true });
          await notifyAfterMutation();
        }
      }
    });
  };

  const displayError = () => mutationError() || loadError();
  const clearMutationError = () => mutationError.set('');
  const dispose = () => {
    alive = false;
    baseSubscriptions.stopRecovered?.();
    baseSubscriptions.stopRecoveryError?.();
    for (const entry of [...attachments]) {
      entry.stopRecovered?.();
      entry.stopRecoveryError?.();
      entry.binding.onDownloadingChange?.(false);
    }
    attachments.clear();
    activeInstallMutation?.cancel();
    activeInstallMutation = null;
    cancelRequestedFor = null;
    inFlightRefresh = null;
    baseOnDownloadingChange?.(false);
  };

  return {
    status,
    loading,
    loadError,
    mutationError,
    displayError,
    installingId,
    removingId,
    cancellingId,
    mutating,
    blocked,
    canCancel,
    attach,
    refresh,
    install,
    cancel,
    remove,
    clearMutationError,
    dispose,
  };
}

export type VoiceAssetsController = ReturnType<typeof createVoiceAssetsController>;
