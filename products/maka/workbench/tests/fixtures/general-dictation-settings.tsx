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
          dictation: {
            allowLoopback: false,
          },
          dictationChoices: [],
          dictationResolved: null,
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
  const contribution = {
    key: 'dictation',
    id: 'dictation',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Dictation', translations: { 'zh-CN': '语音听写', 'zh-TW': '語音聽寫' } },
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
      contributions: () => [contribution],
      ready: () => true,
      settings: () => [contribution],
      settingsSearch() {
        const entry = activated.exports?.dictation;
        return entry?.kind === 'settings' ? (entry.search?.() ?? []) : [];
      },
      render: (_target: unknown, props: UiViewProps<JSX.Element>) => {
        const entry = activated.exports?.dictation;
        if (entry?.kind !== 'settings') throw new Error('Missing dictation settings export');
        return entry.render(props);
      },
    },
  } as unknown as UiContext<UiHost, JSX.Element>;

  activated = activate(context);
  const settingsView = activated.exports?.Settings;
  const dictation = activated.exports?.dictation;
  if (settingsView?.kind !== 'view' || dictation?.kind !== 'settings') {
    throw new Error('Missing settings contributions');
  }

  const items = dictation.search?.() ?? [];
  const micItem = items.find((item) => item.id === 'microphone');
  const opened = signal(true);
  const viewInput: SettingsViewInput = {
    opened,
    close() {
      opened.set(false);
    },
  };

  return (
    <View style={{ flex: 1 }}>
      <Text>{`search-has-microphone:${String(Boolean(micItem))}`}</Text>
      <Text>{`search-mic-keywords:${micItem ? micItem.keywords.join('|') : ''}`}</Text>
      <View style={{ flex: 1 }}>
        {settingsView.render({
          input: viewInput,
        } as unknown as UiEmbeddedViewProps<SettingsViewInput, JSX.Element>)}
      </View>
    </View>
  );
}

mount(() => <Fixture />);
