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
import { Button } from '../../app/ui';
import type {
  DeploymentRef,
  UiCatalog,
  UiInstance,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { UiModule } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances } from '../../app/plugins/RuntimeView';

type CatalogInstance = UiInstance;

function makeQuickToolInstance(revision: string, basis: string): CatalogInstance {
  return {
    instance: ['quick-calc'],
    path: ['calculator-ui'],
    package: { id: 'maka.calculator', revision },
    module: 'ui.js',
    definitionBasis: basis,
    bindingBasis: basis,
    presentation: { displayName: 'Calculator', description: '' },
    configuration: {},
    imports: {},
    desktopCapabilities: [],
    contributions: {
      tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      prefs: { kind: 'settings', title: { fallback: 'Calculator' } },
    },
  };
}

function makeStageInstance(): CatalogInstance {
  return {
    instance: ['main-stage'],
    path: ['notes-ui'],
    package: { id: 'maka.notes', revision: 'sha256-notes-v1' },
    module: 'ui.js',
    definitionBasis: 'basis-notes-v1',
    bindingBasis: 'binding-notes-v1',
    presentation: { displayName: 'Notes', description: '' },
    configuration: {},
    imports: {},
    desktopCapabilities: [],
    contributions: {
      stage: { kind: 'stage', title: { fallback: 'Notes' } },
    },
  };
}

function Fixture() {
  const reloads = signal(0);
  const quickActivates = signal(0);
  const quickCleanups = signal(0);
  const quickBindingsClosed = signal(0);
  const stageActivates = signal(0);
  const stageCleanups = signal(0);

  let revision = 1;
  let currentInstances: CatalogInstance[] = [
    makeQuickToolInstance('sha256-calc-v1', 'basis-calc-v1'),
    makeStageInstance(),
  ];
  const watchers = new Set<(source: DeploymentRef) => void>();

  const currentSource = (): DeploymentRef => ({
    stateDomain: 'fixture',
    deployment: 'quick-tool-registry',
    revision,
  });

  const pushCatalog = (instances: CatalogInstance[]) => {
    currentInstances = instances;
    revision += 1;
    const source = currentSource();
    for (const emit of watchers) emit(source);
  };

  const quickModule: UiModule<JSX.Element> = {
    activate() {
      quickActivates.set(quickActivates() + 1);
      cleanup(() => {
        quickCleanups.set(quickCleanups() + 1);
      });
      return {
        exports: {
          tool: {
            kind: 'view',
            contract: 'maka.quick-launcher.tool',
            render: () => <Text>calc-tool-mounted</Text>,
          },
          prefs: {
            kind: 'settings',
            render: () => <Text>calc-prefs</Text>,
          },
        },
      };
    },
  };

  const stageModule: UiModule<JSX.Element> = {
    activate() {
      stageActivates.set(stageActivates() + 1);
      cleanup(() => {
        stageCleanups.set(stageCleanups() + 1);
      });
      return {
        exports: {
          stage: {
            kind: 'stage',
            render: () => <Text>notes-stage-mounted</Text>,
          },
        },
      };
    },
  };

  const fakeApplication = {
    restored: null,
    refresh: async () => {},
    readUi: async (): Promise<UiCatalog> => ({
      source: currentSource(),
      ui: null,
      instances: currentInstances,
    }),
    subscribe: async () => {
      const queue: DeploymentRef[] = [];
      let waitResolve: ((value: DeploymentRef | null) => void) | null = null;
      let closed = false;
      const emit = (source: DeploymentRef) => {
        if (closed) return;
        if (waitResolve) {
          const resolve = waitResolve;
          waitResolve = null;
          resolve(source);
        } else {
          queue.push(source);
        }
      };
      watchers.add(emit);
      return {
        next: () => {
          if (closed) return Promise.resolve(null);
          if (queue.length > 0) return Promise.resolve(queue.shift()!);
          return new Promise<DeploymentRef | null>((resolve) => {
            waitResolve = resolve;
          });
        },
        close: async () => {
          closed = true;
          watchers.delete(emit);
          if (waitResolve) {
            const resolve = waitResolve;
            waitResolve = null;
            resolve(null);
          }
        },
      };
    },
    bindUi: async (_source: DeploymentRef, instance: readonly string[]) => {
      const isQuick = instance[0] === 'quick-calc';
      return {
        imports: {},
        application: () => ({}),
        pending: async () => [],
        recover: async () => ({}),
        abandon: async () => ({}),
        query: async () => ({}),
        subscribe: async () => ({ next: async () => null, close: async () => {} }),
        mutation: async () => ({}),
        beginMutation: async () => ({}),
        close: async () => {
          if (isQuick) quickBindingsClosed.set(quickBindingsClosed() + 1);
        },
      };
    },
    loadUiModule: async (_moduleId: string, packageId: string) =>
      packageId === 'maka.calculator' ? quickModule : stageModule,
    beginUiReload: async () => {},
    reloadUi: () => {
      reloads.set(reloads() + 1);
    },
    cancelUiReload: () => {},
  };

  const plugins = createPlugins(fakeApplication as unknown as Parameters<typeof createPlugins>[0], {
    local: true,
  });

  const quickTools = () =>
    plugins.runtime
      .contributions()
      .filter(
        (item) =>
          item.declaration.kind === 'view' &&
          item.declaration.contract === 'maka.quick-launcher.tool',
      );
  const stageViews = () => plugins.runtime.stages();

  return (
    <View>
      <PluginInstances plugins={plugins} />
      <Each of={quickTools()} key={(item) => item.key}>
        {(item) => plugins.runtime.render(item(), { sessionId: null })}
      </Each>
      <Each of={stageViews()} key={(item) => item.key}>
        {(item) =>
          plugins.runtime.renderStage(item(), {
            sessionId: null,
            workspaceDirectory: () => undefined,
            tabKey: item().key,
            params: () => ({}),
            active: () => true,
            docked: () => false,
            fullscreen: () => false,
            stage: {
              setTabMeta: () => {},
              open: () => false,
              close: () => {},
              prompt: () => false,
              openOverlay: () => () => {},
              publishActiveContext: () => {},
            },
          })
        }
      </Each>
      <Text>
        {`reloads:${reloads()} quick:${quickActivates()}/${quickCleanups()}/${quickBindingsClosed()} stage:${stageActivates()}/${stageCleanups()} tools:${quickTools().length}`}
      </Text>
      <Button
        accessibilityLabel="Disable quick tool"
        onPress={() => pushCatalog([makeStageInstance()])}
      >
        <Text>Disable quick tool</Text>
      </Button>
      <Button
        accessibilityLabel="Enable quick tool"
        onPress={() =>
          pushCatalog([
            makeQuickToolInstance('sha256-calc-v1', 'basis-calc-v1'),
            makeStageInstance(),
          ])
        }
      >
        <Text>Enable quick tool</Text>
      </Button>
      <Button
        accessibilityLabel="Upgrade quick tool"
        onPress={() =>
          pushCatalog([
            makeQuickToolInstance('sha256-calc-v2', 'basis-calc-v2'),
            makeStageInstance(),
          ])
        }
      >
        <Text>Upgrade quick tool</Text>
      </Button>
      <Button
        accessibilityLabel="Disable stage plugin"
        onPress={() => pushCatalog([makeQuickToolInstance('sha256-calc-v1', 'basis-calc-v1')])}
      >
        <Text>Disable stage plugin</Text>
      </Button>
    </View>
  );
}

mount(() => <Fixture />);
