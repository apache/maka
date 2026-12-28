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

import { effect, signal, untracked, View, type JSX } from 'nsh';
import { BrandIcon } from './BrandIcon';
import { DictationMicrophoneSelect } from './DictationMicrophoneSelect';
import {
  dictationPreferences as dictation,
  type DiscreteCommitOutcome,
} from './dictationPreferences';
import {
  blockedReasonMessageKey,
  defaultLanguagePlaceholder,
  defaultModelPlaceholder,
  hasRelevantLoopback,
  isLoopbackDestination,
  isTextDraftDirty,
  nextBaselineAfterLocalDiscreteCommit,
  proprietaryProtocolLabelKey,
  protocolSupportsModelAndHints,
  resolveExpectedTextRevision,
  savedTextDraft,
  type DictationChoice,
} from './dictationSettingsCore';
import { InlineCallout } from './Feedback';
import { tr } from './locale';
import { SettingsAnchor } from './SettingsAnchor';
import { createSettingsDiscard } from './settingsDiscard';
import {
  SettingsBody,
  SettingsDiscard,
  SettingsFormFooter,
  SettingsInput,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';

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
    const protocol =
      currentStatus?.policy.target?.protocol ?? currentStatus?.resolved?.protocol ?? null;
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

export function DictationSettings(props: {
  draft?: DictationDraft;
  addConnection?: () => void;
  managedLifecycle?: boolean;
}): JSX.Element {
  const draft = props.draft ?? createDictationDraft();
  const advancedOpen = signal(false);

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
  const busy = () => dictation.busy();

  const activeChoice = (): DictationChoice | null => {
    const targetId = policy().target?.connectionId ?? resolved()?.connectionId ?? null;
    if (!targetId) return null;
    return choices().find((choice) => choice.basis.connectionId === targetId) ?? null;
  };

  const selectedConnectionId = () =>
    policy().target?.connectionId ?? resolved()?.connectionId ?? '';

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
    return protoKey ? `${base} · ${tr(protoKey)}` : base;
  };

  const blockedMessage = (): string | null => {
    const current = resolved();
    if (!current || current.ready) return null;
    const key = blockedReasonMessageKey(current.blockedReason);
    return key ? tr(key) : null;
  };

  const activeProtocol = () =>
    policy().target?.protocol ?? resolved()?.protocol ?? activeChoice()?.defaultProtocol ?? null;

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
            canSave={draft.canSave()}
            busy={busy()}
            discard={draft.reset}
            save={() => void draft.save()}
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
                    if (value === selectedConnectionId() && policy().target !== null) return;
                    draft.confirm.leave(() => void dictation.selectConnection(value));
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
                    void dictation
                      .setAllowLoopback(!policy().allowLoopback)
                      .then((outcome) => draft.adoptLocalDiscreteCommit(outcome))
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
                    if (draft.canSave()) void draft.save();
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
                    if (draft.canSave()) void draft.save();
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
                    if (draft.canSave()) void draft.save();
                  }}
                  disabled={busy()}
                />
              </If>
            </If>
          </SettingsSection>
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
