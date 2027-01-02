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

import { cleanup, mount, signal, Text, View, type JSX } from 'nsh';
import type { UiCatalog } from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { UiModule } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances, registerPluginErrorRecovery } from '../../app/plugins/RuntimeView';
import { Button } from '@maka-agent/ui';

const noop = () => {};
const neverWatch = async () => ({ next: () => new Promise<null>(noop), async close() {} });
const stageApi = {
  setTabMeta: noop,
  open: () => false,
  openRawFile: () => false,
  close: noop,
  prompt: () => false,
  openOverlay: () => noop,
  publishActiveContext: noop,
};

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const isRemote = signal(true);
  const canOpenSettings = signal(true);
  const panelWidth = signal(480);
  const retries = signal(0);
  const localSwitches = signal(0);
  const settingsOpens = signal(0);

  let unregister: (() => void) | null = registerPluginErrorRecovery({
    isRemote,
    switchToLocal: () => localSwitches.update((n) => n + 1),
    canOpenSettings,
    openSettings: () => settingsOpens.update((n) => n + 1),
  });
  cleanup(() => {
    unregister?.();
    unregister = null;
  });

  const catalog: UiCatalog = {
    source: { stateDomain: 'remote-1', deployment: 'dep-error', revision: 1 },
    ui: null,
    instances: [
      {
        instance: ['broken-inst'],
        path: ['broken-plugin'],
        package: { id: 'maka.broken', revision: 'sha256-broken' },
        definitionBasis: 'def-broken',
        bindingBasis: 'bind-broken',
        module: 'maka-ui-broken.js',
        imports: {},
        configuration: {},
        contributions: { panel: { kind: 'stage', title: { fallback: 'Broken Panel' } } },
      },
    ],
  };

  let loadCount = 0;
  const app = {
    restored: null,
    refresh: async () => {},
    readUi: async () => catalog,
    subscribe: neverWatch,
    async loadUiModule(): Promise<UiModule<JSX.Element>> {
      loadCount += 1;
      if (loadCount > 1) retries.update((n) => n + 1);
      throw new Error('Remote plugin bundle failed to load');
    },
    bindUi: async () => ({
      imports: {},
      application: () => app,
      pending: async () => [],
      recover: async () => null,
      abandon: async () => {},
      query: async () => null,
      subscribe: neverWatch,
      mutation: async () => null,
      beginMutation: async () => null,
      close: async () => {},
    }),
    beginUiReload: async () => {},
    cancelUiReload: noop,
    reloadUi: noop,
  };

  const plugins = createPlugins(app as unknown as Parameters<typeof createPlugins>[0], false);

  return (
    <View style={{ width: '100%', height: '100%', padding: 12, gap: 8 }}>
      <PluginInstances plugins={plugins} />
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Button accessibilityLabel="Set Remote" onPress={() => isRemote.set(true)}>
          <Text>Remote</Text>
        </Button>
        <Button accessibilityLabel="Set Local" onPress={() => isRemote.set(false)}>
          <Text>Local</Text>
        </Button>
        <Button accessibilityLabel="Hide Settings" onPress={() => canOpenSettings.set(false)}>
          <Text>Hide Settings</Text>
        </Button>
        <Button accessibilityLabel="Show Settings" onPress={() => canOpenSettings.set(true)}>
          <Text>Show Settings</Text>
        </Button>
        <Button accessibilityLabel="Narrow Width" onPress={() => panelWidth.set(220)}>
          <Text>220px</Text>
        </Button>
        <Button
          accessibilityLabel="Clear Recovery"
          onPress={() => {
            unregister?.();
            unregister = null;
          }}
        >
          <Text>Clear</Text>
        </Button>
      </View>
      <Text>
        {'counts:retry=' + retries() + ',local=' + localSwitches() + ',settings=' + settingsOpens()}
      </Text>
      <View accessibilityLabel="Error Panel Container" style={{ width: panelWidth(), height: 260 }}>
        <Each of={plugins.runtime.stages()} key={(r) => r.key}>
          {(ref) =>
            plugins.runtime.renderStage(ref(), {
              sessionId: 's1',
              workspaceDirectory: () => '/work/alpha',
              tabKey: 'broken',
              params: () => ({}),
              active: () => true,
              docked: () => true,
              fullscreen: () => false,
              stage: stageApi,
            })
          }
        </Each>
      </View>
    </View>
  );
}

mount(() => <Fixture />);
