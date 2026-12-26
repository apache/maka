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
  DictationProtocol,
  DictationTarget,
  SettingsPreferencesUpdated,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { Output } from './host';

export type DictationStatus = Output<'settings', 'dictationStatus'>;
export type DictationChoice = DictationStatus['choices'][number];
export type DictationResolved = NonNullable<DictationStatus['resolved']>;
export type DictationAudioDestination = DictationChoice['audioDestination'];
export type ManagedLocalModelStatus = NonNullable<DictationStatus['managedLocalModels']>[number];
export type ManagedLocalModelPhase = ManagedLocalModelStatus['phase'];
export type RecordingTargetPayload = ConnectionVersionBasis | { managedLocalModelId: string };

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
  settingsMutation(
    endpoint: 'settings',
    method:
      | 'updateAssistantPreferences'
      | 'dictationManagedModelDownload'
      | 'dictationManagedModelCancel'
      | 'dictationManagedModelDelete',
    input:
      | {
          expectedRevision: number;
          mutation: { kind: 'dictation'; value: DictationPolicy };
        }
      | { modelId: string },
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

export function emptyDictationPolicy(): DictationPolicy {
  return {
    target: null,
    allowLoopback: false,
    language: null,
    prompt: null,
  };
}

export function isConnectionTarget(
  target: DictationTarget | null | undefined,
): target is Extract<DictationTarget, { kind: 'connection' }> {
  return target?.kind === 'connection';
}

export function isManagedLocalTarget(
  target: DictationTarget | null | undefined,
): target is Extract<DictationTarget, { kind: 'managed_local' }> {
  return target?.kind === 'managed_local';
}

export function normalizeDictationPolicy(policy?: DictationPolicy | null): DictationPolicy {
  if (!policy) return emptyDictationPolicy();
  let target: DictationTarget | null = null;
  if (isManagedLocalTarget(policy.target)) {
    target = {
      kind: 'managed_local',
      modelId: policy.target.modelId.trim(),
    };
  } else if (isConnectionTarget(policy.target)) {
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

export function isDeviceOnlyDestination(
  destination: DictationAudioDestination | null | undefined,
): boolean {
  return destination === 'device_only';
}

export function formatModelBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes >= 1024 * 1024 * 1024) {
    return (bytes / (1024 * 1024 * 1024)).toFixed(1) + ' GB';
  }
  if (bytes >= 1024 * 1024) {
    return Math.round(bytes / (1024 * 1024)) + ' MB';
  }
  if (bytes >= 1024) {
    return Math.round(bytes / 1024) + ' KB';
  }
  return Math.round(bytes) + ' B';
}

export function managedLocalModelProgressPercent(model: ManagedLocalModelStatus): number {
  if (model.phase === 'installed' || model.phase === 'verifying') return 100;
  if (!model.totalBytes || model.totalBytes <= 0) return 0;
  const ratio = Math.max(0, Math.min(1, model.downloadedBytes / model.totalBytes));
  return Math.round(ratio * 100);
}

export function hasActiveManagedDownload(models: readonly ManagedLocalModelStatus[]): boolean {
  return models.some((model) => model.phase === 'downloading' || model.phase === 'verifying');
}

export function buildManagedLocalTarget(modelId: string): DictationTarget {
  return {
    kind: 'managed_local',
    modelId: modelId.trim(),
  };
}

const IPV4_LOOPBACK_RE =
  /^127\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)$/;

/**
 * Returns true when `baseUrl` is an HTTP(S) URL targeting the local loopback
 * interface (`localhost`, `127.0.0.0/8`, or `::1`), matching backend
 * `is_loopback_url` so keyless local endpoints can be saved and selected.
 */
export function isLoopbackBaseUrl(baseUrl: string | null | undefined): boolean {
  if (typeof baseUrl !== 'string') return false;
  const trimmed = baseUrl.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return false;
    const host = parsed.hostname.toLowerCase();
    return (
      host === 'localhost' || host === '::1' || host === '[::1]' || IPV4_LOOPBACK_RE.test(host)
    );
  } catch {
    return false;
  }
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
    isConnectionTarget(previousTarget) &&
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
  | 'The selected local speech model is unavailable. Choose another model.'
  | 'Download the selected local speech model before recording.'
  | 'Local speech runtime is not installed on this device.'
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
    case 'incompatible_model':
      return 'The selected model is not supported for batch dictation. Choose a batch-compatible model.';
    case 'connection_disabled':
      return 'The selected connection is disabled. Re-enable it in Models or choose another.';
    case 'connection_missing':
      return 'The selected connection was removed. Choose another connection.';
    case 'connection_not_eligible':
    case 'unsupported_protocol':
      return 'The selected connection no longer supports transcription. Choose another connection.';
    case 'managed_model_unknown':
      return 'The selected local speech model is unavailable. Choose another model.';
    case 'managed_model_not_installed':
      return 'Download the selected local speech model before recording.';
    case 'local_runtime_unavailable':
      return 'Local speech runtime is not installed on this device.';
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
  const isManagedLocal =
    isManagedLocalTarget(policy.target) || Boolean(resolved?.managedLocalModelId);
  const model = isManagedLocal
    ? ''
    : isConnectionTarget(policy.target) && protocolSupportsModelAndHints(policy.target.protocol)
      ? (policy.target.model ?? resolved?.model ?? '')
      : !policy.target && protocolSupportsModelAndHints(resolved?.protocol)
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
  | { kind: 'managed_local'; modelId: string }
  | { kind: 'legacy' }
  | { kind: 'blocked'; messageKey: DictationBlockedMessageKey }
  | { kind: 'unconfigured' };

export function resolveRecordingTarget(
  status: DictationStatus,
  hasLegacyEnvKey: boolean,
  legacyConnection?: string | null,
): RecordingResolution {
  const effective = applyLegacyConnectionFallback(status, legacyConnection);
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
    if (resolved.ready && resolved.managedLocalModelId) {
      return { kind: 'managed_local', modelId: resolved.managedLocalModelId };
    }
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
  const pendingModelActions = signal<ReadonlySet<string>>(new Set());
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

  const selectManagedLocalModel = (modelId: string) =>
    patchDiscreteField(() => ({ target: buildManagedLocalTarget(modelId) }));

  const setAllowLoopback = (allowLoopback: boolean) =>
    patchDiscreteField(() => ({ allowLoopback }));

  const isModelActionPending = (modelId: string): boolean => pendingModelActions().has(modelId);

  const runManagedModelAction = async (
    method:
      | 'dictationManagedModelDownload'
      | 'dictationManagedModelCancel'
      | 'dictationManagedModelDelete',
    modelId: string,
  ): Promise<DictationStatus | null> => {
    if (pendingModelActions().has(modelId)) return status();
    const added = new Set(pendingModelActions());
    added.add(modelId);
    pendingModelActions.set(added);
    try {
      await initialize();
      await host.settingsMutation('settings', method, { modelId });
      return await refresh({ force: true });
    } catch (reason) {
      setError(String(reason), 'save');
      return null;
    } finally {
      const removed = new Set(pendingModelActions());
      if (removed.delete(modelId)) {
        pendingModelActions.set(removed);
      }
    }
  };

  /**
   * Multi-field text save (model, language, prompt) against the revision the user
   * edited from. Never blindly replays on revision_conflict: refreshes the latest
   * snapshot and returns { kind: 'conflict' } so the caller keeps the user's draft
   * and surfaces an explicit conflict notice. Never rethrows IPC errors so UI
   * fire-and-forget callers cannot trigger unhandled Promise rejections.
   */
  const saveTextFields = async (
    fields: {
      model?: string | null;
      language: string | null;
      prompt: string | null;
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
        if (isConnectionTarget(nextTarget) && protocolSupportsModelAndHints(nextTarget.protocol)) {
          nextTarget = {
            ...nextTarget,
            model: normalizeOptionalText(fields.model),
          };
        } else if (
          !nextTarget &&
          currentEffective.resolved &&
          !currentEffective.resolved.managedLocalModelId &&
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
      const nextPolicy = applyDictationPolicyPatch(basePolicy, {
        target: nextTarget,
        language: fields.language,
        prompt: fields.prompt,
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

  const enableForConnection = async (connectionId: string) => {
    await initialize();
    if (!enabled()) {
      await storage.setItem(prefix() + 'enabled', 'true');
      enabled.set(true);
    }
    await refresh({ force: true });
    await selectConnection(connectionId);
  };

  const policy = (): DictationPolicy => status()?.policy ?? emptyDictationPolicy();
  const choices = (): DictationChoice[] => status()?.choices ?? [];
  const resolved = (): DictationResolved | null => status()?.resolved ?? null;
  const managedLocalModels = (): ManagedLocalModelStatus[] => status()?.managedLocalModels ?? [];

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
    managedLocalModels,
    loading,
    busy,
    pendingModelActions,
    isModelActionPending,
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
    selectManagedLocalModel: (modelId: string): Promise<DiscreteCommitOutcome | null> =>
      selectManagedLocalModel(modelId).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    downloadManagedModel: (modelId: string): Promise<DictationStatus | null> =>
      runManagedModelAction('dictationManagedModelDownload', modelId),
    cancelManagedModelDownload: (modelId: string): Promise<DictationStatus | null> =>
      runManagedModelAction('dictationManagedModelCancel', modelId),
    deleteManagedModel: (modelId: string): Promise<DictationStatus | null> =>
      runManagedModelAction('dictationManagedModelDelete', modelId),
    setAllowLoopback: (allowed: boolean): Promise<DiscreteCommitOutcome | null> =>
      setAllowLoopback(allowed).catch((e) => {
        setError(String(e), 'save');
        return null;
      }),
    saveTextFields,
    enableForConnection,
    async recordingConnection(): Promise<RecordingTargetPayload | undefined> {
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
        case 'managed_local':
          return { managedLocalModelId: outcome.modelId };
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
