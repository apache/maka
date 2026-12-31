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

import { MakaUiProvider } from '@maka-agent/ui';
import { mount, signal, View, type JSX } from 'nsh';
import type {
  UiContext,
  UiContributionRef,
  UiRuntime,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type {
  SettingsPageInput,
  SettingsViewInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views.js';
import { activate as activateSettings } from '../../../../../plugins/settings/settings/ui';
import { realtime } from '../../app/bakaRealtime';
import { BakaRealtimeSettings, realtimeSearch } from '../../app/BakaRealtimeSettings';
import { createHost, HostProvider, uiHost } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createCommands } from '../../app/QuickCommands';
import type { QuickTools } from '../../app/QuickTools';
import { workbenchUiRuntime } from '../../app/uiRuntime';

const settingsInstance = ['settings-ui'];
const workbenchInstance = ['workbench-ui'];

function makePage(params: {
  key: string;
  instance: string[];
  id: string;
  packageId: string;
  title: string;
}): UiContributionRef {
  return {
    key: params.key,
    id: params.id,
    instance: {
      instance: params.instance,
      path: params.instance,
      package: { id: params.packageId, revision: 'sha256-test' },
      presentation: { displayName: params.title, description: '' },
      configuration: {},
      module: 'ui/index.js',
      definitionBasis: 'def',
      bindingBasis: 'bind',
      imports: {},
      contributions: {},
    },
    declaration: {
      kind: 'settings',
      title: { fallback: params.title, translations: {} },
    },
  };
}

const connectionsPage = makePage({
  key: 'settings:connections',
  instance: settingsInstance,
  id: 'connections',
  packageId: 'maka.agent.settings',
  title: 'Connections',
});

const realtimePage = makePage({
  key: 'workbench:bakaRealtime',
  instance: workbenchInstance,
  id: 'bakaRealtime',
  packageId: 'maka.workbench',
  title: 'Baka realtime',
});

function E2eFixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const host = createHost(uiHost);
  const commands = createCommands(() => false);
  const quick = {
    enabled: signal(true),
    entries: () => [],
    commands,
  } as unknown as QuickTools;

  void realtime.initialize(async () => 'baka');

  let settingsExports: ReturnType<typeof activateSettings>['exports'];
  const pages = () => [connectionsPage, realtimePage];
  const runtime = {
    ready: () => true,
    contributions: pages,
    settings: pages,
    settingsSearch(page: UiContributionRef) {
      if (page.key === realtimePage.key) return realtimeSearch();
      return [];
    },
    render(contribution: UiContributionRef, props: UiViewProps<JSX.Element>) {
      if (contribution.key === connectionsPage.key) {
        return settingsExports.connections.render(props);
      }
      if (contribution.key === realtimePage.key) {
        return (
          <BakaRealtimeSettings
            quick={quick}
            input={props.input as SettingsPageInput<JSX.Element> | undefined}
          />
        );
      }
      return null;
    },
  } as unknown as UiRuntime<JSX.Element>;

  const context = {
    instance: settingsInstance,
    application: uiHost,
    host: uiHost,
    runtime,
    restored: null,
    services: { management: [] },
    operations: { pending: async () => [] },
  } as unknown as UiContext<JSX.Element>;

  settingsExports = activateSettings(context).exports;

  const opened = signal(true);
  const settingsInput: SettingsViewInput = {
    opened,
    page: 'bakaRealtime',
    close: () => opened.set(false),
    attach: () => () => {},
  };

  return (
    <MakaUiProvider runtime={workbenchUiRuntime}>
      <HostProvider value={host}>
        <View style={{ flex: 1 }}>
          {settingsExports.Settings.render({ sessionId: null, input: settingsInput })}
        </View>
      </HostProvider>
    </MakaUiProvider>
  );
}

mount(() => <E2eFixture />);
