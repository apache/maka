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
  UiContribution,
  UiInstance,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type {
  UiContributionRef,
  UiModule,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import { createPlugins } from '../../app/plugins/registry';
import { PluginInstances } from '../../app/plugins/RuntimeView';
import { Button } from '@maka-agent/ui';

type Source = { deployment: string; revision: number };

function makeInstance(params: {
  id: string;
  path: string[];
  packageId: string;
  packageRev: string;
  defBasis: string;
  bindBasis: string;
  contributions: Record<string, UiContribution>;
}): UiInstance {
  return {
    instance: [params.id],
    path: params.path,
    package: { id: params.packageId, revision: params.packageRev },
    module: 'ui/index.js',
    definitionBasis: params.defBasis,
    bindingBasis: params.bindBasis,
    configuration: {},
    contributions: params.contributions,
  };
}

function Fixture() {
  const events = signal<string[]>([]);
  const record = (line: string) => events.set([...events(), line]);

  let currentCatalog: UiCatalog;
  let watchWaiter: ((source: Source | null) => void) | null = null;
  const reloadUiCalls = signal(0);
  const beginReloadCalls = signal(0);
  const rootActivations = signal(0);
  let bindCalls = 0;
  let stageRef: UiContributionRef | null = null;
  const stageVisible = signal(false);

  const rootInst = (rev: string, defBasis = 'root-def-1', bindBasis = 'root-bind-1') =>
    makeInstance({
      id: 'root-id',
      path: ['workbench'],
      packageId: 'maka.workbench',
      packageRev: rev,
      defBasis,
      bindBasis,
      contributions: {
        main: { kind: 'root', title: { fallback: 'Main' } },
      },
    });

  const demoInst = (rev: string, defBasis: string, bindBasis: string) =>
    makeInstance({
      id: 'demo-id',
      path: ['demo'],
      packageId: 'community.demo',
      packageRev: rev,
      defBasis,
      bindBasis,
      contributions: {
        panel: {
          kind: 'stage',
          title: { fallback: 'Demo' },
          schemes: ['demo'],
        },
      },
    });

  currentCatalog = {
    source: { deployment: 'dep-1', revision: 1 },
    ui: { instance: ['root-id'], id: 'main' },
    instances: [rootInst('sha256-root1'), demoInst('sha256-demo1', 'demo-def-1', 'demo-bind-1')],
  };

  const pushCatalog = (next: UiCatalog) => {
    currentCatalog = next;
    const waiter = watchWaiter;
    watchWaiter = null;
    waiter?.(next.source);
  };

  let vetoPrepare = false;
  const modules = new Map<string, UiModule<import('nsh').JSX.Element>>();
  const registerDemoModule = (rev: string, label: string, snapshotValue: unknown) => {
    modules.set(`maka-ui-${rev}.js`, {
      activate(ctx) {
        record(`activate:${label}:restored=${JSON.stringify(ctx.restored)}`);
        cleanup(() => {
          record(`cleanup:${label}`);
        });
        return {
          prepareReload: () => {
            record(`prepare:${label}`);
            if (vetoPrepare) {
              throw new Error('handoff vetoed');
            }
            return snapshotValue;
          },
          exports: {
            panel: {
              kind: 'stage',
              render() {
                return <Text>{`stage:${label}:restored=${JSON.stringify(ctx.restored)}`}</Text>;
              },
            },
          },
        };
      },
    });
  };
  let nextChurnRevision = 10;
  let churnCount = 0;

  modules.set('maka-ui-root1.js', {
    activate() {
      const count = rootActivations() + 1;
      rootActivations.set(count);
      record(`root-activate:${count}`);
      return {
        exports: {
          main: {
            kind: 'root',
            render() {
              return <Text>{`root:${rootActivations()}`}</Text>;
            },
          },
        },
      };
    },
  });
  registerDemoModule('demo1', 'v1', { cursor: 42 });
  registerDemoModule('demo2', 'v2', { cursor: 99 });

  const mockApp = {
    restored: null,
    async refresh() {},
    async readUi() {
      return currentCatalog;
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
    async loadUiModule(moduleId: string) {
      const mod = modules.get(moduleId);
      if (!mod) throw new Error(`missing test module ${moduleId}`);
      return mod;
    },
    async bindUi(_source: Source, instance: string[]) {
      bindCalls += 1;
      record(`bind:${instance[0]}:${bindCalls}`);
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
    async beginUiReload() {
      const count = beginReloadCalls() + 1;
      beginReloadCalls.set(count);
      record(`begin-reload:${count}`);
    },
    cancelUiReload() {
      record('cancel-reload');
    },
    reloadUi(payload: unknown) {
      const count = reloadUiCalls() + 1;
      reloadUiCalls.set(count);
      record(`reload-ui:${count}:${JSON.stringify(payload)}`);
    },
  };

  const plugins = createPlugins(mockApp as unknown as Parameters<typeof createPlugins>[0], true);
  const scopedMounted = signal(false);
  const bootMounted = signal(false);
  const scopedActivations = signal<string[]>([]);
  const bootActivations = signal<string[]>([]);
  const scopedLoads = signal(0);
  const bootLoads = signal(0);

  const makeStartupCatalog = (): UiCatalog => ({
    source: { deployment: 'dep-boot', revision: 1 },
    ui: { instance: ['root-id'], id: 'main' },
    instances: [
      {
        ...rootInst('sha256-boot-root'),
        configuration: {
          navigation: { path: ['conversations'], id: 'navigation' },
          session: { path: ['conversations'], id: 'session' },
        },
      },
      {
        ...makeInstance({
          id: 'conv-id',
          path: ['conversations'],
          packageId: 'maka.conversations',
          packageRev: 'sha256-boot-conv',
          defBasis: 'conv-def-1',
          bindBasis: 'conv-bind-1',
          contributions: {
            navigation: { kind: 'view', contract: 'maka.conversations.navigation' },
            session: { kind: 'view', contract: 'maka.conversations.session' },
          },
        }),
        configuration: {
          composer: { path: ['composer'], id: 'composer' },
        },
      },
      makeInstance({
        id: 'comp-id',
        path: ['composer'],
        packageId: 'maka.composer',
        packageRev: 'sha256-boot-comp',
        defBasis: 'comp-def-1',
        bindBasis: 'comp-bind-1',
        contributions: {
          composer: { kind: 'view', contract: 'maka.composer' },
        },
      }),
      demoInst('sha256-boot-demo', 'demo-def-1', 'demo-bind-1'),
    ],
  });

  const makeStartupApp = (log: typeof scopedActivations, loads: typeof scopedLoads) => {
    const catalog = makeStartupCatalog();
    const recordActivation = (name: string) => log.set([...log(), name]);
    const app = {
      restored: null,
      async refresh() {},
      async readUi() {
        return catalog;
      },
      async subscribe() {
        return {
          next: () => new Promise<Source | null>(() => {}),
          async close() {},
        };
      },
      async loadUiModule(moduleId: string): Promise<UiModule<import('nsh').JSX.Element>> {
        loads.set(loads() + 1);
        if (moduleId === 'maka-ui-boot-root.js') {
          return {
            activate() {
              recordActivation('root');
              return { exports: { main: { kind: 'root', render: () => <Text>boot-root</Text> } } };
            },
          };
        }
        if (moduleId === 'maka-ui-boot-conv.js') {
          return {
            activate() {
              recordActivation('conv');
              return {
                exports: {
                  navigation: {
                    kind: 'view',
                    contract: 'maka.conversations.navigation',
                    render: () => <Text>nav</Text>,
                  },
                  session: {
                    kind: 'view',
                    contract: 'maka.conversations.session',
                    render: () => <Text>sess</Text>,
                  },
                },
              };
            },
          };
        }
        if (moduleId === 'maka-ui-boot-comp.js') {
          return {
            activate() {
              recordActivation('comp');
              return {
                exports: {
                  composer: {
                    kind: 'view',
                    contract: 'maka.composer',
                    render: () => <Text>comp</Text>,
                  },
                },
              };
            },
          };
        }
        return {
          activate() {
            recordActivation('demo');
            return { exports: { panel: { kind: 'stage', render: () => <Text>demo</Text> } } };
          },
        };
      },
      async bindUi() {
        return {
          imports: {},
          application: () => app,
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
    return app as unknown as Parameters<typeof createPlugins>[0];
  };

  function ScopedProbe() {
    const scoped = createPlugins(makeStartupApp(scopedActivations, scopedLoads), false);
    return (
      <View>
        <PluginInstances plugins={scoped} />
        <Text>
          {'scoped:ready=' +
            (scoped.runtime.ready() ? 'yes' : 'no') +
            ':loads=' +
            scopedLoads() +
            ':active=' +
            scopedActivations().join(',')}
        </Text>
      </View>
    );
  }

  function BootProbe() {
    const boot = createPlugins(makeStartupApp(bootActivations, bootLoads), true, {
      preloadStartup: true,
    });
    return (
      <View>
        <PluginInstances plugins={boot} />
        <Text>
          {'boot:ready=' +
            (boot.runtime.ready() ? 'yes' : 'no') +
            ':loads=' +
            bootLoads() +
            ':active=' +
            [...bootActivations()].sort().join(',')}
        </Text>
      </View>
    );
  }

  const openStage = () => {
    const first = plugins.runtime.stages()[0];
    if (!first) return;
    stageRef = first;
    stageVisible.set(true);
  };

  const upgradeDemoV2 = () => {
    pushCatalog({
      source: { deployment: 'dep-1', revision: 2 },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [rootInst('sha256-root1'), demoInst('sha256-demo2', 'demo-def-2', 'demo-bind-1')],
    });
  };

  const rebindDemoBackend = () => {
    pushCatalog({
      source: { deployment: 'dep-1', revision: 3 },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [rootInst('sha256-root1'), demoInst('sha256-demo2', 'demo-def-2', 'demo-bind-2')],
    });
  };

  const uninstallDemo = () => {
    pushCatalog({
      source: { deployment: 'dep-1', revision: 4 },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [rootInst('sha256-root1')],
    });
  };

  const reinstallDemo = () => {
    pushCatalog({
      source: { deployment: 'dep-1', revision: 5 },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [rootInst('sha256-root1'), demoInst('sha256-demo2', 'demo-def-2', 'demo-bind-3')],
    });
  };

  const upgradeRoot = () => {
    pushCatalog({
      source: { deployment: 'dep-1', revision: 6 },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [rootInst('sha256-root2', 'root-def-2', 'root-bind-1')],
    });
  };

  const churnDemoOnce = () => {
    churnCount += 1;
    const rev = `churn${churnCount}`;
    registerDemoModule(rev, rev, null);
    pushCatalog({
      source: { deployment: 'dep-1', revision: nextChurnRevision++ },
      ui: { instance: ['root-id'], id: 'main' },
      instances: [
        rootInst('sha256-root1'),
        demoInst(`sha256-${rev}`, `demo-def-${rev}`, 'demo-bind-1'),
      ],
    });
  };

  return (
    <View>
      <PluginInstances plugins={plugins} />
      <If when={plugins.rootContribution() !== null}>
        {plugins.runtime.render(plugins.rootContribution()!, { sessionId: null })}
      </If>
      <If when={stageVisible() && stageRef !== null}>
        {plugins.runtime.renderStage(stageRef!, {
          sessionId: 's1',
          tabKey: 'demo',
          params: () => null,
          active: () => true,
          setMeta: () => {},
          setActiveContext: () => {},
          close: () => {},
          openRoute: () => false,
          openUri: () => false,
          prompt: () => false,
          canPrompt: () => false,
          showOverlay: () => () => {},
        })}
      </If>
      <Button accessibilityLabel="Open Demo Stage" onPress={openStage}>
        <Text>Open Demo Stage</Text>
      </Button>
      <Button accessibilityLabel="Upgrade Demo V2" onPress={upgradeDemoV2}>
        <Text>Upgrade Demo V2</Text>
      </Button>
      <Button accessibilityLabel="Rebind Demo Backend" onPress={rebindDemoBackend}>
        <Text>Rebind Demo Backend</Text>
      </Button>
      <Button accessibilityLabel="Uninstall Demo" onPress={uninstallDemo}>
        <Text>Uninstall Demo</Text>
      </Button>
      <Button accessibilityLabel="Reinstall Demo" onPress={reinstallDemo}>
        <Text>Reinstall Demo</Text>
      </Button>
      <Button accessibilityLabel="Upgrade Root" onPress={upgradeRoot}>
        <Text>Upgrade Root</Text>
      </Button>
      <Button accessibilityLabel="Churn Demo Once" onPress={churnDemoOnce}>
        <Text>Churn Demo Once</Text>
      </Button>
      <Button
        accessibilityLabel="Toggle Veto Prepare"
        onPress={() => {
          vetoPrepare = !vetoPrepare;
        }}
      >
        <Text>Toggle Veto Prepare</Text>
      </Button>
      <Text>{`summary:reloads=${reloadUiCalls()}:roots=${rootActivations()}:stages=${plugins.runtime.stages().length}`}</Text>
      <Text>{`updateError:${plugins.runtime.updateError() ? 'yes' : 'no'}`}</Text>
      <Button accessibilityLabel="Mount Scoped Remote" onPress={() => scopedMounted.set(true)}>
        <Text>Mount Scoped Remote</Text>
      </Button>
      <Button accessibilityLabel="Mount Preload Boot" onPress={() => bootMounted.set(true)}>
        <Text>Mount Preload Boot</Text>
      </Button>
      <If when={scopedMounted()}>
        <ScopedProbe />
      </If>
      <If when={bootMounted()}>
        <BootProbe />
      </If>
      <Text>{`events:${events().join('|')}`}</Text>
    </View>
  );
}

mount(() => <Fixture />);
