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
import type { SettingsPageNavigation } from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import { createQuickTools, QuickToolsSettings, type QuickTools } from '../../app/QuickTools';
import { QuickQuestionPanel } from '../../../../../plugins/application/quick-qa/ui/panel';
import { createQuickQuestion } from '../../../../../plugins/application/quick-qa/ui/store';
import { Launcher } from '../../app/QuickLauncher';
import { createCommands } from '../../app/QuickCommands';
import { Button } from '../../app/ui';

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
  const tools = ['Alpha', 'Beta', 'Gamma'].map(
    (key) =>
      ({ key, id: key, instance: { package: { id: key }, path: [key] } }) as UiContributionRef,
  );
  const entries = tools.flatMap((tool) =>
    ['One', 'Two'].map((id) => ({
      key: tool.key + id,
      tool,
      entry: { id, icon: 'app' as const, title: tool.key + ' ' + id, keywords: [id] },
    })),
  );
  const commands = createCommands(() => false);
  const disabled = signal<ReadonlySet<string>>(new Set());
  const loaded = signal(true);
  cleanup(keymap.bind('f7', () => loaded.set(!loaded()), { when: 'always' }));
  const quick: QuickTools = {
    ...createQuickTools({
      settings: () => [],
      contributions: () => (loaded() ? tools : []),
    } as unknown as QuickTools['runtime']),
    tools: () => (loaded() ? tools : []),
    entries: () => entries,
    title: (t) => t.key,
    configurable: () => true,
    enabled: () => true,
    failure: () => null,
    page: (tool) => (tool.key === 'Alpha' ? tool : undefined),
    runtime: {
      render: () => <AlphaPluginPage />,
    } as unknown as QuickTools['runtime'],
    handles: signal(new Map()),
    toolEnabled: (tool) => !disabled().has(tool.key),
    toggleTool: (tool) => {
      const next = new Set(disabled());
      if (next.has(tool.key)) next.delete(tool.key);
      else next.add(tool.key);
      disabled.set(next);
    },
    ready: () => true,
    attached: () => [],
    commands,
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
              askBot={() => {}}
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
      <Text>{commands.choice('BetaTwo')?.alias}</Text>
      <Text>{commands.choice('AlphaTwo')?.alias}</Text>
      <Text>{`disabled:${[...disabled()].sort().join(',')}`}</Text>
      <Text>{selection()?.key ?? ''}</Text>
    </View>
  );
}
mount(() => <Fixture />);
