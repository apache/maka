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

import { mount, signal, Text, View, type JSX } from 'nsh';
import type {
  UiContext,
  UiEmbeddedViewProps,
  UiHost,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench';
import type { SettingsViewInput } from '../../../../../packages/plugin-sdk/src/workbench-views';
import { activate } from '../../../../../plugins/settings/settings/ui';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const application = {
    pendingSettings: async () => [],
    refresh: async () => {},
    async query(endpoint: string, method: string) {
      if (endpoint === 'settings' && method === 'assistantPreferences') {
        return {
          revision: 1,
          language: 'auto',
          displayName: 'Ada',
          workspaceInstructions: true,
          incognitoActive: false,
          compactionPrompt: 'Summarize the work.',
          defaultCompactionPrompt: 'Summarize the work.',
          shell: { preference: 'auto', executable: '', titles: true },
          predictions: {
            enabled: true,
            ordinarySessionsOnly: false,
            liveSamplePercent: 100,
            catchUpSamplePercent: 50,
            prompt: null,
          },
          defaultPredictionPrompt: 'Predict the next message.',
          imageGeneration: { mode: 'auto' },
          imageGenerationChoices: [],
          imageGenerationResolved: null,
          storageLifecycle: {
            coldArchiveAfterDays: 14,
            archiveExplicitlyArchived: true,
            pruneStaleTracesAfterDays: 90,
          },
          remoteModelSharing: {
            enabled: false,
            allowCoLocated: true,
            shareExternalAgents: true,
          },
          dictation: {
            target: {
              kind: 'connection',
              connectionId: 'conn-local',
              protocol: 'openai_audio_transcriptions',
              model: 'whisper-large-v3-turbo',
            },
            allowLoopback: false,
          },
          dictationChoices: [
            {
              name: 'Official DeepSeek',
              providerName: 'deepseek',
              basis: { connectionId: 'conn-ds', revision: 1 },
              supportedProtocols: ['deepseek_tools_asr'],
              defaultProtocol: 'deepseek_tools_asr',
              defaultModel: null,
              backendKind: 'connection',
              executionSite: 'settings_host',
              audioDestination: 'remote_endpoint',
              recognitionMode: 'batch',
              isLoopback: false,
              endpointHost: 'api.deepseek.com',
              hasCredential: true,
              apiKeyRequired: true,
              ready: true,
              blockedReason: null,
            },
            {
              name: 'Local Whisper',
              providerName: 'localai',
              basis: { connectionId: 'conn-local', revision: 1 },
              supportedProtocols: ['openai_audio_transcriptions'],
              defaultProtocol: 'openai_audio_transcriptions',
              defaultModel: 'whisper-1',
              backendKind: 'connection',
              executionSite: 'settings_host',
              audioDestination: 'host_loopback',
              recognitionMode: 'batch',
              isLoopback: true,
              endpointHost: '127.0.0.1:8000',
              hasCredential: false,
              apiKeyRequired: false,
              ready: false,
              blockedReason: 'loopback_not_authorized',
            },
          ],
          dictationResolved: {
            name: 'Local Whisper',
            providerName: 'localai',
            basis: { connectionId: 'conn-local', revision: 1 },
            protocol: 'openai_audio_transcriptions',
            model: 'whisper-large-v3-turbo',
            backendKind: 'connection',
            executionSite: 'settings_host',
            audioDestination: 'host_loopback',
            recognitionMode: 'batch',
            isLoopback: true,
            endpointHost: '127.0.0.1:8000',
            ready: false,
            blockedReason: 'loopback_not_authorized',
          },
        };
      }
      if (endpoint === 'settings' && method === 'dictationConnections') return [];
      return null;
    },
    async command() {
      return { kind: 'accepted', operationId: 'op-1' };
    },
    async observe() {
      return {
        async next() {
          return new Promise(() => {});
        },
        async close() {},
      };
    },
  } as unknown as UiHost;

  const instance = ['settings'];
  const generalContribution = {
    key: 'general',
    id: 'general',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'General', translations: { 'zh-CN': '通用' } },
    },
  };
  const dictationContribution = {
    key: 'dictation',
    id: 'dictation',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Dictation', translations: { 'zh-CN': '语音听写' } },
    },
  };

  let activated: ReturnType<typeof activate>;
  const context = {
    instance,
    application,
    services: { management: [{}] },
    operations: { pending: async () => [] },
    locale: () => 'en' as const,
    restored: {
      route: { instance, id: 'dictation' },
    },
    runtime: {
      setLocale: () => {},
      contributions: () => [generalContribution, dictationContribution],
      ready: () => true,
      settings: () => [generalContribution, dictationContribution],
      settingsSearch(target: { id: string }) {
        const entry = activated.exports?.[target.id as 'general' | 'dictation'];
        return entry?.kind === 'settings' ? (entry.search?.() ?? []) : [];
      },
      render: (target: { id: string }, props: UiViewProps<JSX.Element>) => {
        const entry = activated.exports?.[target.id as 'general' | 'dictation'];
        if (entry?.kind !== 'settings') throw new Error('Missing settings export: ' + target.id);
        return entry.render(props);
      },
    },
  } as unknown as UiContext<UiHost, JSX.Element>;

  activated = activate(context);
  const settingsView = activated.exports?.Settings;
  const dictation = activated.exports?.dictation;
  const general = activated.exports?.general;
  if (
    settingsView?.kind !== 'view' ||
    dictation?.kind !== 'settings' ||
    general?.kind !== 'settings'
  ) {
    throw new Error('Missing settings contributions');
  }

  const dictationSearchIds = (dictation.search?.() ?? []).map((item) => item.id).join(',');
  const generalHasDictation = (general.search?.() ?? []).some(
    (item) => item.id === 'dictation' || item.id === 'enable-dictation' || item.id === 'microphone',
  );
  const opened = signal(true);
  const viewInput: SettingsViewInput = {
    opened,
    close() {
      opened.set(false);
    },
  };

  return (
    <View style={{ flex: 1 }}>
      <Text>{`dictation-search-ids:${dictationSearchIds}`}</Text>
      <Text>{`general-has-dictation:${String(generalHasDictation)}`}</Text>
      <View style={{ flex: 1 }}>
        {settingsView.render({
          input: viewInput,
        } as unknown as UiEmbeddedViewProps<SettingsViewInput, JSX.Element>)}
      </View>
    </View>
  );
}

mount(() => <Fixture />);
