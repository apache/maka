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
import { Button } from 'nsh/base';
import type {
  QuickItem,
  QuickPreview,
  QuickToolHandle,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import type { UiContributionRef } from '../../../../../packages/plugin-sdk/src/workbench';
import { createQuickTools, type QuickTools } from '../../app/QuickTools';
import { Launcher } from '../../app/QuickLauncher';
import { toolStoragePath, type ToolEntry } from '../../app/QuickCommands';

const LONG_PREVIEW_TEXT = Array.from(
  { length: 120 },
  (_, index) =>
    `PREVIEW_LINE_${String(index + 1).padStart(3, '0')}: Long clipboard entry text that must scroll inside the right preview pane instead of stretching Quick Launcher past the screen bottom.`,
).join('\n');

function makeTool(): UiContributionRef {
  return {
    key: 'clipboard/history',
    id: 'history',
    declaration: { kind: 'view', contract: 'maka.quick-launcher.tool' },
    instance: {
      instance: ['clipboard-history'],
      package: { id: 'maka.clipboard-history', revision: 'sha256-clipboard' },
      path: ['clipboard-history'],
      presentation: { displayName: 'Clipboard History', description: '' },
    },
  } as unknown as UiContributionRef;
}

function Fixture() {
  const tool = makeTool();
  const entry = {
    id: 'history',
    title: 'Clipboard History',
    icon: 'clipboard' as const,
    keywords: ['clip'],
    placeholder: 'Search clipboard…',
  };
  const scopedEntry: ToolEntry = {
    key: `${toolStoragePath(tool)}/${entry.id}`,
    tool,
    entry,
  };

  const query = signal('');
  const selection: Parameters<typeof Launcher>[0]['selection'] = signal(null);
  const scope = signal<ToolEntry | null>(scopedEntry);
  const page: Parameters<typeof Launcher>[0]['page'] = signal(null);
  const failure = signal<string | null>(null);

  const runtime = {
    settings: () => [],
    contributions: () => [tool],
    render: () => null,
  } as unknown as QuickTools['runtime'];

  const base = createQuickTools(runtime);
  base.setEnabled(true);

  const items: readonly QuickItem[] = [
    {
      id: 'long-text',
      title: 'Long Clipboard Entry',
      detail: '120 lines',
      icon: 'clipboard',
      source: '',
      action: 'Copy',
      match: 0,
      run: () => {},
      actions: [
        {
          title: 'Delete Entry',
          confirm: 'Delete this clipboard entry permanently? This cannot be undone.',
          run: () => {},
        },
      ],
    },
    {
      id: 'short-text',
      title: 'Short Note',
      detail: '1 line',
      icon: 'clipboard',
      source: '',
      action: 'Copy',
      match: 1,
      run: () => {},
    },
  ];

  const handle: QuickToolHandle = {
    entries: () => [entry],
    items: () => items,
    preview: (id: string): QuickPreview | undefined =>
      id === 'long-text'
        ? {
            text: LONG_PREVIEW_TEXT,
            fields: [
              { label: 'Clipboard format', value: 'Clipboard text' },
              { label: 'Copied at', value: '2026-12-19 23:00' },
            ],
          }
        : {
            text: 'Short preview',
            fields: [{ label: 'Clipboard format', value: 'Clipboard text' }],
          },
  };
  base.handles.set(new Map([[tool.key, handle]]));

  const enterScope = (item: ToolEntry, text: string) =>
    batch(() => {
      scope.set(item);
      query.set(text);
      selection.set(null);
    });

  const leaveScope = () =>
    batch(() => {
      scope.set(null);
      query.set('');
      selection.set(null);
    });

  const quick: QuickTools = { ...base, enabled: () => true };

  return (
    <View style={{ width: 680, alignItems: 'stretch', gap: 16 }}>
      <Launcher
        commandHeld={() => false}
        quick={quick}
        focused={() => true}
        overlay={signal(false)}
        query={query}
        page={page}
        selection={selection}
        scope={scope}
        failure={failure}
        listenOnOpen={signal(null)}
        history={() => []}
        remember={() => {}}
        usage={{
          current: () => ({}),
          loaded: () => true,
          record: () => {},
          failure: () => null,
        }}
        enter={enterScope}
        leave={leaveScope}
      />
      <Button
        testID="trigger-problem"
        onPress={() =>
          failure.set(
            'Could not refresh clipboard history: network timeout while syncing cloud backup. Please retry shortly.',
          )
        }
      >
        <Text>Trigger problem</Text>
      </Button>
    </View>
  );
}

mount(() => <Fixture />);
