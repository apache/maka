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
import { cleanup, effect, signal, untracked, View, type JSX } from 'nsh';
import { BrandIcon } from './BrandIcon';
import { DictationMicrophoneSelect } from './DictationMicrophoneSelect';
import {
  dictationPreferences as dictation,
  type DiscreteCommitOutcome,
} from './dictationPreferences';
import {
  blockedReasonMessageKey,
  createVoiceAssetsController,
  DEFAULT_LOCAL_VOICE_MODEL_ID,
  defaultLanguagePlaceholder,
  hasQwen3AsrAssets,
  QWEN3_ASR_BUNDLE_IDS,
  QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
  selectedLocalVoiceModelId,
  defaultModelPlaceholder,
  hasRelevantLoopback,
  isLocalNativeTarget,
  isLoopbackDestination,
  isTextDraftDirty,
  nextBaselineAfterLocalDiscreteCommit,
  ONNX_RUNTIME_ASSET_ID,
  proprietaryProtocolLabelKey,
  protocolSupportsModelAndHints,
  resolveExpectedTextRevision,
  savedTextDraft,
  summarizeVoiceAssetGroup,
  type DictationChoice,
  type SummarizedAssetGroup,
  type VoiceAssetActionResult,
  type VoiceAssetsController,
} from './dictationSettingsCore';
import { createHost, uiHost } from './host';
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
} from './SettingsPage';

const WHISPER_BUNDLE_IDS = [
  'whisper-base-int8-encoder',
  'whisper-base-int8-decoder',
  'whisper-base-int8-tokens',
] as const;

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
  const syncedRevision = signal<number | null>(null);
  const syncedSignature = signal('');
  const baselineRevision = signal<number | null>(null);

  const saved = () => savedTextDraft(dictation.status());

  const reset = () => {
    const next = saved();
    model.set(next.model);
    language.set(next.language);
    prompt.set(next.prompt);
    const currentStatus = dictation.status();
    baselineRevision.set(currentStatus?.revision ?? null);
    syncedRevision.set(currentStatus?.revision ?? null);
    syncedSignature.set(JSON.stringify(next));
  };

  const dirty = () =>
    isTextDraftDirty({ model: model(), language: language(), prompt: prompt() }, saved());

  const confirm = createSettingsDiscard(dirty, reset);

  const syncFromServer = () => {
    const currentStatus = dictation.status();
    if (!currentStatus) return;
    const next = savedTextDraft(currentStatus);
    const signature = JSON.stringify(next);
    const prevSig = untracked(syncedSignature);
    const prevRev = untracked(syncedRevision);
    if (prevRev === null) {
      model.set(next.model);
      language.set(next.language);
      prompt.set(next.prompt);
      baselineRevision.set(currentStatus.revision);
      syncedRevision.set(currentStatus.revision);
      syncedSignature.set(signature);
      return;
    }
    if (signature !== prevSig) {
      const wasDirty = isTextDraftDirty(
        { model: untracked(model), language: untracked(language), prompt: untracked(prompt) },
        JSON.parse(prevSig) as { model: string; language: string; prompt: string },
      );
      syncedRevision.set(currentStatus.revision);
      syncedSignature.set(signature);
      if (!wasDirty) {
        model.set(next.model);
        language.set(next.language);
        prompt.set(next.prompt);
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

  const canSave = () => !dictation.busy() && dirty();

  const adoptLocalDiscreteCommit = (outcome: DiscreteCommitOutcome | null) => {
    if (!outcome) return;
    const nextBaseline = nextBaselineAfterLocalDiscreteCommit({
      baselineRevision: untracked(baselineRevision),
      previousRevision: outcome.previousRevision,
      committedRevision: outcome.committedRevision,
      hadConflict: outcome.hadConflict,
      previousTextSignature: untracked(syncedSignature),
      committedTextSignature: JSON.stringify(savedTextDraft(outcome.status)),
    });
    baselineRevision.set(nextBaseline);
  };

  const save = async () => {
    if (!canSave()) return;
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

function getSharedVoiceAssetsController(): VoiceAssetsController {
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
  managedLifecycle?: boolean;
}): JSX.Element {
  const draft = props.draft ?? createDictationDraft();
  const operations = props.operations ?? createSettingsOperations(createHost(uiHost));
  const advancedOpen = signal(false);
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
    stopPolling();
    detachAssets();
  });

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

  const localModelChoices = () => {
    const list = [
      {
        value: DEFAULT_LOCAL_VOICE_MODEL_ID,
        title: tr('Whisper Base (CPU · Fast)'),
      },
    ];
    if (qwen3Supported() || selectedLocalModelId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID) {
      list.push({
        value: QWEN3_ASR_LOCAL_VOICE_MODEL_ID,
        title: tr('Qwen3-ASR 0.6B (Apple Silicon GPU · High quality)'),
      });
    }
    return list;
  };

  const localModelDescription = () =>
    selectedLocalModelId() === QWEN3_ASR_LOCAL_VOICE_MODEL_ID
      ? tr('High-quality offline recognition accelerated by Apple Silicon Metal GPU.')
      : tr('Fast cross-platform CPU offline recognition via ONNX Runtime.');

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
      (WHISPER_BUNDLE_IDS as readonly string[]).includes(item.id),
    );
    return summarizeVoiceAssetGroup(items);
  };

  const qwen3Group = (): SummarizedAssetGroup => {
    const items = (voiceAssets()?.assets ?? []).filter((item) =>
      (QWEN3_ASR_BUNDLE_IDS as readonly string[]).includes(item.id),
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
    if (selectedLocalModelId() === DEFAULT_LOCAL_VOICE_MODEL_ID) return true;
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
          : tr('Installed · {size}', { size: formatBytes(group.installedBytes) });
      case 'partial':
        return tr('Partially installed · {size}', { size: formatBytes(group.installedBytes) });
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

  const previewProvider = (): string | null =>
    activeChoice()?.providerName ?? resolved()?.providerName ?? null;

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
              <View style={{ paddingHorizontal: 12, paddingTop: 10, paddingBottom: 4 }}>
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
                        await assetsController.refresh({ verify: false, force: true });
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
                    description={tr('Optional names or terms to guide recognition.')}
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

          <If when={isLocalMode()}>
            <SettingsAnchor id="dictation-local-assets">
              <SettingsSection
                title={tr('Local voice assets')}
                description={tr(
                  'On-device speech models and the ONNX Runtime library are downloaded on demand and stored locally.',
                )}
              >
                <If when={!!assetsController.displayError()}>
                  <View style={{ paddingHorizontal: 12, paddingTop: 10, paddingBottom: 4 }}>
                    <InlineCallout tone="warning" message={assetsController.displayError()} />
                  </View>
                </If>

                <SettingsRow
                  label={tr('Whisper Base (INT8 · MIT)')}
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

                <If when={qwen3Supported()}>
                  <SettingsRow
                    label={tr('Qwen3-ASR 0.6B (Q8_0 · Apache-2.0)')}
                    description={joinMeta(
                      qwen3Group().state === 'not_installed'
                        ? tr('Apple Silicon Metal GPU (~1.75 GB download, ~950 MB on disk)')
                        : tr('Apple Silicon Metal GPU high-quality recognition'),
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

                <If when={showOrtRuntimeRow()}>
                  <SettingsRow
                    label={tr('ONNX Runtime')}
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
                        void assetsController.refresh({ verify: true, force: true });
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
