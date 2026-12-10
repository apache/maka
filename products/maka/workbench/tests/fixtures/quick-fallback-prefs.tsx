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

import { batch, mount, signal, Storage, Text, View } from 'nsh';
import type {
  QuickFallback,
  QuickToolHandle,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import { createQuickTools, QuickToolsSettings, type QuickTools } from '../../app/QuickTools';
import { Launcher } from '../../app/QuickLauncher';
import { FALLBACK_PREFS_STORAGE_KEY } from '../../app/quick-fallbacks';
import { Button } from '../../app/ui';

function makeTool(
  key: string,
  id: string,
  packageId: string,
  instancePath: readonly string[],
  displayName: string,
): UiContributionRef {
  return {
    key,
    id,
    declaration: { kind: 'view', contract: 'maka.quick-launcher.tool' },
    instance: {
      instance: [...instancePath],
      package: { id: packageId, revision: `sha256-${key}` },
      path: [...instancePath],
      presentation: { displayName, description: '' },
    },
  } as unknown as UiContributionRef;
}

function Fixture() {
  const chatTool = makeTool(
    'ui-chat/tool',
    'tool',
    'maka.quick-chat',
    ['550e8400-e29b-41d4-a716-446655440000'],
    'Quick Chat',
  );
  const linksTool = makeTool(
    'ui-links/links',
    'links',
    'maka.quick-library',
    ['9f8c7b6a-1234-4321-8888-111122223333'],
    'Quick Links',
  );
  const qaTool = makeTool(
    'ui-qa/tool',
    'tool',
    'maka.quick-qa',
    ['11112222-3333-4444-5555-666677778888'],
    'Quick Q&A',
  );
  const allTools = [linksTool, qaTool, chatTool];

  const query = signal('rust');
  const selection: Parameters<typeof Launcher>[0]['selection'] = signal(null);
  const scope = signal<ReturnType<Parameters<typeof Launcher>[0]['scope']>>(null);
  const page: Parameters<typeof Launcher>[0]['page'] = signal(null);
  const triggered = signal('none');
  const storedRaw = signal('unread');
  const view = signal<'settings' | 'launcher'>('launcher');

  const runtime = {
    settings: () => [],
    contributions: () => allTools,
    render: () => null,
  } as unknown as QuickTools['runtime'];

  const base = createQuickTools(runtime);
  base.setEnabled(true);
  base.handles.set(
    new Map<string, QuickToolHandle>([
      [
        chatTool.key,
        {
          entries: () => [
            {
              id: 'bot',
              icon: 'maka',
              title: 'Maka Bot',
              keywords: ['bot'],
            },
          ],
          items: () => [],
          fallbacks: (): readonly QuickFallback[] => [
            {
              id: 'ask-maka',
              title: 'Ask Maka',
              placement: 'row',
              run: (text) => triggered.set(`ask-maka:${text}`),
            },
          ],
        },
      ],
      [
        linksTool.key,
        {
          entries: () => [
            {
              id: 'links',
              icon: 'link',
              title: 'Quick Links',
              keywords: ['links'],
            },
          ],
          items: () => [],
          fallbacks: (text): readonly QuickFallback[] => [
            {
              id: 'google',
              title: 'Google',
              icon: 'link',
              detail: `google.com/search?q=${text}`,
              placement: 'row',
              run: (value) => triggered.set(`google:${value}`),
            },
            {
              id: 'github',
              title: 'GitHub',
              icon: 'link',
              detail: `github.com/search?q=${text}`,
              placement: 'row',
              run: (value) => triggered.set(`github:${value}`),
            },
          ],
        },
      ],
      [
        qaTool.key,
        {
          entries: () => [
            {
              id: 'history',
              icon: 'maka',
              title: 'Quick Q&A',
              keywords: ['qa'],
            },
          ],
          items: () => [],
          fallbacks: (): readonly QuickFallback[] => [
            {
              id: 'quick-question',
              title: 'Quick question',
              shortcut: 'mod+enter',
              run: (text) => triggered.set(`quick-qa:${text}`),
            },
          ],
        },
      ],
    ]),
  );

  const quick: QuickTools = {
    ...base,
    enabled: () => true,
  };

  return (
    <View style={{ flex: 1 }}>
      <View style={{ flexDirection: 'row', gap: 8, padding: 8 }}>
        <Button accessibilityLabel="Show settings" onPress={() => view.set('settings')}>
          <Text>Show settings</Text>
        </Button>
        <Button
          accessibilityLabel="Show launcher"
          onPress={() => {
            selection.set(null);
            view.set('launcher');
          }}
        >
          <Text>Show launcher</Text>
        </Button>
        <Button accessibilityLabel="Clear triggered" onPress={() => triggered.set('none')}>
          <Text>Clear triggered</Text>
        </Button>
        <Button
          accessibilityLabel="Read storage"
          onPress={() => {
            void Storage.getItem(FALLBACK_PREFS_STORAGE_KEY).then((raw) => {
              storedRaw.set(raw ?? 'null');
            });
          }}
        >
          <Text>Read storage</Text>
        </Button>
      </View>
      <Text>{`triggered:${triggered()}`}</Text>
      <Text>{`stored:${storedRaw()}`}</Text>
      <View style={{ flex: 1, minHeight: 0 }}>
        <If
          when={view() === 'launcher'}
          else={<QuickToolsSettings quick={quick} input={undefined} />}
        >
          <Launcher
            commandHeld={() => false}
            quick={quick}
            focused={() => true}
            overlay={signal(false)}
            query={query}
            page={page}
            selection={selection}
            scope={scope}
            history={() => []}
            remember={() => {}}
            listenOnOpen={signal(null)}
            failure={signal(null)}
            enter={(entry, text) =>
              batch(() => {
                scope.set(entry);
                query.set(text);
                selection.set(null);
              })
            }
            leave={() => scope.set(null)}
            usage={{
              loaded: () => true,
              current: () => ({}),
              failure: () => null,
              record: () => {},
            }}
          />
        </If>
      </View>
    </View>
  );
}

mount(() => <Fixture />);
