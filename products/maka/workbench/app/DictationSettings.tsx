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

import { effect, signal, Text, untracked, View } from 'nsh';
import type { DictationProtocol } from '../../../../packages/plugin-sdk/src/index.js';
import { BrandIcon } from './BrandIcon';
import { DictationMicrophoneSelect } from './DictationMicrophoneSelect';
import { dictationPreferences as dictation } from './dictationPreferences';
import { LEGACY_DICTATION_CONNECTION_ID, normalizeOptionalHint } from './dictationSettingsCore';
import { InlineCallout } from './Feedback';
import { Icon } from './Icon';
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
  SettingsSelect,
  SettingsSwitch,
} from './SettingsPage';
import { bodyTextStyle, C, captionTextStyle, radius } from './ui';

function protocolLabel(protocol: DictationProtocol): string {
  return protocol === 'deepseek_tools_asr'
    ? tr('DeepSeek ASR')
    : tr('OpenAI Audio Transcriptions (/v1/audio/transcriptions)');
}

function DestinationBadge(props: {
  destination: 'host_loopback' | 'remote_endpoint' | 'system_managed' | 'device_only';
  host: string | null;
}) {
  const isLoopback = () => props.destination === 'host_loopback';
  const label = () => {
    if (isLoopback()) {
      return props.host ? tr('Host loopback · {host}', { host: props.host }) : tr('Host loopback');
    }
    return props.host
      ? tr('Remote endpoint · {host}', { host: props.host })
      : tr('Remote endpoint');
  };
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        backgroundColor: C.cardRaised,
        borderRadius: radius(6),
        paddingHorizontal: 8,
        paddingVertical: 3,
      }}
    >
      <Icon
        name={isLoopback() ? 'cpu' : 'globe'}
        size={13}
        color={isLoopback() ? C.accentText : C.secondary}
      />
      <Text style={{ ...captionTextStyle, color: isLoopback() ? C.text : C.secondary }}>
        {label()}
      </Text>
    </View>
  );
}

export function createDictationDraft() {
  const modelDraft = signal('');
  const languageDraft = signal('');
  const promptDraft = signal('');
  const syncedKey = signal('');

  const activeChoice = () => {
    const active = dictation.selection();
    return active.kind === 'choice' ? active : null;
  };
  const isOpenAiAudio = () =>
    dictation.enabled() && activeChoice()?.protocol === 'openai_audio_transcriptions';

  const savedModel = () => (isOpenAiAudio() ? (activeChoice()?.model ?? '') : '');
  const savedLanguage = () => dictation.policy().language ?? '';
  const savedPrompt = () => dictation.policy().prompt ?? '';

  effect(() => {
    const active = dictation.selection();
    const policy = dictation.policy();
    const nextModel =
      active.kind === 'choice' && active.protocol === 'openai_audio_transcriptions'
        ? (active.model ?? '')
        : '';
    const nextLanguage = policy.language ?? '';
    const nextPrompt = policy.prompt ?? '';
    const signature = JSON.stringify([
      active.kind === 'choice' ? active.choice.basis.connectionId : active.kind,
      active.kind === 'choice' ? active.protocol : null,
      nextModel,
      nextLanguage,
      nextPrompt,
    ]);
    if (signature !== untracked(syncedKey)) {
      syncedKey.set(signature);
      modelDraft.set(nextModel);
      languageDraft.set(nextLanguage);
      promptDraft.set(nextPrompt);
    }
  });

  const modelDirty = () =>
    isOpenAiAudio() &&
    (normalizeOptionalHint(modelDraft()) ?? '') !== (normalizeOptionalHint(savedModel()) ?? '');
  const advancedDirty = () =>
    isOpenAiAudio() &&
    ((normalizeOptionalHint(languageDraft()) ?? '') !==
      (normalizeOptionalHint(savedLanguage()) ?? '') ||
      (normalizeOptionalHint(promptDraft()) ?? '') !==
        (normalizeOptionalHint(savedPrompt()) ?? ''));
  const dirty = () => modelDirty() || advancedDirty();

  const reset = () => {
    modelDraft.set(savedModel());
    languageDraft.set(savedLanguage());
    promptDraft.set(savedPrompt());
  };

  const save = () => {
    void dictation.saveParameters({
      model: modelDraft(),
      language: languageDraft(),
      prompt: promptDraft(),
    });
  };

  const discarding = createSettingsDiscard(dirty, reset);

  return {
    modelDraft,
    languageDraft,
    promptDraft,
    dirty,
    reset,
    save,
    discarding,
  };
}

export type DictationDraftController = ReturnType<typeof createDictationDraft>;

export function DictationSettings(props: {
  addConnection?: () => void;
  draft?: DictationDraftController;
}) {
  void dictation
    .initialize()
    .then(() => dictation.refresh().catch((e) => dictation.error.set(String(e))));

  const draft = props.draft ?? createDictationDraft();
  const advancedOpen = signal(false);

  const activeSelection = () => dictation.selection();
  const activeChoice = () => {
    const active = activeSelection();
    return active.kind === 'choice' ? active : null;
  };
  const activeProtocol = () => activeChoice()?.protocol ?? null;
  const activeProtocolText = () => {
    const proto = activeProtocol();
    return proto ? protocolLabel(proto) : '';
  };
  const isOpenAiAudio = () => activeProtocol() === 'openai_audio_transcriptions';

  const connectionChoices = () => [
    ...dictation.choices().map((choice) => ({
      value: choice.basis.connectionId,
      title: choice.endpointHost ? `${choice.name} · ${choice.endpointHost}` : choice.name,
    })),
    ...(dictation.legacy()
      ? [{ value: LEGACY_DICTATION_CONNECTION_ID, title: tr('Saved dictation key') }]
      : []),
  ];

  const choiceById = (id: string) =>
    dictation.choices().find((item) => item.basis.connectionId === id);

  const selectedValue = () => {
    const active = activeSelection();
    if (active.kind === 'choice') return active.choice.basis.connectionId;
    if (active.kind === 'legacy') return LEGACY_DICTATION_CONNECTION_ID;
    return '';
  };

  const blockedMessage = () => {
    const active = activeChoice();
    if (!active?.blockedReason) return null;
    if (active.blockedReason === 'loopback_not_authorized') {
      return tr(
        'This connection points to a local loopback endpoint. Enable "Allow local loopback endpoints" below to authorize it.',
      );
    }
    if (active.blockedReason === 'missing_credential') {
      return tr('Configure an API key for this connection in Models settings before dictating.');
    }
    if (active.blockedReason === 'missing_model') {
      return tr('Enter a transcription model name below before dictating.');
    }
    return tr('The selected connection cannot be used with this protocol.');
  };

  return (
    <>
      <SettingsBody
        footer={
          <SettingsFormFooter
            saveLabel={tr('Save transcription settings')}
            canSave={!dictation.busy() && draft.dirty()}
            busy={dictation.busy()}
            save={draft.save}
            discard={draft.reset}
            section={tr('Dictation')}
          />
        }
        footerShown={draft.dirty()}
      >
        <SettingsSection>
          <SettingsAnchor id="enable-dictation">
            <SettingsSwitch
              label={tr('Enable dictation')}
              description={tr('Use the microphone in chats and Quick Tools.')}
              checked={dictation.enabled()}
              disabled={dictation.busy()}
              onPress={() => void dictation.save('enabled', String(!dictation.enabled()))}
            />
          </SettingsAnchor>
          <DictationMicrophoneSelect />
          <If when={dictation.enabled()}>
            <SettingsAnchor id="listen-when-quick-tools-opens">
              <SettingsSwitch
                label={tr('Listen when Quick Tools opens')}
                checked={dictation.listenOnOpen()}
                disabled={dictation.busy()}
                onPress={() =>
                  void dictation.save('listenOnOpen', String(!dictation.listenOnOpen()))
                }
              />
            </SettingsAnchor>
          </If>
        </SettingsSection>

        <If when={dictation.enabled()}>
          <SettingsSection
            title={tr('Transcription service')}
            trailing={
              <If when={Boolean(props.addConnection) && dictation.choices().length > 0}>
                <SettingsButton
                  label={tr('Add connection')}
                  tone="quiet"
                  disabled={dictation.busy()}
                  onPress={() => props.addConnection?.()}
                />
              </If>
            }
            note={
              activeChoice()?.audioDestination === 'host_loopback'
                ? tr(
                    'Audio stays on the Settings Host loopback interface and bypasses HTTP proxies.',
                  )
                : tr(
                    'Audio is transcribed through the selected trusted connection and its saved credentials.',
                  )
            }
          >
            <If
              when={dictation.choices().length > 0 || dictation.legacy()}
              else={
                <If
                  when={Boolean(props.addConnection)}
                  else={
                    <SettingsRow
                      label={tr('No compatible transcription connections')}
                      description={tr(
                        'Add a DeepSeek, OpenAI, Groq, SiliconFlow, or OpenAI-compatible connection in Models settings.',
                      )}
                    />
                  }
                >
                  <SettingsRow
                    label={tr('Add a transcription connection')}
                    description={tr(
                      'Configure DeepSeek, OpenAI, Groq, SiliconFlow, or a local compatible server.',
                    )}
                    opens
                    onPress={() => props.addConnection?.()}
                  />
                </If>
              }
            >
              <SettingsAnchor id="transcription-connection">
                <SettingsSelect
                  label={tr('Model connection')}
                  preview={
                    <If when={Boolean(activeChoice())}>
                      <BrandIcon id={activeChoice()?.choice.providerName ?? ''} size={16} />
                    </If>
                  }
                  choicePreview={(value) => {
                    const match = choiceById(value);
                    return match ? <BrandIcon id={match.providerName} size={16} /> : null;
                  }}
                  value={selectedValue()}
                  choices={connectionChoices()}
                  placeholder={tr('Choose a model connection')}
                  disabled={dictation.busy()}
                  onOpen={() => void dictation.refresh()}
                  change={(value) => void dictation.selectConnection(value)}
                />
              </SettingsAnchor>

              <If when={Boolean(activeChoice())}>
                <SettingsRow
                  label={tr('Audio destination')}
                  description={
                    activeChoice()?.audioDestination === 'host_loopback'
                      ? tr('Settings Host loopback · proxy bypassed')
                      : tr('Sent from Settings Host to remote provider')
                  }
                  trailing={
                    <DestinationBadge
                      destination={activeChoice()?.audioDestination ?? 'remote_endpoint'}
                      host={activeChoice()?.choice.endpointHost ?? null}
                    />
                  }
                />

                <If
                  when={(activeChoice()?.choice.supportedProtocols.length ?? 0) > 1}
                  else={
                    <SettingsRow
                      label={tr('Protocol')}
                      trailing={
                        <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                          {activeProtocolText()}
                        </Text>
                      }
                    />
                  }
                >
                  <SettingsSelect
                    label={tr('Protocol')}
                    value={activeProtocol() ?? ''}
                    choices={(activeChoice()?.choice.supportedProtocols ?? []).map((proto) => ({
                      value: proto,
                      title: protocolLabel(proto),
                    }))}
                    disabled={dictation.busy()}
                    change={(value) => {
                      if (
                        value === 'deepseek_tools_asr' ||
                        value === 'openai_audio_transcriptions'
                      ) {
                        void dictation.selectProtocol(value);
                      }
                    }}
                  />
                </If>
              </If>

              <If when={isOpenAiAudio()}>
                <SettingsAnchor id="transcription-model">
                  <SettingsInput
                    label={tr('Transcription model')}
                    description={tr('Sent as the model field to /v1/audio/transcriptions.')}
                    value={draft.modelDraft()}
                    placeholder={activeChoice()?.choice.defaultModel ?? 'whisper-1'}
                    disabled={dictation.busy()}
                    change={(value) => draft.modelDraft.set(value)}
                  />
                </SettingsAnchor>
              </If>
            </If>

            <SettingsAnchor id="allow-loopback">
              <SettingsSwitch
                label={tr('Allow local loopback endpoints')}
                description={tr(
                  'Permit transcription via local OpenAI-compatible servers on 127.0.0.1, localhost, or ::1 without HTTP proxy.',
                )}
                checked={Boolean(dictation.policy().allowLoopback)}
                disabled={dictation.busy()}
                onPress={() => void dictation.setAllowLoopback(!dictation.policy().allowLoopback)}
              />
            </SettingsAnchor>
          </SettingsSection>

          <If when={Boolean(blockedMessage())}>
            <InlineCallout tone="warning" message={blockedMessage() ?? ''} />
          </If>

          <If when={isOpenAiAudio()}>
            <SettingsAnchor id="dictation-advanced">
              <SettingsSection>
                <SettingsRow
                  label={tr('Advanced')}
                  description={tr('Optional language and terminology hints.')}
                  trailing={
                    <Icon name={advancedOpen() ? 'down' : 'right'} size={14} color={C.muted} />
                  }
                  onPress={() => advancedOpen.set(!advancedOpen())}
                />
                <If when={advancedOpen()}>
                  <SettingsInput
                    label={tr('Language hint')}
                    description={tr('Optional ISO-639-1 code (for example zh, en, ja).')}
                    value={draft.languageDraft()}
                    placeholder={tr('Auto-detect')}
                    disabled={dictation.busy()}
                    change={(value) => draft.languageDraft.set(value)}
                  />
                  <SettingsInput
                    label={tr('Prompt hint')}
                    description={tr('Optional vocabulary or punctuation guidance.')}
                    value={draft.promptDraft()}
                    placeholder={tr('Leave empty for default recognition')}
                    disabled={dictation.busy()}
                    change={(value) => draft.promptDraft.set(value)}
                  />
                </If>
              </SettingsSection>
            </SettingsAnchor>
          </If>
        </If>

        <If when={!!dictation.error()}>
          <SettingsProblem message={dictation.error()} />
        </If>
      </SettingsBody>
      <If when={draft.discarding.asking()}>
        <SettingsDiscard
          name={tr('Dictation')}
          onDiscard={draft.discarding.discard}
          onKeep={draft.discarding.keep}
        />
      </If>
    </>
  );
}
