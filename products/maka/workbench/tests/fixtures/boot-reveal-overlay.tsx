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

import { cleanup, mount, signal, Text, View } from 'nsh';
import type {
  UiCatalog,
  UiInstance,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { UiModule } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { BootOverlay, BrandBootState } from '../../app/BootOverlay';
import {
  isWorkbenchBootReady,
  setWorkbenchBootReady,
  subscribeWorkbenchBootReady,
  type BootRevealReason,
} from '../../app/bootRevealCore';
import { delayed } from '../../app/delayed';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances, renderContribution } from '../../app/plugins/RuntimeView';
import { Button, C } from '../../app/ui';
import { Input } from '../../app/Workbench';

type Source = { deployment: string; revision: number };

function Fixture() {
  installWorkbenchLocaleCatalog();
  setWorkbenchBootReady(false);

  const clicks = signal(0);
  const retries = signal(0);
  const typed = signal('');
  const dismissed = signal<BootRevealReason | 'none'>('none');
  const overlayDismissed = () => dismissed() !== 'none';
  const injectedError = signal(false);

  // Probe for delayed() boolean memoization under high-frequency object churn.
  const workerFrame = signal<{ activity: 'idle' | 'working'; seq: number }>({
    activity: 'idle',
    seq: 0,
  });
  const delayedShown = delayed(() => workerFrame().activity === 'working', 200);

  let resolveRootModule: ((mod: UiModule<import('nsh').JSX.Element>) => void) | null = null;
  let rejectRootModule: ((reason: unknown) => void) | null = null;
  let watchWaiter: ((source: Source | null) => void) | null = null;

  const rootInstance: UiInstance = {
    instance: ['root-id'],
    path: ['workbench'],
    package: { id: 'maka.workbench', revision: 'sha256-root1' },
    module: 'ui/index.js',
    definitionBasis: 'root-def-1',
    bindingBasis: 'root-bind-1',
    configuration: {},
    contributions: {
      main: { kind: 'root', title: { fallback: 'Main' } },
    },
  };

  const catalog: UiCatalog = {
    source: { deployment: 'dep-1', revision: 1 },
    ui: { instance: ['root-id'], id: 'main' },
    instances: [rootInstance],
  };

  const rootModule: UiModule<import('nsh').JSX.Element> = {
    activate() {
      return {
        exports: {
          main: {
            kind: 'root',
            render() {
              return (
                <View style={{ flex: 1, padding: 16, gap: 8, backgroundColor: C.background }}>
                  <Text>root-mounted</Text>
                  <Button accessibilityLabel="Main Action" onPress={() => clicks.set(clicks() + 1)}>
                    <Text>Main Action</Text>
                  </Button>
                  <Input
                    accessibilityLabel="Main Input"
                    placeholder="Type here…"
                    value={typed()}
                    onChange={({ value }) => typed.set(value)}
                  />
                </View>
              );
            },
          },
        },
      };
    },
  };

  const mockApp = {
    restored: null,
    async refresh() {},
    async readUi() {
      return catalog;
    },
    async subscribe() {
      return {
        next() {
          return new Promise<Source | null>((resolve) => {
            watchWaiter = resolve;
          });
        },
        async close() {
          watchWaiter?.(null);
          watchWaiter = null;
        },
      };
    },
    async loadUiModule(_moduleId: string) {
      return new Promise<UiModule<import('nsh').JSX.Element>>((resolve, reject) => {
        resolveRootModule = resolve;
        rejectRootModule = reject;
      });
    },
    async bindUi() {
      return {
        imports: {},
        application: () => mockApp,
        pending: async () => [],
        recover: async () => null,
        abandon: async () => {},
        query: async () => null,
        subscribe: async () => ({ next: async () => null, close: async () => {} }),
        mutation: async () => null,
        beginMutation: async () => null,
        close: async () => {},
      };
    },
    async beginUiReload() {},
    cancelUiReload() {},
    reloadUi() {},
  };

  const plugins = createPlugins(mockApp as unknown as Parameters<typeof createPlugins>[0], true);
  const workbenchReady = signal(isWorkbenchBootReady());
  const unsubscribeBootReady = subscribeWorkbenchBootReady((ready) => workbenchReady.set(ready));
  cleanup(() => {
    unsubscribeBootReady();
    setWorkbenchBootReady(false);
  });

  const bootError = () =>
    injectedError() ||
    plugins.runtime.updateError() !== null ||
    (plugins.runtime.ready() && !plugins.rootContribution()) ||
    plugins.rootContribution()?.entry.state().kind === 'failed';

  return (
    <View style={{ flex: 1, minHeight: 0, backgroundColor: C.background }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, padding: 6 }}>
        <Button
          accessibilityLabel="Resolve Root Plugin"
          onPress={() => {
            const resolve = resolveRootModule;
            resolveRootModule = null;
            rejectRootModule = null;
            resolve?.(rootModule);
          }}
        >
          <Text>Resolve</Text>
        </Button>
        <Button
          accessibilityLabel="Reject Root Plugin"
          onPress={() => {
            const reject = rejectRootModule;
            resolveRootModule = null;
            rejectRootModule = null;
            reject?.(new Error('Root bundle failed to load'));
          }}
        >
          <Text>Reject</Text>
        </Button>
        <Button
          accessibilityLabel="Report Workbench Ready"
          onPress={() => setWorkbenchBootReady(true)}
        >
          <Text>Ready</Text>
        </Button>
        <Button accessibilityLabel="Trigger Boot Error" onPress={() => injectedError.set(true)}>
          <Text>Error</Text>
        </Button>
        <Button
          accessibilityLabel="Churn Working Frame"
          onPress={() => workerFrame.set({ activity: 'working', seq: workerFrame().seq + 1 })}
        >
          <Text>Churn</Text>
        </Button>
        <Button
          accessibilityLabel="Set Worker Idle"
          onPress={() => workerFrame.set({ activity: 'idle', seq: workerFrame().seq + 1 })}
        >
          <Text>Idle</Text>
        </Button>
        <Text>{'dismissed:' + dismissed()}</Text>
        <Text>{'clicks:' + clicks()}</Text>
        <Text>{'retries:' + retries()}</Text>
        <Text>{'typed:' + typed()}</Text>
        <Text>{'delayed-shown:' + delayedShown()}</Text>
      </View>
      <View style={{ flex: 1, minHeight: 0, position: 'relative' }}>
        <PluginInstances plugins={plugins} />
        <Each
          of={plugins.rootContribution() ? [plugins.rootContribution()!] : []}
          key={(item) => item.key}
        >
          {(item) =>
            renderContribution(
              plugins,
              item(),
              { sessionId: null },
              {
                loading: () => (
                  <If when={overlayDismissed() && !bootError()}>
                    <View
                      style={{
                        flex: 1,
                        justifyContent: 'center',
                        alignItems: 'center',
                        backgroundColor: C.background,
                      }}
                    >
                      <BrandBootState delay={0} />
                    </View>
                  </If>
                ),
              },
            )
          }
        </Each>
        <If when={injectedError()}>
          <View style={{ padding: 16 }}>
            <Button accessibilityLabel="Retry Boot" onPress={() => retries.set(retries() + 1)}>
              <Text>Retry</Text>
            </Button>
          </View>
        </If>
        <BootOverlay
          workbenchReady={workbenchReady}
          bootError={bootError}
          onDismissed={(reason) => dismissed.set(reason)}
        />
      </View>
    </View>
  );
}

mount(() => <Fixture />);
