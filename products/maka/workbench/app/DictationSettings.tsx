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

import { host } from 'maka/host';
import { cleanup, effect, signal, Text, untracked, View, type JSX } from 'nsh';
import type {
  SettingsDefaultModel,
  SettingsModelChoice,
} from '../../../../packages/plugin-sdk/src/index.js';
import { BrandIcon } from './BrandIcon';
import {
  resolveBuiltinLocalPolishNoticeKind,
  resolveLocalDictationPolishAction,
} from './builtinLocalModelsCore';
import { DictationMicrophoneSelect } from './DictationMicrophoneSelect';
import {
  dictationPreferences as dictation,
  type DiscreteCommitOutcome,
} from './dictationPreferences';
import {
  blockedReasonMessageKey,
  createVoiceAssetsController,
  decodePolishModelChoice,
  DEFAULT_LOCAL_VOICE_MODEL_ID,
  defaultLanguagePlaceholder,
  hasQwen3Asr17bAssets,
  hasQwen3AsrAssets,
  isOnnxWhisperModelId,
  QWEN3_ASR_1_7B_BUNDLE_IDS,
  QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID,
  QWEN3_ASR_BUNDLE_IDS,
  QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
  qwen3_1_7bAssetDescriptionKey,
  qwen3_1_7bModelDescriptionKey,
  qwen3_1_7bModelOptionTitleKey,
  qwen3AssetDescriptionKey,
  qwen3ModelDescriptionKey,
  qwen3ModelOptionTitleKey,
  resolveQwen3Acceleration,
  selectedLocalVoiceModelId,
  WHISPER_BASE_BUNDLE_IDS,
  WHISPER_SMALL_BUNDLE_IDS,
  WHISPER_SMALL_LOCAL_VOICE_MODEL_ID,
  defaultModelPlaceholder,
  encodePolishModelChoice,
  hasRelevantLoopback,
  isLocalNativeTarget,
  isLoopbackDestination,
  isPolishDictionaryDirty,
  isTextDraftDirty,
  MAX_DICTATION_POLISH_DICTIONARY_TERMS,
  MAX_DICTATION_POLISH_TERM_CHARS,
  nextBaselineAfterLocalDiscreteCommit,
  normalizeDictationPolishPolicy,
  ONNX_RUNTIME_ASSET_ID,
  parsePolishDictionaryTerms,
  POLISH_DEFAULT_MODEL_VALUE,
  proprietaryProtocolLabelKey,
  protocolSupportsModelAndHints,
  resolveExpectedTextRevision,
  savedPolishDictionaryDraft,
  savedTextDraft,
  summarizeVoiceAssetGroup,
  type DictationChoice,
  type SummarizedAssetGroup,
  type VoiceAssetActionResult,
  type VoiceAssetsController,
} from './dictationSettingsCore';
import { createHost, uiHost } from './host';
import { readSettingsModels } from './settingsModels';
import {
  createSettingsOperations,
  settingsValue,
  type SettingsOperations,
} from './settingsOperations';
import { InlineCallout } from './Feedback';
import { tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { createSettingsDiscard } from './settingsDiscard';
import {
  SettingsBody,
  SettingsButton,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSelect,
  SettingsSwitch,
  SettingsTextArea,
} from './SettingsPage';
import { resolveSurfaceStatusForeground, useResolvedTheme } from '@maka-agent/ui';

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return Math.round(bytes) + ' B';
  const kb = bytes / 1024;
  if (kb < 1024) return kb.toFixed(1) + ' KB';
  const mb = kb / 1024;
  if (mb < 1024) return mb.toFixed(1) + ' MB';
  return (mb / 1024).toFixed(2) + ' GB';
}

export function createDictationDraft() {
  const model = signal('');
  const language = signal('');
  const prompt = signal('');
  const dictionaryText = signal('');
  const syncedRevision = signal<number | null>(null);
  const syncedSignature = signal('');
  const baselineRevision = signal<number | null>(null);

  const saved = () => savedTextDraft(dictation.status());
  const savedDictionary = () => savedPolishDictionaryDraft(dictation.status());
  const snapshotSignature = (status: ReturnType<typeof dictation.status>) =>
    JSON.stringify({
      ...savedTextDraft(status),
      dictionaryText: savedPolishDictionaryDraft(status),
    });

  const parsedDictionary = () => parsePolishDictionaryTerms(dictionaryText());
  const dictionaryTerms = () => parsedDictionary().terms;
  const dictionaryErrorKey = () => parsedDictionary().errorKey;
  const dictionaryError = () => {
    const key = dictionaryErrorKey();
    return key ? tr(key) : null;
  };

  const reset = () => {
    const currentStatus = dictation.status();
    const next = savedTextDraft(currentStatus);
    const nextDict = savedPolishDictionaryDraft(currentStatus);
    model.set(next.model);
    language.set(next.language);
    prompt.set(next.prompt);
    dictionaryText.set(nextDict);
    baselineRevision.set(currentStatus?.revision ?? null);
    syncedRevision.set(currentStatus?.revision ?? null);
    syncedSignature.set(snapshotSignature(currentStatus));
  };

  const isPolishEnabled = () => Boolean(dictation.status()?.policy.polish?.enabled);

  const dirty = () =>
    isTextDraftDirty({ model: model(), language: language(), prompt: prompt() }, saved()) ||
    (isPolishEnabled() && isPolishDictionaryDirty(dictionaryText(), savedDictionary()));

  const confirm = createSettingsDiscard(dirty, reset);

  const syncFromServer = () => {
    const currentStatus = dictation.status();
    if (!currentStatus) return;
    const next = savedTextDraft(currentStatus);
    const nextDict = savedPolishDictionaryDraft(currentStatus);
    const signature = snapshotSignature(currentStatus);
    const prevSig = untracked(syncedSignature);
    const prevRev = untracked(syncedRevision);
    if (prevRev === null) {
      model.set(next.model);
      language.set(next.language);
      prompt.set(next.prompt);
      dictionaryText.set(nextDict);
      baselineRevision.set(currentStatus.revision);
      syncedRevision.set(currentStatus.revision);
      syncedSignature.set(signature);
      return;
    }
    if (signature !== prevSig) {
      const prevParsed = JSON.parse(prevSig) as {
        model: string;
        language: string;
        prompt: string;
        dictionaryText?: string;
      };
      const wasDirty =
        isTextDraftDirty(
          {
            model: untracked(model),
            language: untracked(language),
            prompt: untracked(prompt),
          },
          prevParsed,
        ) ||
        (isPolishEnabled() &&
          isPolishDictionaryDirty(untracked(dictionaryText), prevParsed.dictionaryText ?? ''));
      syncedRevision.set(currentStatus.revision);
      syncedSignature.set(signature);
      if (!wasDirty) {
        model.set(next.model);
        language.set(next.language);
        prompt.set(next.prompt);
        dictionaryText.set(nextDict);
        baselineRevision.set(currentStatus.revision);
      }
    } else if (currentStatus.revision !== prevRev) {
      syncedRevision.set(currentStatus.revision);
      if (!untracked(dirty)) {
        baselineRevision.set(currentStatus.revision);
      }
    }
  };

  const supportsModelAndHints = () => {
    const currentStatus = dictation.status();
    const target = currentStatus?.policy.target;
    const protocol =
      (target?.kind === 'connection' ? target.protocol : null) ??
      currentStatus?.resolved?.protocol ??
      null;
    return protocolSupportsModelAndHints(protocol);
  };

  const canSave = () =>
    !dictation.busy() && dirty() && (!isPolishEnabled() || dictionaryErrorKey() === null);

  const adoptLocalDiscreteCommit = (outcome: DiscreteCommitOutcome | null) => {
    if (!outcome) return;
    const nextBaseline = nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: untracked(baselineRevision),
      previousRevision: outcome.previousRevision,
      committedRevision: outcome.committedRevision,
      hadConflict: outcome.hadConflict,
      previousTextSignature: untracked(syncedSignature),
      committedTextSignature: snapshotSignature(outcome.status),
    });
    baselineRevision.set(nextBaseline);
  };

  const save = async () => {
    if (!canSave()) return;
    const polishOn = isPolishEnabled();
    const parsedDict = polishOn ? parsedDictionary() : null;
    if (parsedDict && parsedDict.errorKey !== null) return;
    const currentStatus = dictation.status();
    const expectedRevision = resolveExpectedTextRevision(
      baselineRevision(),
      currentStatus?.revision,
    );
    try {
      const outcome = await dictation.saveTextFields(
        {
          ...(supportsModelAndHints() ? { model: model() } : {}),
          language: language(),
          prompt: prompt(),
          ...(parsedDict ? { polishDictionaryTerms: parsedDict.terms } : {}),
        },
        expectedRevision,
      );
      if (outcome.kind === 'committed') {
        reset();
      } else if (outcome.kind === 'conflict') {
        // Advance baselineRevision to the freshly fetched revision so the user's next
        // explicit Save after reviewing the conflict targets the current server state.
        baselineRevision.set(dictation.status()?.revision ?? expectedRevision);
      }
    } catch {
      // saveTextFields records the save error state and never rethrows; keep draft.save() safe.
    }
  };

  return {
    model,
    language,
    prompt,
    dictionaryText,
    dictionaryTerms,
    dictionaryError,
    dirty,
    canSave,
    reset,
    save,
    syncFromServer,
    adoptLocalDiscreteCommit,
    confirm,
  };
}

export type DictationDraft = ReturnType<typeof createDictationDraft>;

const voiceAssetsRegistrySymbol = Symbol.for('maka.dictation.voiceAssets');

export function getSharedVoiceAssetsController(): VoiceAssetsController {
  const globals = globalThis as Record<symbol, Map<string, VoiceAssetsController> | undefined>;
  const registry = (globals[voiceAssetsRegistrySymbol] ??= new Map());
  const rootKey = host.rootId || 'local';
  let controller = registry.get(rootKey);
  if (!controller) {
    controller = createVoiceAssetsController({
      host,
      signal,
      extractMutationValue: (reply) => settingsValue(reply) as VoiceAssetActionResult,
      onAfterMutation: () =>
        dictation.refresh({ force: true }).then(
          () => undefined,
          () => undefined,
        ),
    });
    registry.set(rootKey, controller);
  }
  return controller;
}

export function DictationSettings(props: {
  draft?: DictationDraft;
  operations?: SettingsOperations;
  voiceAssets?: VoiceAssetsController;
  addConnection?: () => void;
  openBuiltinLocalModels?: () => void;
  managedLifecycle?: boolean;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const draft = props.draft ?? createDictationDraft();
  const operations = props.operations ?? createSettingsOperations(createHost(uiHost));
  const advancedOpen = signal(false);
  const availableModels = signal<SettingsModelChoice[]>([]);
  const defaultChatModel = signal<SettingsDefaultModel | null>(null);
  let mounted = true;
  let lastModelsStatus: ReturnType<typeof dictation.status> = null;
  let modelsLoadGeneration = 0;
  let pollTimer: ReturnType<typeof setInterval> | null = null;

  const stopPolling = () => {
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  const assetsController = props.voiceAssets ?? getSharedVoiceAssetsController();
  const detachAssets = assetsController.attach({
    operations,
    externalBusy: () => dictation.busy(),
    onDownloadingChange: (downloading) => {
      if (downloading) {
        if (pollTimer === null) {
          pollTimer = setInterval(() => {
            void assetsController.refresh({ verify: false });
          }, 1200);
        }
      } else {
        stopPolling();
      }
    },
  });

  operations.onRecovered((original) => {
    if (original.endpoint === 'settings' && original.method === 'updateAssistantPreferences') {
      void dictation.refresh({ force: true }).catch(() => {});
    }
  });

  cleanup(() => {
    mounted = false;
    stopPolling();
    detachAssets();
  });

  const loadAvailableModels = () => {
    const generation = ++modelsLoadGeneration;
    void readSettingsModels(createHost(uiHost), () => mounted)
      .then((catalog) => {
        if (!mounted || !catalog || generation !== modelsLoadGeneration) return;
        availableModels.set(catalog.choices);
        defaultChatModel.set(catalog.defaultModel);
      })
      .catch(() => {});
  };
  const refreshPolishCatalog = () => {
    void dictation.refresh({ force: true }).catch(() => {});
  };

  if (!props.managedLifecycle) {
    void dictation.refresh().catch(() => {});
  }

  effect(() => {
    draft.syncFromServer();
  });

  const status = () => dictation.status();
  const policy = () => dictation.policy();
  const choices = () => dictation.choices();
  const resolved = () => dictation.resolved();
  const operationsBusy = () =>
    operations.busy() || !operations.pendingKnown() || operations.pending().length > 0;
  const busy = () => dictation.busy() || assetsController.mutating() || operationsBusy();
  const runPolicyWrite = (write: () => Promise<void>) => {
    if (busy()) return;
    void operations.run(async () => {
      try {
        await write();
      } catch {
        // dictationPreferences records save errors directly into dictation.error().
      }
    });
  };
  const isLocalMode = () => isLocalNativeTarget(policy().target);
  const voiceAssets = assetsController.status;

  effect(() => {
    if (dictation.enabled() && isLocalMode()) {
      void assetsController.refresh({ verify: false });
    } else {
      stopPolling();
    }
  });

  const connectionTarget = () => {
    const target = policy().target;
    return target?.kind === 'connection' ? target : null;
  };

  const activeChoice = (): DictationChoice | null => {
    const targetId = connectionTarget()?.connectionId ?? resolved()?.connectionId ?? null;
    if (!targetId) return null;
    return choices().find((choice) => choice.basis.connectionId === targetId) ?? null;
  };

  const selectedConnectionId = () =>
    connectionTarget()?.connectionId ?? resolved()?.connectionId ?? '';

  const connectionChoices = () => {
    const list = choices().map((choice) => ({
      value: choice.basis.connectionId,
      title: choice.name,
    }));
    const pinned = resolved();
    if (pinned && !list.some((item) => item.value === pinned.connectionId)) {
      list.unshift({
        value: pinned.connectionId,
        title: pinned.name ?? tr('Removed connection'),
      });
    }
    return list;
  };

  const destinationNote = (): string | undefined => {
    const current = resolved();
    const hostLabel = current?.endpointHost ?? activeChoice()?.endpointHost ?? null;
    const dest = current?.audioDestination ?? activeChoice()?.audioDestination ?? null;
    if (!hostLabel || !dest) return undefined;
    const base = isLoopbackDestination(dest)
      ? tr('Local · {host}', { host: hostLabel })
      : tr('Cloud · {host}', { host: hostLabel });
    const protoKey = proprietaryProtocolLabelKey(activeProtocol());
    return protoKey ? base + ' · ' + tr(protoKey) : base;
  };

  const selectedLocalModelId = () => selectedLocalVoiceModelId(policy().target);
  const qwen3Supported = () => hasQwen3AsrAssets(voiceAssets());
  const qwen3_1_7bSupported = () => hasQwen3Asr17bAssets(voiceAssets());
  const qwen3Acceleration = () => resolveQwen3Acceleration(voiceAssets());

  const localModelChoices = () => {
    const list = [
      {
        value: DEFAULT_LOCAL_VOICE_MODEL_ID,
        title: tr('Whisper Base (CPU · Fast)'),
      },
      {
        value: WHISPER_SMALL_LOCAL_VOICE_MODEL_ID,
        title: tr('Whisper Small (CPU · Balanced quality)'),
      },
    ];
    if (qwen3Supported() || selectedLocalModelId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID) {
      list.push({
        value: QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
        title: tr(qwen3ModelOptionTitleKey(qwen3Acceleration())),
      });
    }
    if (qwen3_1_7bSupported() || selectedLocalModelId() === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID) {
      list.push({
        value: QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID,
        title: tr(qwen3_1_7bModelOptionTitleKey(qwen3Acceleration())),
      });
    }
    return list;
  };

  const localModelDescription = () => {
    const modelId = selectedLocalModelId();
    if (modelId === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID) {
      return tr(qwen3_1_7bModelDescriptionKey(qwen3Acceleration()));
    }
    if (modelId === QWEN3_ASR_LOCAL_VOICE_MODEL_ID) {
      return tr(qwen3ModelDescriptionKey(qwen3Acceleration()));
    }
    if (modelId === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID) {
      return tr(
        'Balanced high-quality cross-platform CPU offline recognition via ONNX Runtime, better for Chinese and English mixed speech.',
      );
    }
    return tr('Fast cross-platform CPU offline recognition via ONNX Runtime.');
  };

  const blockedMessage = (): string | null => {
    if (isLocalMode()) {
      const selectedModel = selectedLocalModelId();
      const assetsLocal = voiceAssets()?.localAsr;
      const local =
        (assetsLocal && assetsLocal.modelId === selectedModel ? assetsLocal : null) ??
        status()?.localNative ??
        assetsLocal ??
        null;
      if (!local || local.ready) return null;
      const key = blockedReasonMessageKey(local.blockedReason);
      return key ? tr(key) : null;
    }
    const current = resolved();
    if (!current || current.ready) return null;
    const key = blockedReasonMessageKey(current.blockedReason);
    return key ? tr(key) : null;
  };

  const activeProtocol = () =>
    connectionTarget()?.protocol ?? resolved()?.protocol ?? activeChoice()?.defaultProtocol ?? null;

  const whisperGroup = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (WHISPER_BASE_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };

  const whisperSmallGroup = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (WHISPER_SMALL_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };

  const qwen3Group = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (QWEN3_ASR_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };

  const qwen3_1_7bGroup = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (QWEN3_ASR_1_7B_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };

  const ortGroup = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) => item.id === ONNX_RUNTIME_ASSET_ID);
    return summarizeVoiceAssetGroup(items);
  };

  const joinMeta = (base: string, detail: string): string => {
    const cleaned = base.trim().replace(/[.。]+$/u, '');
    return cleaned ? cleaned + ' · ' + detail : detail;
  };

  const showOrtRuntimeRow = (): boolean => {
    if (isOnnxWhisperModelId(selectedLocalModelId())) return true;
    if (assetsController.installingId() === ONNX_RUNTIME_ASSET_ID) return true;
    if (ortGroup().state !== 'not_installed') return true;
    const rtState = voiceAssets()?.ortRuntime.state;
    return rtState === 'loaded' || rtState === 'configured' || rtState === 'invalid';
  };

  const formatAssetStatus = (group: SummarizedAssetGroup): string => {
    switch (group.state) {
      case 'downloading':
        return tr('Downloading · {percent}%', { percent: group.percent });
      case 'installed':
        return group.verified
          ? tr('Verified · {size}', { size: formatBytes(group.installedBytes) })
          : tr('Installed · {size}', {
              size: formatBytes(group.installedBytes),
            });
      case 'partial':
        return tr('Partially installed · {size}', {
          size: formatBytes(group.installedBytes),
        });
      case 'corrupted':
        return group.installedBytes > 0
          ? tr('Corrupted') + ' · ' + formatBytes(group.installedBytes)
          : tr('Corrupted');
      default:
        return tr('Not installed');
    }
  };

  const ortRuntimeDescription = (): string => {
    const group = ortGroup();
    if (
      group.state === 'downloading' ||
      assetsController.installingId() === ONNX_RUNTIME_ASSET_ID
    ) {
      return tr('Downloading · {percent}%', { percent: group.percent });
    }
    const rt = voiceAssets()?.ortRuntime;
    if (!rt) return tr('Not installed');
    if (rt.state === 'loaded') {
      if (rt.source === 'env_override') {
        return tr('Loaded') + ' · ' + tr('Loaded from ORT_DYLIB_PATH');
      }
      return (
        tr('Loaded') +
        ' · ' +
        tr('Managed runtime') +
        (group.installedBytes > 0 ? ' · ' + formatBytes(group.installedBytes) : '')
      );
    }
    if (rt.state === 'configured') {
      if (rt.source === 'env_override') {
        return tr('Configured') + ' · ' + tr('Configured via ORT_DYLIB_PATH (not yet loaded)');
      }
      return (
        tr('Configured') +
        ' · ' +
        tr('Managed runtime') +
        (group.installedBytes > 0 ? ' · ' + formatBytes(group.installedBytes) : '')
      );
    }
    if (rt.state === 'invalid') {
      return rt.detail ? tr('Invalid') + ' · ' + rt.detail : tr('Invalid');
    }
    return (
      tr('Not installed') +
      ' · ' +
      tr('Install the platform ONNX Runtime library or set ORT_DYLIB_PATH.')
    );
  };

  const supportsModelAndHints = () => protocolSupportsModelAndHints(activeProtocol());

  const modelPlaceholder = () =>
    activeChoice()?.defaultModel ?? defaultModelPlaceholder(activeProtocol());

  const modelDescription = () =>
    activeProtocol() === 'volcengine_asr_flash'
      ? tr('Volcengine speech resource ID, such as volc.bigasr.auc_turbo.')
      : undefined;

  const languageDescription = () =>
    activeProtocol() === 'volcengine_asr_flash'
      ? tr('Optional regional language code, such as zh-CN, en-US, or ja-JP.')
      : tr('Optional language code, such as en or zh.');

  const languagePlaceholder = () => defaultLanguagePlaceholder(activeProtocol());

  const advancedSummary = () => {
    const parts: string[] = [];
    if (draft.language().trim()) parts.push(draft.language().trim());
    if (draft.prompt().trim()) parts.push(tr('Custom prompt'));
    return parts.length > 0 ? parts.join(' · ') : undefined;
  };

  const openAddConnection = () => {
    const add = props.addConnection;
    if (!add) return;
    draft.confirm.leave(add);
  };

  const openLocalModels = () => {
    const open = props.openBuiltinLocalModels;
    if (!open) return;
    draft.confirm.leave(open);
  };

  const previewProvider = (): string | null =>
    activeChoice()?.providerName ?? resolved()?.providerName ?? null;

  const polishPolicy = () => normalizeDictationPolishPolicy(policy().polish);
  const polishTarget = () => status()?.polishTarget ?? null;

  // Keep the model dropdown catalog synchronized with the authoritative
  // dictationStatus snapshot, staying completely lazy while polish is disabled.
  effect(() => {
    const currentStatus = status();
    if (!dictation.enabled() || !Boolean(polishPolicy().enabled) || !currentStatus) {
      lastModelsStatus = null;
      return;
    }
    if (currentStatus !== lastModelsStatus) {
      lastModelsStatus = currentStatus;
      loadAvailableModels();
    }
  });

  const selectedPolishModelValue = () =>
    encodePolishModelChoice(polishPolicy().connectionId, polishPolicy().modelId);
  const polishModelChoices = () => {
    const def = defaultChatModel();
    const target = polishTarget();
    const usingDefault = polishPolicy().connectionId === null;
    const currentValue = selectedPolishModelValue();
    const activeExplicitTarget =
      !usingDefault &&
      target &&
      target.connectionId === polishPolicy().connectionId &&
      target.modelId === polishPolicy().modelId
        ? target
        : null;
    const activeExplicitUnavailable = !usingDefault && activeExplicitTarget === null;

    // Derive the active target's label and availability strictly from the
    // authoritative dictationStatus.polishTarget snapshot so the dropdown and
    // data-destination callout can never diverge on stale caches.
    let defaultLabel: string | null = null;
    let defaultDetail: string | undefined;
    if (usingDefault) {
      if (target) {
        const catalogMatch =
          def?.kind === 'ready' &&
          def.choice.selection.connectionId === target.connectionId &&
          def.choice.selection.modelId === target.modelId
            ? def.choice
            : availableModels().find(
                (choice) =>
                  choice.selection.connectionId === target.connectionId &&
                  choice.selection.modelId === target.modelId,
              );
        defaultLabel = catalogMatch?.label ?? target.modelId;
        defaultDetail = target.connectionName;
      }
    } else if (def?.kind === 'ready') {
      defaultLabel = def.choice.label;
      defaultDetail = def.choice.connectionName;
    }
    const defaultTitle = defaultLabel
      ? tr('Default model ({model})', { model: defaultLabel })
      : tr('Default model');
    const items: { value: string; title: string; detail?: string }[] = [
      {
        value: POLISH_DEFAULT_MODEL_VALUE,
        title: defaultTitle,
        ...(defaultDetail ? { detail: defaultDetail } : {}),
      },
    ];
    const seen = new Set<string>([POLISH_DEFAULT_MODEL_VALUE]);
    for (const choice of availableModels()) {
      const value = encodePolishModelChoice(
        choice.selection.connectionId,
        choice.selection.modelId,
      );
      if (seen.has(value)) continue;
      // Never let a stale cached model mask an authoritative unavailable active target.
      if (activeExplicitUnavailable && value === currentValue) continue;
      seen.add(value);
      items.push({
        value,
        title: choice.label,
        detail:
          activeExplicitTarget && value === currentValue
            ? activeExplicitTarget.connectionName
            : choice.connectionName,
      });
    }
    if (currentValue !== POLISH_DEFAULT_MODEL_VALUE && !seen.has(currentValue)) {
      items.push({
        value: currentValue,
        title: polishPolicy().modelId ?? tr('Unavailable'),
        detail: activeExplicitTarget?.connectionName ?? tr('Unavailable'),
      });
    }
    return items;
  };
  const polishModelProviderForValue = (value: string): string | null => {
    const target = polishTarget();
    const usingDefault = polishPolicy().connectionId === null;
    if (value === POLISH_DEFAULT_MODEL_VALUE) {
      if (usingDefault) return target?.providerName ?? null;
      const def = defaultChatModel();
      return def?.kind === 'ready' ? (def.choice.providerId ?? null) : null;
    }
    const decoded = decodePolishModelChoice(value);
    if (!decoded.connectionId || !decoded.modelId) return null;
    const isCurrentExplicit =
      !usingDefault &&
      decoded.connectionId === polishPolicy().connectionId &&
      decoded.modelId === polishPolicy().modelId;
    if (isCurrentExplicit) {
      if (
        !target ||
        target.connectionId !== decoded.connectionId ||
        target.modelId !== decoded.modelId
      ) {
        return null;
      }
      return target.providerName;
    }
    const match = availableModels().find(
      (choice) =>
        choice.selection.connectionId === decoded.connectionId &&
        choice.selection.modelId === decoded.modelId,
    );
    return match?.providerId ?? null;
  };
  const selectedPolishProvider = () => polishModelProviderForValue(selectedPolishModelValue());
  const polishRoutingNotice = (): {
    tone: 'warning' | 'info';
    message: string;
    action?: { label: string; disabled?: boolean; onPress: () => void };
  } | null => {
    if (!isLocalMode() || !polishPolicy().enabled) return null;
    const target = polishTarget();
    const isFollowingDefault =
      polishPolicy().connectionId === null || polishPolicy().modelId === null;
    const localAction = resolveLocalDictationPolishAction({
      isLocalMode: isLocalMode(),
      polishEnabled: Boolean(polishPolicy().enabled),
      polishTarget: target,
      voiceAssetsStatus: assetsController.status(),
      isFollowingDefault,
    });
    const resolvedAction =
      localAction?.kind === 'use_installed'
        ? {
            label: tr('Use {model}', { model: localAction.displayName }),
            disabled: busy(),
            onPress: () =>
              runPolicyWrite(async () => {
                const outcome = await dictation.setPolishModel({
                  connectionId: localAction.connectionId,
                  modelId: localAction.modelId,
                });
                draft.adoptLocalDiscreteCommit(outcome);
              }),
          }
        : localAction?.kind === 'download_local' && props.openBuiltinLocalModels
          ? {
              label: tr('Download local model'),
              disabled: busy(),
              onPress: openLocalModels,
            }
          : undefined;
    if (!target) {
      return {
        tone: 'info',
        message: tr('No polish model is available yet. Raw transcripts will be kept as-is.'),
        action: resolvedAction,
      };
    }
    if (target.isBuiltinLocal) {
      const noticeKind = resolveBuiltinLocalPolishNoticeKind(localAction);
      return {
        tone: 'info',
        message:
          noticeKind === 'skipped_raw_fallback'
            ? tr('No polish model is available yet. Raw transcripts will be kept as-is.')
            : tr(
                'Audio and transcript polishing both run locally on this device. Nothing leaves your machine.',
              ),
        action: resolvedAction,
      };
    }
    if (target.isLoopback) {
      return {
        tone: 'info',
        message: tr(
          'On-device audio stays local. Transcripts and your custom dictionary are sent to local connection {connection}.',
          { connection: target.connectionName },
        ),
      };
    }
    return {
      tone: 'warning',
      message: tr(
        'Audio stays on this device, but transcripts and your custom dictionary are sent to {connection} for polishing.',
        { connection: target.connectionName },
      ),
      action: resolvedAction,
    };
  };

  return (
    <>
      <SettingsBody
        footerShown={draft.dirty()}
        footer={
          <SettingsFormFooter
            section={tr('Dictation')}
            saveLabel={tr('Save dictation settings')}
            canSave={!busy() && draft.canSave()}
            busy={busy()}
            discard={draft.reset}
            save={() => runPolicyWrite(() => draft.save())}
          />
        }
      >
        <SettingsSection>
          <SettingsAnchor id="enable-dictation">
            <SettingsSwitch
              label={tr('Enable dictation')}
              description={tr('Use the microphone in chats and Quick Tools.')}
              checked={dictation.enabled()}
              disabled={busy()}
              onPress={() => void dictation.saveLocal('enabled', String(!dictation.enabled()))}
            />
          </SettingsAnchor>
          <SettingsAnchor id="listen-when-quick-tools-opens">
            <SettingsSwitch
              label={tr('Listen when Quick Tools opens')}
              checked={dictation.listenOnOpen()}
              disabled={!dictation.enabled() || busy()}
              onPress={() =>
                void dictation.saveLocal('listenOnOpen', String(!dictation.listenOnOpen()))
              }
            />
          </SettingsAnchor>
          <SettingsAnchor id="hold-input-to-dictate">
            <SettingsSwitch
              label={tr('Hold input to dictate')}
              description={tr(
                'Press and hold in any text field to record, then release to insert.',
              )}
              checked={dictation.holdToDictate()}
              disabled={!dictation.enabled() || busy()}
              onPress={() =>
                void dictation.saveLocal('holdToDictate', String(!dictation.holdToDictate()))
              }
            />
          </SettingsAnchor>
          <DictationMicrophoneSelect />
        </SettingsSection>

        <If when={dictation.enabled()}>
          <SettingsSection title={tr('Transcription')}>
            <If when={blockedMessage() !== null}>
              <View
                style={{
                  paddingHorizontal: 12,
                  paddingTop: 10,
                  paddingBottom: 4,
                }}
              >
                <InlineCallout tone="warning" message={blockedMessage() ?? ''} />
              </View>
            </If>

            <SettingsAnchor id="dictation-mode">
              <SettingsSegmented
                label={tr('Transcription mode')}
                description={tr(
                  'Choose whether audio is transcribed by a connection or locally on this device.',
                )}
                value={isLocalMode() ? 'local_native' : 'connection'}
                disabled={busy()}
                choices={[
                  { value: 'connection', title: tr('Connection') },
                  { value: 'local_native', title: tr('On-device') },
                ]}
                change={(nextMode) => {
                  if (busy()) return;
                  if (nextMode === 'local_native' && !isLocalMode()) {
                    draft.confirm.leave(() =>
                      runPolicyWrite(async () => {
                        const outcome = await dictation.selectLocalNative(
                          DEFAULT_LOCAL_VOICE_MODEL_ID,
                        );
                        draft.adoptLocalDiscreteCommit(outcome);
                      }),
                    );
                  } else if (nextMode === 'connection' && isLocalMode()) {
                    draft.confirm.leave(() =>
                      runPolicyWrite(async () => {
                        const outcome = await dictation.selectConnectionMode();
                        draft.adoptLocalDiscreteCommit(outcome);
                      }),
                    );
                  }
                }}
              />
            </SettingsAnchor>

            <If when={isLocalMode()}>
              <SettingsAnchor id="dictation-local-model">
                <SettingsSelect
                  label={tr('Local model')}
                  description={localModelDescription()}
                  value={selectedLocalModelId()}
                  choices={localModelChoices()}
                  disabled={busy()}
                  change={(nextModelId) => {
                    if (busy() || nextModelId === selectedLocalModelId()) return;
                    draft.confirm.leave(() =>
                      runPolicyWrite(async () => {
                        const outcome = await dictation.selectLocalNative(nextModelId);
                        draft.adoptLocalDiscreteCommit(outcome);
                        await assetsController.refresh({
                          verify: false,
                          force: true,
                        });
                      }),
                    );
                  }}
                />
              </SettingsAnchor>
              <SettingsInput
                label={tr('Language')}
                description={tr('Optional language code, such as en or zh.')}
                placeholder="en"
                value={draft.language()}
                change={(value) => draft.language.set(value)}
                onSubmit={() => {
                  if (!busy() && draft.canSave()) runPolicyWrite(() => draft.save());
                }}
                disabled={busy()}
              />
            </If>

            <If when={!isLocalMode()}>
              <SettingsAnchor id="dictation-connection">
                <If
                  when={connectionChoices().length > 0}
                  else={
                    <If when={!!props.addConnection}>
                      <SettingsRow
                        label={tr('Add a connection')}
                        description={tr('Add a supported speech-to-text connection in Models.')}
                        opens
                        disabled={busy()}
                        onPress={openAddConnection}
                      />
                    </If>
                  }
                >
                  <SettingsSelect
                    label={tr('Connection')}
                    description={destinationNote()}
                    preview={
                      <If when={previewProvider() !== null}>
                        <BrandIcon id={previewProvider() ?? ''} size={16} />
                      </If>
                    }
                    choicePreview={(value) => {
                      const match = choices().find((c) => c.basis.connectionId === value);
                      return match ? <BrandIcon id={match.providerName} size={16} /> : null;
                    }}
                    value={selectedConnectionId()}
                    choices={connectionChoices()}
                    placeholder={tr('Choose a model connection')}
                    disabled={busy()}
                    change={(value) => {
                      if (busy()) return;
                      if (value === selectedConnectionId() && policy().target !== null) return;
                      draft.confirm.leave(() =>
                        runPolicyWrite(async () => {
                          await dictation.selectConnection(value);
                        }),
                      );
                    }}
                  />
                  <If when={!!props.addConnection}>
                    <SettingsRow
                      label={tr('Add a connection')}
                      opens
                      disabled={busy()}
                      onPress={openAddConnection}
                    />
                  </If>
                </If>
              </SettingsAnchor>

              <If when={hasRelevantLoopback(status())}>
                <SettingsAnchor id="dictation-allow-loopback">
                  <SettingsSwitch
                    label={tr('Allow local connections')}
                    description={tr(
                      'Send audio directly to local services on this computer without using a proxy.',
                    )}
                    checked={Boolean(policy().allowLoopback)}
                    disabled={busy()}
                    onPress={() =>
                      runPolicyWrite(async () => {
                        const outcome = await dictation.setAllowLoopback(!policy().allowLoopback);
                        draft.adoptLocalDiscreteCommit(outcome);
                      })
                    }
                  />
                </SettingsAnchor>
              </If>

              <If when={supportsModelAndHints()}>
                <SettingsAnchor id="dictation-model">
                  <SettingsInput
                    label={tr('Model')}
                    description={modelDescription()}
                    placeholder={modelPlaceholder()}
                    value={draft.model()}
                    change={(value) => draft.model.set(value)}
                    onSubmit={() => {
                      if (!busy() && draft.canSave()) runPolicyWrite(() => draft.save());
                    }}
                    disabled={busy()}
                  />
                </SettingsAnchor>
                <SettingsRow
                  label={tr('Advanced')}
                  description={advancedSummary()}
                  opens={!advancedOpen()}
                  onPress={() => advancedOpen.set(!advancedOpen())}
                />
                <If when={advancedOpen()}>
                  <SettingsInput
                    label={tr('Language')}
                    description={languageDescription()}
                    placeholder={languagePlaceholder()}
                    value={draft.language()}
                    change={(value) => draft.language.set(value)}
                    onSubmit={() => {
                      if (!busy() && draft.canSave()) runPolicyWrite(() => draft.save());
                    }}
                    disabled={busy()}
                  />
                  <SettingsInput
                    label={tr('Prompt')}
                    description={tr(
                      'Optional names or terms sent to the speech-to-text engine before transcription.',
                    )}
                    placeholder={tr('Names, acronyms, or domain terms')}
                    value={draft.prompt()}
                    change={(value) => draft.prompt.set(value)}
                    onSubmit={() => {
                      if (!busy() && draft.canSave()) runPolicyWrite(() => draft.save());
                    }}
                    disabled={busy()}
                  />
                </If>
              </If>
            </If>
          </SettingsSection>

          <SettingsAnchor id="dictation-polish">
            <SettingsSection title={tr('Post-processing')}>
              <SettingsSwitch
                label={tr('Polish transcripts')}
                description={tr(
                  'Remove fillers, resolve self-corrections, refine terms, and add punctuation. Falls back to raw text if unavailable.',
                )}
                checked={Boolean(polishPolicy().enabled)}
                disabled={busy()}
                onPress={() =>
                  runPolicyWrite(async () => {
                    const outcome = await dictation.setPolishEnabled(!polishPolicy().enabled);
                    draft.adoptLocalDiscreteCommit(outcome);
                  })
                }
              />
              <If when={Boolean(polishPolicy().enabled)}>
                <SettingsAnchor id="dictation-polish-model">
                  <SettingsSelect
                    label={tr('Polish model')}
                    preview={
                      <If when={selectedPolishProvider() !== null}>
                        <BrandIcon id={selectedPolishProvider() ?? ''} size={16} />
                      </If>
                    }
                    choicePreview={(value) => {
                      const providerId = polishModelProviderForValue(value);
                      return providerId ? <BrandIcon id={providerId} size={16} /> : null;
                    }}
                    value={selectedPolishModelValue()}
                    choices={polishModelChoices()}
                    disabled={busy()}
                    onOpen={refreshPolishCatalog}
                    change={(value) => {
                      if (busy() || value === selectedPolishModelValue()) return;
                      const decoded = decodePolishModelChoice(value);
                      const nextSelection =
                        decoded.connectionId && decoded.modelId
                          ? {
                              connectionId: decoded.connectionId,
                              modelId: decoded.modelId,
                            }
                          : null;
                      runPolicyWrite(async () => {
                        const outcome = await dictation.setPolishModel(nextSelection);
                        draft.adoptLocalDiscreteCommit(outcome);
                      });
                    }}
                  />
                </SettingsAnchor>
                <If when={polishRoutingNotice() !== null}>
                  <View
                    style={{
                      paddingHorizontal: 14,
                      paddingTop: 8,
                      paddingBottom: 10,
                    }}
                  >
                    <InlineCallout
                      tone={polishRoutingNotice()?.tone ?? 'info'}
                      message={polishRoutingNotice()?.message ?? ''}
                      action={polishRoutingNotice()?.action}
                    />
                  </View>
                </If>
                <SettingsAnchor id="dictation-polish-dictionary">
                  <SettingsRow
                    label={tr('Custom dictionary')}
                    description={tr(
                      'Preferred spellings applied after transcription (one term per line, up to {max} terms, {maxChars} characters each).',
                      {
                        max: MAX_DICTATION_POLISH_DICTIONARY_TERMS,
                        maxChars: MAX_DICTATION_POLISH_TERM_CHARS,
                      },
                    )}
                    trailing={
                      <Text
                        style={{
                          fontSize: theme().typography.fontSizes.caption,
                          color: draft.dictionaryError()
                            ? resolveSurfaceStatusForeground(theme(), 'group', 'danger')
                            : theme().surfaces.group.foregrounds.muted,
                          fontVariant: ['tabular-nums'],
                          alignSelf: 'flex-start',
                        }}
                      >
                        {draft.dictionaryTerms().length +
                          ' / ' +
                          MAX_DICTATION_POLISH_DICTIONARY_TERMS}
                      </Text>
                    }
                    below={
                      <SettingsTextArea
                        flush
                        label={tr('Custom dictionary')}
                        placeholder={'Maka\nQwen3-ASR\nAppKit\nTypeScript'}
                        value={draft.dictionaryText()}
                        change={(value) => draft.dictionaryText.set(value)}
                        lines={4}
                        disabled={busy()}
                        error={draft.dictionaryError() ?? undefined}
                      />
                    }
                  />
                </SettingsAnchor>
              </If>
            </SettingsSection>
          </SettingsAnchor>

          <If when={isLocalMode()}>
            <SettingsAnchor id="dictation-local-assets">
              <SettingsSection
                title={tr('Local voice assets')}
                description={tr(
                  'On-device speech models and the ONNX Runtime library are downloaded on demand and stored locally.',
                )}
              >
                <If when={!!assetsController.displayError()}>
                  <View
                    style={{
                      paddingHorizontal: 12,
                      paddingTop: 10,
                      paddingBottom: 4,
                    }}
                  >
                    <InlineCallout tone="warning" message={assetsController.displayError()} />
                  </View>
                </If>

                <SettingsRow
                  label={tr('Whisper Base (INT8)')}
                  tabularNums
                  description={joinMeta(
                    whisperGroup().state === 'not_installed'
                      ? tr('Multilingual on-device recognition (~153 MB).')
                      : tr('Multilingual on-device recognition'),
                    formatAssetStatus(whisperGroup()),
                  )}
                  trailing={
                    <If
                      when={
                        whisperGroup().state === 'downloading' ||
                        assetsController.installingId() === DEFAULT_LOCAL_VOICE_MODEL_ID
                      }
                      else={
                        <If
                          when={whisperGroup().state === 'installed'}
                          else={
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 8,
                              }}
                            >
                              <If
                                when={
                                  whisperGroup().state === 'partial' ||
                                  whisperGroup().installedBytes > 0
                                }
                              >
                                <SettingsButton
                                  label={tr('Remove')}
                                  tone="danger"
                                  disabled={busy()}
                                  loading={
                                    assetsController.removingId() === DEFAULT_LOCAL_VOICE_MODEL_ID
                                  }
                                  onPress={() =>
                                    void assetsController.remove(DEFAULT_LOCAL_VOICE_MODEL_ID)
                                  }
                                />
                              </If>
                              <SettingsButton
                                label={
                                  whisperGroup().state === 'corrupted'
                                    ? tr('Reinstall')
                                    : tr('Install')
                                }
                                tone={
                                  selectedLocalModelId() === DEFAULT_LOCAL_VOICE_MODEL_ID
                                    ? 'primary'
                                    : undefined
                                }
                                disabled={busy()}
                                onPress={() =>
                                  void assetsController.install(DEFAULT_LOCAL_VOICE_MODEL_ID)
                                }
                              />
                            </View>
                          }
                        >
                          <SettingsButton
                            label={tr('Remove')}
                            tone="danger"
                            disabled={busy()}
                            loading={assetsController.removingId() === DEFAULT_LOCAL_VOICE_MODEL_ID}
                            onPress={() =>
                              void assetsController.remove(DEFAULT_LOCAL_VOICE_MODEL_ID)
                            }
                          />
                        </If>
                      }
                    >
                      <SettingsButton
                        label={tr('Cancel')}
                        disabled={!assetsController.canCancel(DEFAULT_LOCAL_VOICE_MODEL_ID)}
                        loading={assetsController.cancellingId() === DEFAULT_LOCAL_VOICE_MODEL_ID}
                        onPress={() => void assetsController.cancel(DEFAULT_LOCAL_VOICE_MODEL_ID)}
                      />
                    </If>
                  }
                />

                <SettingsRow
                  label={tr('Whisper Small (INT8)')}
                  tabularNums
                  description={joinMeta(
                    whisperSmallGroup().state === 'not_installed'
                      ? tr('Balanced high-quality multilingual on-device recognition (~358 MB).')
                      : tr('Balanced high-quality multilingual on-device recognition'),
                    formatAssetStatus(whisperSmallGroup()),
                  )}
                  trailing={
                    <If
                      when={
                        whisperSmallGroup().state === 'downloading' ||
                        assetsController.installingId() === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
                      }
                      else={
                        <If
                          when={whisperSmallGroup().state === 'installed'}
                          else={
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 8,
                              }}
                            >
                              <If
                                when={
                                  whisperSmallGroup().state === 'partial' ||
                                  whisperSmallGroup().installedBytes > 0
                                }
                              >
                                <SettingsButton
                                  label={tr('Remove')}
                                  tone="danger"
                                  disabled={busy()}
                                  loading={
                                    assetsController.removingId() ===
                                    WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
                                  }
                                  onPress={() =>
                                    void assetsController.remove(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID)
                                  }
                                />
                              </If>
                              <SettingsButton
                                label={
                                  whisperSmallGroup().state === 'corrupted'
                                    ? tr('Reinstall')
                                    : tr('Install')
                                }
                                tone={
                                  selectedLocalModelId() === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
                                    ? 'primary'
                                    : undefined
                                }
                                disabled={busy()}
                                onPress={() =>
                                  void assetsController.install(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID)
                                }
                              />
                            </View>
                          }
                        >
                          <SettingsButton
                            label={tr('Remove')}
                            tone="danger"
                            disabled={busy()}
                            loading={
                              assetsController.removingId() === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
                            }
                            onPress={() =>
                              void assetsController.remove(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID)
                            }
                          />
                        </If>
                      }
                    >
                      <SettingsButton
                        label={tr('Cancel')}
                        disabled={!assetsController.canCancel(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID)}
                        loading={
                          assetsController.cancellingId() === WHISPER_SMALL_LOCAL_VOICE_MODEL_ID
                        }
                        onPress={() =>
                          void assetsController.cancel(WHISPER_SMALL_LOCAL_VOICE_MODEL_ID)
                        }
                      />
                    </If>
                  }
                />

                <If when={qwen3Supported()}>
                  <SettingsRow
                    label={tr('Qwen3-ASR 0.6B (Q8_0)')}
                    tabularNums
                    description={joinMeta(
                      tr(
                        qwen3AssetDescriptionKey(
                          qwen3Acceleration(),
                          qwen3Group().state === 'not_installed',
                        ),
                      ),
                      formatAssetStatus(qwen3Group()),
                    )}
                    trailing={
                      <If
                        when={
                          qwen3Group().state === 'downloading' ||
                          assetsController.installingId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
                        }
                        else={
                          <If
                            when={qwen3Group().state === 'installed'}
                            else={
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 8,
                                }}
                              >
                                <If
                                  when={
                                    qwen3Group().state === 'partial' ||
                                    qwen3Group().installedBytes > 0
                                  }
                                >
                                  <SettingsButton
                                    label={tr('Remove')}
                                    tone="danger"
                                    disabled={busy()}
                                    loading={
                                      assetsController.removingId() ===
                                      QWEN3_ASR_LOCAL_VOICE_MODEL_ID
                                    }
                                    onPress={() =>
                                      void assetsController.remove(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)
                                    }
                                  />
                                </If>
                                <SettingsButton
                                  label={
                                    qwen3Group().state === 'corrupted'
                                      ? tr('Reinstall')
                                      : tr('Install')
                                  }
                                  tone={
                                    selectedLocalModelId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
                                      ? 'primary'
                                      : undefined
                                  }
                                  disabled={busy()}
                                  onPress={() =>
                                    void assetsController.install(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)
                                  }
                                />
                              </View>
                            }
                          >
                            <SettingsButton
                              label={tr('Remove')}
                              tone="danger"
                              disabled={busy()}
                              loading={
                                assetsController.removingId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
                              }
                              onPress={() =>
                                void assetsController.remove(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)
                              }
                            />
                          </If>
                        }
                      >
                        <SettingsButton
                          label={tr('Cancel')}
                          disabled={!assetsController.canCancel(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)}
                          loading={
                            assetsController.cancellingId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
                          }
                          onPress={() =>
                            void assetsController.cancel(QWEN3_ASR_LOCAL_VOICE_MODEL_ID)
                          }
                        />
                      </If>
                    }
                  />
                </If>

                <If when={qwen3_1_7bSupported()}>
                  <SettingsRow
                    label={tr('Qwen3-ASR 1.7B (Q8_0)')}
                    tabularNums
                    description={joinMeta(
                      tr(
                        qwen3_1_7bAssetDescriptionKey(
                          qwen3Acceleration(),
                          qwen3_1_7bGroup().state === 'not_installed',
                        ),
                      ),
                      formatAssetStatus(qwen3_1_7bGroup()),
                    )}
                    trailing={
                      <If
                        when={
                          qwen3_1_7bGroup().state === 'downloading' ||
                          assetsController.installingId() === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
                        }
                        else={
                          <If
                            when={qwen3_1_7bGroup().state === 'installed'}
                            else={
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 8,
                                }}
                              >
                                <If
                                  when={
                                    qwen3_1_7bGroup().state === 'partial' ||
                                    qwen3_1_7bGroup().installedBytes > 0
                                  }
                                >
                                  <SettingsButton
                                    label={tr('Remove')}
                                    tone="danger"
                                    disabled={busy()}
                                    loading={
                                      assetsController.removingId() ===
                                      QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
                                    }
                                    onPress={() =>
                                      void assetsController.remove(
                                        QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID,
                                      )
                                    }
                                  />
                                </If>
                                <SettingsButton
                                  label={
                                    qwen3_1_7bGroup().state === 'corrupted'
                                      ? tr('Reinstall')
                                      : tr('Install')
                                  }
                                  tone={
                                    selectedLocalModelId() === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
                                      ? 'primary'
                                      : undefined
                                  }
                                  disabled={busy()}
                                  onPress={() =>
                                    void assetsController.install(
                                      QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID,
                                    )
                                  }
                                />
                              </View>
                            }
                          >
                            <SettingsButton
                              label={tr('Remove')}
                              tone="danger"
                              disabled={busy()}
                              loading={
                                assetsController.removingId() ===
                                QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
                              }
                              onPress={() =>
                                void assetsController.remove(QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID)
                              }
                            />
                          </If>
                        }
                      >
                        <SettingsButton
                          label={tr('Cancel')}
                          disabled={
                            !assetsController.canCancel(QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID)
                          }
                          loading={
                            assetsController.cancellingId() === QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID
                          }
                          onPress={() =>
                            void assetsController.cancel(QWEN3_ASR_1_7B_LOCAL_VOICE_MODEL_ID)
                          }
                        />
                      </If>
                    }
                  />
                </If>

                <If when={showOrtRuntimeRow()}>
                  <SettingsRow
                    label={tr('ONNX Runtime')}
                    tabularNums
                    description={ortRuntimeDescription()}
                    trailing={
                      <If
                        when={
                          ortGroup().state === 'downloading' ||
                          assetsController.installingId() === ONNX_RUNTIME_ASSET_ID
                        }
                        else={
                          <If
                            when={ortGroup().state === 'installed'}
                            else={
                              <If
                                when={
                                  Boolean(voiceAssets()?.ortRuntime.managedAssetId) &&
                                  !(
                                    voiceAssets()?.ortRuntime.source === 'env_override' &&
                                    voiceAssets()?.ortRuntime.ready
                                  )
                                }
                              >
                                <View
                                  style={{
                                    flexDirection: 'row',
                                    alignItems: 'center',
                                    gap: 8,
                                  }}
                                >
                                  <If when={ortGroup().installedBytes > 0}>
                                    <SettingsButton
                                      label={tr('Remove')}
                                      tone="danger"
                                      disabled={busy()}
                                      loading={
                                        assetsController.removingId() === ONNX_RUNTIME_ASSET_ID
                                      }
                                      onPress={() =>
                                        void assetsController.remove(ONNX_RUNTIME_ASSET_ID)
                                      }
                                    />
                                  </If>
                                  <SettingsButton
                                    label={
                                      ortGroup().state === 'corrupted'
                                        ? tr('Reinstall')
                                        : tr('Install')
                                    }
                                    disabled={busy()}
                                    onPress={() =>
                                      void assetsController.install(ONNX_RUNTIME_ASSET_ID)
                                    }
                                  />
                                </View>
                              </If>
                            }
                          >
                            <SettingsButton
                              label={tr('Remove')}
                              tone="danger"
                              disabled={busy()}
                              loading={assetsController.removingId() === ONNX_RUNTIME_ASSET_ID}
                              onPress={() => void assetsController.remove(ONNX_RUNTIME_ASSET_ID)}
                            />
                          </If>
                        }
                      >
                        <SettingsButton
                          label={tr('Cancel')}
                          disabled={!assetsController.canCancel(ONNX_RUNTIME_ASSET_ID)}
                          loading={assetsController.cancellingId() === ONNX_RUNTIME_ASSET_ID}
                          onPress={() => void assetsController.cancel(ONNX_RUNTIME_ASSET_ID)}
                        />
                      </If>
                    }
                  />
                </If>

                <SettingsRow
                  label={tr('Disk usage')}
                  tabularNums
                  description={joinMeta(
                    tr('Local voice storage used on this device.'),
                    formatBytes(voiceAssets()?.totalDiskBytes ?? 0),
                  )}
                  trailing={
                    <SettingsButton
                      label={tr('Refresh')}
                      disabled={assetsController.loading() || busy()}
                      loading={assetsController.loading()}
                      onPress={() => {
                        assetsController.clearMutationError();
                        void assetsController.refresh({
                          verify: true,
                          force: true,
                        });
                      }}
                    />
                  }
                />
              </SettingsSection>
            </SettingsAnchor>
          </If>
        </If>

        <If when={!!dictation.error()}>
          <SettingsProblem
            message={dictation.error()}
            retry={
              dictation.errorKind() === 'load'
                ? () => void dictation.refresh().catch(() => {})
                : undefined
            }
          />
        </If>
      </SettingsBody>

      <If when={draft.confirm.asking()}>
        <SettingsDiscard
          name={tr('Dictation')}
          onKeep={draft.confirm.keep}
          onDiscard={draft.confirm.discard}
        />
      </If>
    </>
  );
}
