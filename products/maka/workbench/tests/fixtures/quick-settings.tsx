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

import { batch, cleanup, effect, keymap, mount, signal, Text, View, type ViewRef } from 'nsh';
import type { DeploymentRef, ManagedInstance } from '../../../../../packages/plugin-sdk/src/index';
import type {
  QuickToolHandle,
  SettingsPageNavigation,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import {
  createQuickTools,
  QuickToolsSettings,
  type QuickTools,
  type QuickToolsDeployment,
} from '../../app/QuickTools';
import { QuickQuestionPanel } from '../../../../../plugins/application/quick-qa/ui/panel';
import { createQuickQuestion } from '../../../../../plugins/application/quick-qa/ui/store';
import { Launcher } from '../../app/QuickLauncher';
import { Button } from '@maka-agent/ui';

function AlphaPluginPage() {
  const focused = signal(false);
  const index = signal(0);
  const activated = signal('');
  let root: ViewRef | undefined;
  const items = ['First', 'Second'] as const;
  effect(() => {
    if (!focused()) return;
    cleanup(keymap.bind('up', () => index.set(Math.max(0, index() - 1)), { when: 'notEditing' }));
    cleanup(
      keymap.bind('down', () => index.set(Math.min(items.length - 1, index() + 1)), {
        when: 'notEditing',
      }),
    );
    cleanup(keymap.bind('enter', () => activated.set(items[index()]!), { when: 'notEditing' }));
  });
  return (
    <View
      testID="alpha-plugin-page"
      ref={(node) => {
        root = node;
      }}
      focusable
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
    >
      <Text>Alpha plugin preferences</Text>
      <Button accessibilityLabel="Focus Alpha plugin" onPress={() => root?.focus()}>
        <Text>Focus Alpha plugin</Text>
      </Button>
      <Text>{`plugin:${items[index()]}:${activated()}:${focused() ? 'focused' : 'idle'}`}</Text>
    </View>
  );
}

function Fixture() {
  const names = ['Alpha', 'Beta', 'Gamma'] as const;
  const allTools = names.map(
    (name) =>
      ({
        key: name,
        id: name,
        declaration: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        instance: {
          instance: [name],
          package: { id: name, revision: `sha256-${name}` },
          path: [name],
          presentation: { displayName: name, description: '' },
        },
      }) as unknown as UiContributionRef,
  );
  const alphaSettings = {
    key: 'AlphaSettings',
    id: 'AlphaSettings',
    declaration: { kind: 'settings', title: { fallback: 'Alpha' } },
    instance: allTools[0]!.instance,
  } as unknown as UiContributionRef;

  const disabled = signal<ReadonlySet<string>>(new Set());
  const loaded = signal(true);
  let revision = 1;
  const watchers = new Set<(source: DeploymentRef) => void>();
  const currentSource = (): DeploymentRef => ({
    stateDomain: 'fixture',
    deployment: 'quick-settings',
    revision,
  });
  const notifyWatchers = () => {
    revision += 1;
    const source = currentSource();
    for (const emit of watchers) emit(source);
  };
  const managedInstances = (): ManagedInstance[] =>
    loaded()
      ? names.map((name) => ({
          instance: [name],
          path: [name],
          package: { id: name, revision: `sha256-${name}` },
          presentation: { displayName: name, description: '' },
          usePackage: 'ui',
          structural: false,
          disabled: disabled().has(name),
          parentDisabled: false,
          desktopCapabilities: [],
          contributions: {
            [name]: { kind: 'view', contract: 'maka.quick-launcher.tool' },
          },
        }))
      : [];
  const deployment: QuickToolsDeployment = {
    instances: async () => ({
      source: currentSource(),
      instances: managedInstances(),
    }),
    setEnabled: async (input) => {
      if (input.expectedRevision !== revision) {
        return { status: 'conflict', currentRevision: revision };
      }
      const next = new Set(disabled());
      for (const target of [input.instance, ...(input.related ?? [])]) {
        const name = target[0];
        if (!name) continue;
        if (input.enabled) next.delete(name);
        else next.add(name);
      }
      disabled.set(next);
      notifyWatchers();
      return { status: 'committed', value: currentSource() };
    },
    watch: async () => {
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
  };

  cleanup(
    keymap.bind(
      'f7',
      () => {
        loaded.set(!loaded());
        notifyWatchers();
      },
      { when: 'always' },
    ),
  );
  // Simulates toggling Beta from Settings › Plugins via Deployment.
  cleanup(
    keymap.bind(
      'f6',
      () => {
        const next = new Set(disabled());
        if (next.has('Beta')) next.delete('Beta');
        else next.add('Beta');
        disabled.set(next);
        notifyWatchers();
      },
      { when: 'always' },
    ),
  );

  const runtime = {
    settings: () => (loaded() && !disabled().has('Alpha') ? [alphaSettings] : []),
    contributions: () => (loaded() ? allTools.filter((tool) => !disabled().has(tool.key)) : []),
    render: () => <AlphaPluginPage />,
  } as unknown as QuickTools['runtime'];

  const base = createQuickTools(runtime, deployment);
  base.setEnabled(true);
  base.handles.set(
    new Map<string, QuickToolHandle>(
      allTools.map((tool) => [
        tool.key,
        {
          items: () => [],
          entries: () =>
            ['One', 'Two'].map((id) => ({
              id,
              icon: 'app' as const,
              title: tool.key + ' ' + id,
              keywords: [id],
            })),
        },
      ]),
    ),
  );
  const quick: QuickTools = {
    ...base,
    enabled: () => true,
  };
  const launcher = signal(false);
  const questionOpen = signal(false);
  const question = createQuickQuestion(async () => 'fixture');
  const outcome = signal('');
  cleanup(keymap.bind('f9', () => questionOpen.set(true), { when: 'always' }));
  const route: Parameters<typeof Launcher>[0]['page'] = signal(null);
  const query = signal('');
  const selection: Parameters<typeof Launcher>[0]['selection'] = signal(null);
  const scope = signal<ReturnType<Parameters<typeof Launcher>[0]['scope']>>(null);
  let previous = { query: '', selection: selection() };
  cleanup(keymap.bind('f8', () => launcher.set(true), { when: 'always' }));
  let page: SettingsPageNavigation;
  cleanup(
    keymap.bind(
      'escape',
      () => {
        if (!launcher() && !questionOpen()) page.back();
      },
      { when: 'notEditing' },
    ),
  );
  return (
    <View style={{ flex: 1 }}>
      <If
        when={!questionOpen()}
        else={
          <QuickQuestionPanel
            question={question}
            promoting={() => false}
            promote={() => {
              outcome.set('Promoted');
              questionOpen.set(false);
            }}
            back={() => {
              outcome.set('Returned');
              questionOpen.set(false);
            }}
          />
        }
      >
        <If
          when={!launcher()}
          else={
            <Launcher
              commandHeld={() => false}
              quick={quick}
              focused={() => false}
              overlay={signal(false)}
              query={query}
              page={route}
              selection={selection}
              scope={scope}
              history={() => ['older', 'remembered']}
              remember={() => {}}
              listenOnOpen={signal(null)}
              failure={signal(null)}
              enter={(entry, text) =>
                batch(() => {
                  previous = { query: query(), selection: selection() };
                  scope.set(entry);
                  query.set(text);
                  selection.set(null);
                })
              }
              leave={() =>
                batch(() => {
                  scope.set(null);
                  query.set(previous.query);
                  selection.set(previous.selection);
                })
              }
              usage={{
                loaded: () => true,
                current: () => ({}),
                failure: () => null,
                record: () => {},
              }}
            />
          }
        >
          <QuickToolsSettings
            quick={quick}
            input={{
              settings: {
                attach(value) {
                  page = value;
                  return () => {};
                },
              },
            }}
          />
        </If>
      </If>
      <Text>{outcome()}</Text>
      <Text>{query()}</Text>
      <Text>{quick.commands.choice('Beta/Beta/Two')?.alias}</Text>
      <Text>{quick.commands.choice('Alpha/Alpha/Two')?.alias}</Text>
      <Text>{`disabled:${[...disabled()].sort().join(',')}`}</Text>
      <Text>{selection()?.key ?? ''}</Text>
    </View>
  );
}
mount(() => <Fixture />);
