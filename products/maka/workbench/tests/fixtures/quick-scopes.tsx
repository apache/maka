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

import { batch, mount, signal, Storage, Text, View, type JSX } from 'nsh';
import type {
  QuickItem,
  QuickToolHandle,
  QuickToolInput,
} from '../../../../../packages/plugin-sdk/src/workbench-views';
import type {
  UiContributionRef,
  UiEmbeddedViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench';
import { createQuickTools, type QuickTools } from '../../app/QuickTools';
import { Launcher } from '../../app/QuickLauncher';
import { errorText } from '../../app/text';
import { inlineScopeKeywords } from '../../app/quick-scope';
import { toolStoragePath, type ToolEntry } from '../../app/QuickCommands';
import { activate as activateLibrary } from '../../../../../plugins/application/quick-library/ui';
import { activate as activateCalculator } from '../../../../../plugins/application/calculator/ui';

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
      package: { id: `maka.${instancePath[0]}`, revision: `sha256-${key}` },
      path: [...instancePath],
      presentation: { displayName, description: '' },
    },
  } as unknown as UiContributionRef;
}

const INITIAL_LIBRARY = [
  {
    id: 'tpl-google',
    kind: 'link',
    name: 'Google',
    value: 'https://www.google.com/search?q={query}',
  },
  {
    id: 'tpl-go',
    kind: 'link',
    name: 'Go',
    value: 'https://pkg.go.dev/search?q={query}',
    alias: 'gopkg',
  },
];

function Fixture() {
  const ready = signal(false);
  const linkTool = makeTool('links/links', 'links', ['quick-library-ui'], 'Quick Links');
  const calcTool = makeTool('calc/tool', 'tool', ['calculator-ui'], 'Calculator');
  const jiraTool = makeTool('jira/tool', 'tool', ['jira-ui'], 'Jira');
  const allTools = [linkTool, calcTool, jiraTool];

  const query = signal('');
  const failure: Parameters<typeof Launcher>[0]['failure'] = signal(null);
  const selection: Parameters<typeof Launcher>[0]['selection'] = signal(null);
  const scope = signal<ToolEntry | null>(null);
  const page: Parameters<typeof Launcher>[0]['page'] = signal(null);
  const jiraSeenQuery = signal('');
  let previous = { query: '', selection: selection() };

  const runtime = {
    settings: () => [],
    contributions: () => allTools,
    render: () => null,
  } as unknown as QuickTools['runtime'];

  const base = createQuickTools(runtime);
  base.setEnabled(true);

  const makeToolInput = (tool: UiContributionRef): QuickToolInput => ({
    startDictation: async () => {},
    open: () => {},
    openSettings: () => {},
    openPanel: () => false,
    openSession: async () => false,
    openStageUri: async () => false,
    currentSession: () => null,
    visible: () => true,
    activeEntry: () => (scope()?.tool.key === tool.key ? scope()!.entry.id : null),
    openSystemPermissions: () => {},
    enter(id, text) {
      const handle = base.handles().get(tool.key);
      if (!handle) return;
      const entry = handle.entries().find((item) => item.id === id);
      if (entry) {
        enterScope({ key: `${toolStoragePath(tool)}/${entry.id}`, tool, entry }, text);
        return;
      }
      const inline = (handle.scopes?.() ?? []).find((item) => item.id === id);
      if (inline) {
        enterScope(
          {
            key: `${toolStoragePath(tool)}/${inline.id}`,
            tool,
            entry: {
              id: inline.id,
              title: inline.title,
              icon: inline.icon,
              keywords: inlineScopeKeywords(inline),
            },
          },
          text,
        );
      }
    },
    query: () => {
      const entered = scope();
      if (!entered) return query();
      if (entered.tool.key !== tool.key) return '';
      const lead = entered.entry.keywords[0];
      return lead ? `${lead} ${query()}` : query();
    },
    close: () => leaveScope(),
    report: (reason) => failure.set(errorText(reason, 'Could not run {tool}.', { tool: tool.id })),
    attach: (handle: QuickToolHandle) => {
      base.handles.set(new Map(base.handles()).set(tool.key, handle));
    },
  });

  const enterScope = (item: ToolEntry, text: string) =>
    batch(() => {
      previous = { query: query(), selection: selection() };
      scope.set(item);
      query.set(text);
      selection.set(null);
    });

  const leaveScope = () =>
    batch(() => {
      scope.set(null);
      query.set(previous.query);
      selection.set(previous.selection);
    });

  // Register a minimal alias-only inline scope (no `triggers` field) to verify SDK contract wiring.
  const jiraInput = makeToolInput(jiraTool);
  jiraInput.attach({
    entries: () => [],
    scopes: () => [{ id: 'jira-search', title: 'Jira', icon: 'link', alias: 'j' }],
    items: (): readonly QuickItem[] => {
      if (jiraInput.activeEntry() !== 'jira-search') return [];
      const raw = jiraInput.query();
      jiraSeenQuery.set(raw);
      const term = raw.replace(/^j\s+/i, '').trim();
      if (!term) return [];
      return [
        {
          id: 'jira-hit',
          title: `Jira: ${term}`,
          icon: 'link',
          source: '',
          action: 'Open',
          match: 0,
          run: () => {},
        },
      ];
    },
  });

  let mountedPlugins: JSX.Element[] = [];
  void Storage.setItem('maka.quick-library.items', JSON.stringify(INITIAL_LIBRARY)).then(() => {
    const libraryExports = activateLibrary({} as never).exports as Record<
      string,
      { render(props: UiEmbeddedViewProps<QuickToolInput, JSX.Element>): JSX.Element }
    >;
    const calcExports = activateCalculator({} as never).exports as Record<
      string,
      { render(props: UiEmbeddedViewProps<QuickToolInput, JSX.Element>): JSX.Element }
    >;
    mountedPlugins = [
      libraryExports.links!.render({ input: makeToolInput(linkTool) } as never),
      calcExports.tool!.render({ input: makeToolInput(calcTool) } as never),
    ];
    ready.set(true);
  });

  const quick: QuickTools = { ...base, enabled: () => true };

  return (
    <View style={{ flex: 1 }}>
      <If when={ready()}>
        {mountedPlugins}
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
      </If>
      <Text>{`ready:${ready() ? 'yes' : 'no'}`}</Text>
      <Text>{`scoped:${scope()?.entry.id ?? 'none'}`}</Text>
      <Text>{`jira_query:${jiraSeenQuery()}`}</Text>
    </View>
  );
}

mount(() => <Fixture />);
