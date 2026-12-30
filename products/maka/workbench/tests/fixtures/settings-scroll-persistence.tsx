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
import { activate } from '../../../../../plugins/settings/settings/ui.tsx';
import type {
  UiContext,
  UiHost,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type { SettingsViewInput } from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

installWorkbenchLocaleCatalog();

function Fixture() {
  let prefsRevision = 0;
  let deploymentRevision = 0;
  const prefsQueryCount = signal(0);
  const pluginsQueryCount = signal(0);
  const managedInstances = Array.from({ length: 18 }, (_, idx) => ({
    instance: [`plugin-${idx}`],
    path: [`plugin-${idx}`],
    package: { id: `maka.test.plugin-${idx}`, revision: 'sha256-test' },
    presentation: {
      title: { fallback: `Test Plugin ${idx}` },
      description: { fallback: `Description for plugin ${idx}` },
    },
    enabled: true,
    parentEnabled: true,
    structural: false,
    removable: false,
    capabilities: [],
  }));

  const host = {
    rootId: 'local',
    pendingSettings: async () => [],
    refresh: async () => {},
    async query(endpoint: string, method: string) {
      if (endpoint === 'settings' && method === 'assistantPreferences') {
        prefsRevision += 1;
        prefsQueryCount.set(prefsRevision);
        return {
          revision: prefsRevision,
          language: 'en',
          resolvedLanguage: 'en',
          displayName: `Ada v${prefsRevision}`,
          avatar: null,
          memory: { enabled: true, agentReadEnabled: false },
          workspaceInstructions: true,
          predictions: {
            enabled: true,
            ordinarySessionsOnly: false,
            liveSamplePercent: 100,
            catchUpSamplePercent: 100,
            prompt: null,
          },
          defaultPredictionPrompt: 'Default prediction',
          compactionPrompt: 'Default compaction',
          defaultCompactionPrompt: 'Default compaction',
          defaultSandboxMode: 'workspace-write',
          shell: { preference: 'auto', executable: '', titles: true },
          gitBashCandidates: [],
          decisions: {
            recommendTools: true,
            recommendSkills: true,
            computerRisk: false,
            dynamicEffort: false,
          },
          promptTemplates: [],
          imageGeneration: { mode: 'auto' },
          imageGenerationChoices: [],
          imageGenerationResolved: null,
        };
      }
      if (endpoint === 'management' && method === 'instances') {
        deploymentRevision += 1;
        pluginsQueryCount.set(deploymentRevision);
        return {
          source: { stateDomain: 'profile', deployment: 'root', revision: deploymentRevision },
          instances: managedInstances,
          after: null,
        };
      }
      if (endpoint === 'management' && method === 'rootUi') {
        return {
          source: { stateDomain: 'profile', deployment: 'root', revision: deploymentRevision },
          choices: [],
          active: null,
        };
      }
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    async subscribe() {
      return {
        next: () => new Promise(() => {}),
        close: async () => {},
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
      title: { fallback: 'General' },
    },
  };
  const pluginsContribution = {
    key: 'plugins',
    id: 'plugins',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Plugins' },
    },
  };
  const contributions = [generalContribution, pluginsContribution];

  let activated: ReturnType<typeof activate>;
  const context = {
    instance,
    application: host,
    services: { management: [{}] },
    operations: { pending: async () => [] },
    locale: () => 'en' as const,
    runtime: {
      setLocale: () => {},
      contributions: () => contributions,
      root: () => null,
      source: () => null,
      ready: () => true,
      settings: () => contributions,
      settingsSearch: () => [],
      render: (target: { key: string }, props: UiViewProps<JSX.Element>) => {
        const entry =
          target.key === 'general' ? activated.exports?.general : activated.exports?.plugins;
        if (entry?.kind !== 'settings') {
          throw new Error(`Missing settings export for ${target.key}`);
        }
        return entry.render(props);
      },
    },
  } as unknown as UiContext<UiHost, JSX.Element>;

  activated = activate(context);
  const settingsView = activated.exports?.Settings;
  if (settingsView?.kind !== 'view') throw new Error('Missing Settings view contribution');

  const opened = signal(true);
  const viewInput: SettingsViewInput = {
    opened,
    close() {
      opened.set(false);
    },
  };

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <Text testID="prefs-revision" style={{ height: 1, opacity: 0 }}>
        {`prefs-rev:${prefsQueryCount()}`}
      </Text>
      <Text testID="plugins-revision" style={{ height: 1, opacity: 0 }}>
        {`plugins-rev:${pluginsQueryCount()}`}
      </Text>
      {settingsView.render({ context, runtime: context.runtime, input: viewInput })}
    </View>
  );
}

mount(() => <Fixture />);
