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
import { mount, signal, Text, View, type JSX } from 'nsh';
import type {
  UiContext,
  UiEmbeddedViewProps,
  UiHost,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench';
import type {
  SettingsPageInput,
  SettingsPageNavigation,
  SettingsViewInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import { activate as activateQuickDictation } from '../../../../../plugins/application/dictation/ui';
import { activate } from '../../../../../plugins/settings/settings/ui';
import { dictationPreferences } from '../../app/dictationPreferences';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

function QuickToolsFixture() {
  const nav = signal<SettingsPageNavigation<unknown> | null>(null);
  const activated = activateQuickDictation({} as unknown as UiContext<UiHost, JSX.Element>);
  const prefs = activated.exports?.preferences;
  if (prefs?.kind !== 'settings') {
    throw new Error('Missing quick dictation preferences export');
  }
  const pageInput: SettingsPageInput = {
    settings: {
      attach(next) {
        nav.set(next);
        return () => {
          if (nav() === next) nav.set(null);
        };
      },
    },
  };
  return (
    <View style={{ flex: 1 }}>
      <Text>{`quick-title:${nav()?.title() ?? ''}`}</Text>
      <View style={{ flex: 1 }}>
        {prefs.render({ input: pageInput } as unknown as UiViewProps<JSX.Element>)}
      </View>
    </View>
  );
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const storagePrefix = host.dictationStoragePrefix();
  if (storagePrefix.startsWith('quick-')) {
    return <QuickToolsFixture />;
  }
  const remoteTarget = storagePrefix.startsWith('remote-');
  const localDictationReady = remoteTarget
    ? dictationPreferences.refresh({ force: true }).catch(() => null)
    : null;

  const application = {
    ...(remoteTarget ? { rootId: 'wsl-ubuntu' } : {}),
    pendingSettings: async () => [],
    refresh: async () => {},
    async query(endpoint: string, method: string, input?: unknown) {
      if (
        (endpoint === 'settings' &&
          (method === 'connections' ||
            method === 'providers' ||
            method === 'connection' ||
            method === 'credentialStatus')) ||
        (endpoint === 'authentication' && method === 'provider')
      ) {
        return host.query(endpoint, method, input ?? {});
      }
      if (endpoint === 'settings' && method === 'assistantPreferences') {
        if (localDictationReady) await localDictationReady;
        return {
          revision: remoteTarget ? 99 : 1,
          language: 'auto',
          displayName: 'Ada',
          workspaceInstructions: true,
          incognitoActive: false,
          compactionPrompt: 'Summarize the work.',
          defaultCompactionPrompt: 'Summarize the work.',
          shell: { preference: 'auto', executable: '', titles: true },
          gitBashCandidates: [],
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
            target: null,
            allowLoopback: false,
          },
        };
      }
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
  const connectionsContribution = {
    key: 'connections',
    id: 'connections',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Models', translations: { 'zh-CN': '模型' } },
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
      contributions: () => [generalContribution, dictationContribution, connectionsContribution],
      ready: () => true,
      settings: () => [generalContribution, dictationContribution, connectionsContribution],
      settingsSearch(target: { id: string }) {
        const entry = activated.exports?.[target.id as 'general' | 'dictation' | 'connections'];
        return entry?.kind === 'settings' ? (entry.search?.() ?? []) : [];
      },
      render: (target: { id: string }, props: UiViewProps<JSX.Element>) => {
        const entry = activated.exports?.[target.id as 'general' | 'dictation' | 'connections'];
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
    ...(remoteTarget ? { isLocalTarget: () => false } : {}),
    close() {
      opened.set(false);
    },
  };

  return (
    <View style={{ flex: 1 }}>
      <Text>{`dictation-revision:${dictationPreferences.status()?.revision ?? 'pending'}`}</Text>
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
