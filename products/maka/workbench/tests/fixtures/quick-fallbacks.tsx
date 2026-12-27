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

import { batch, mount, signal, Text, View } from 'nsh';
import type {
  QuickFallback,
  QuickItem,
  QuickToolHandle,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import { createQuickTools, type QuickTools } from '../../app/QuickTools';
import { Launcher } from '../../app/QuickLauncher';

function makeTool(
  key: string,
  id: string,
  instancePath: readonly string[],
  displayName: string,
): UiContributionRef {
  return {
    key,
    id,
    declaration: { kind: 'view', contract: 'maka.quick-launcher.tool' },
    instance: {
      instance: [...instancePath],
      package: { id: `fixture.${instancePath.join('.')}`, revision: `sha256-${key}` },
      path: [...instancePath],
      presentation: { displayName, description: '' },
    },
  } as unknown as UiContributionRef;
}

function Fixture() {
  const chatTool = makeTool('ui-1/tool', 'tool', ['quick-chat-ui'], 'Quick Chat');
  const searchTool = makeTool('ui-2/tool', 'tool', ['web-search-ui'], 'Web Search');
  const qaTool = makeTool('ui-3/tool', 'tool', ['quick-qa-ui'], 'Quick Q&A');
  const allTools = [chatTool, searchTool, qaTool];

  const query = signal('');
  const selection: Parameters<typeof Launcher>[0]['selection'] = signal(null);
  const scope = signal<ReturnType<Parameters<typeof Launcher>[0]['scope']>>(null);
  const page: Parameters<typeof Launcher>[0]['page'] = signal(null);
  const triggered = signal('none');
  const remembered = signal<string[]>([]);
  let previous = { query: '', selection: selection() };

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
              id: 'baka',
              icon: 'maka',
              title: 'Maka Baka',
              keywords: ['baka'],
              run: () => triggered.set('entry:baka'),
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
        searchTool.key,
        {
          entries: () => [
            {
              id: 'notes',
              icon: 'note',
              title: 'Notes',
              keywords: ['notes'],
            },
          ],
          items: (): readonly QuickItem[] => {
            const text = query().trim().toLowerCase();
            if (!text.includes('alpha')) return [];
            return [
              {
                id: 'note-alpha',
                title: 'Alpha Note',
                icon: 'note',
                source: 'Notes',
                action: 'Open',
                match: 0,
                run: () => triggered.set('item:alpha'),
              },
            ];
          },
          fallbacks: (text): readonly QuickFallback[] => [
            {
              id: 'google',
              title: 'Search Google',
              icon: 'link',
              detail: `https://www.google.com/search?q=${encodeURIComponent(text)}&extra=${'longsegment'.repeat(12)}`,
              placement: 'row',
              run: (value) => triggered.set(`google:${value}`),
            },
            {
              id: 'docs',
              title: 'Search Docs',
              icon: 'file',
              detail: `docs.example.com/search?q=${text}`,
              placement: 'row',
              run: (value) => triggered.set(`docs:${value}`),
            },
            {
              id: 'google',
              title: 'Duplicate Google',
              icon: 'link',
              placement: 'row',
              run: () => triggered.set('duplicate'),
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
        remember={(value) => remembered.set([...remembered(), value])}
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
      <Text>{`selected:${selection()?.key ?? 'none'}`}</Text>
      <Text>{`triggered:${triggered()}`}</Text>
      <Text>{`scoped:${scope()?.entry.id ?? 'none'}`}</Text>
      <Text>{`remembered:${remembered().join('|')}`}</Text>
    </View>
  );
}

mount(() => <Fixture />);
