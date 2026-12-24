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

import { cleanup, host as events, keymap, mount, signal, Text, View } from 'nsh';
import { currentLocale } from '../../app/locale';
import { HostProvider, type Host } from '../../app/host';
import { ModelSelect } from '../../app/ModelSelect';

import {
  backendName,
  selectionForChoice,
  type ModelBackend,
  type ModelChoice,
  type ModelDetails,
} from '../../app/modelSelection';
import { message } from '../../app/text';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

const CHOICES: ModelChoice[] = [
  {
    label: 'Reasoning model',
    sourceName: 'OpenAI',
    selection: { kind: 'model', connectionId: 'openai', modelId: 'o4-mini', thinkingLevel: null },
    thinkingLevels: ['low', 'medium', 'high'],
    defaultThinkingLevel: 'medium',
  },
  {
    label: 'Plain model',
    sourceName: 'DeepSeek',
    selection: {
      kind: 'model',
      connectionId: 'deepseek',
      modelId: 'deepseek-chat',
      thinkingLevel: null,
    },
    thinkingLevels: [],
    defaultThinkingLevel: null,
  },
  {
    label: 'Sol',
    sourceName: 'ChatGPT',
    selection: { kind: 'model', connectionId: 'sub', modelId: 'sol' },
    thinkingLevels: ['high'],
    defaultThinkingLevel: null,
    serviceTiers: [
      { id: 'priority', name: 'Fast' },
      { id: 'ultrafast', name: 'Ultrafast' },
    ],
  },
  {
    label: 'Claude Sonnet',
    sourceName: 'Claude Code',
    selection: {
      kind: 'executor',
      selection: {
        executor: 'external',
        settings: { runtime: 'claude-code', model: 'sonnet', thinkingLevel: null },
      },
    },
    thinkingLevels: ['low', 'high'],
    defaultThinkingLevel: null,
  },
];

mount(() => {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const backend = signal<ModelBackend | null>(null);
  const instance = signal<number | null>(null);
  const searches = signal<string[]>([]);
  const passthroughKeys = signal<string[]>([]);
  const managed = signal(0);
  let serial = 0;
  let catalog = CHOICES;
  const policy = signal(CHOICES);
  let holdRefresh = false;
  let publication = 0;
  let refreshing = true;
  let watchFailed = false;
  const readers = new Set<() => void>();
  cleanup(
    events.on('fixture.publish', (value: any) => {
      if (value.choices) catalog = value.choices;
      holdRefresh = value.holdRefresh ?? false;
      refreshing = value.refreshing ?? false;
      watchFailed = value.watchFailed ?? false;
      publication += 1;
      for (const notify of readers) notify();
    }),
  );
  cleanup(events.on('fixture.backend', (value: ModelBackend) => backend.set(value)));
  let holdSaves = false;
  let releaseSave: (() => void) | null = null;

  cleanup(
    keymap.bind(
      {
        left: () => passthroughKeys.set([...passthroughKeys(), 'left']),
        right: () => passthroughKeys.set([...passthroughKeys(), 'right']),
        f6: () => {
          holdSaves = true;
        },
        f7: () => {
          holdSaves = false;
          const finish = releaseSave;
          releaseSave = null;
          finish?.();
        },
      },
      { when: 'always' },
    ),
  );

  const details = (): ModelDetails => {
    const current = backend();
    if (!current) return { kind: 'unavailable', message: message('Choose model') };
    const found = policy().find((item) => selectionForChoice(current, item));
    return found
      ? { kind: 'ready', choice: found }
      : {
          kind: 'unavailable',
          message: message('The saved model policy is unavailable. Its selection is preserved.'),
        };
  };

  const host = {
    subscribe: async () => {
      let read = -1;
      let closed = false;
      let notify: (() => void) | null = null;
      return {
        next: async () => {
          if (read === publication && !closed)
            await new Promise<void>((resolve) => {
              notify = resolve;
              readers.add(resolve);
            });
          if (notify) readers.delete(notify);
          notify = null;
          if (closed) return null;
          if (watchFailed) throw new Error('Model stream disconnected');
          read = publication;
          return {
            kind: 'ready',
            revision: `r${publication}`,
            choices: catalog,
            next: null,
            refreshing,
          };
        },
        close: async () => {
          closed = true;
          notify?.();
        },
      };
    },
    query: async (_endpoint: string, method: string, input: any) => {
      if (method === 'models') {
        if (input.kind === 'start') searches.set([...searches(), input.query]);
        const q = String(input?.query ?? '')
          .trim()
          .toLowerCase();
        const filtered = catalog.filter(
          (item) =>
            !q || item.label.toLowerCase().includes(q) || item.sourceName.toLowerCase().includes(q),
        );
        return {
          kind: 'ready',
          revision: `r${publication}`,
          next: null,
          choices: filtered,
          refreshing,
        };
      }
      throw new Error(method);
    },
  } as unknown as Host;

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, justifyContent: 'flex-end', padding: 16, gap: 8 }}>
        <Text>{`Searches:${JSON.stringify(searches())}`}</Text>
        <Text>{`Keys:${JSON.stringify(passthroughKeys())}`}</Text>
        <Text>{managed() > 0 ? `Managed:${managed()}` : 'Idle'}</Text>
        <Text>{backend() ? `Selected:${backendName(backend()!)}` : 'No selection'}</Text>
        <ModelSelect
          owner={{
            sessionId: 's1',
            backend,
            modelDetails: details,
            refreshModel: async () => {
              if (holdRefresh) {
                holdRefresh = false;
                await new Promise<void>((resolve) => {
                  const unsubscribe = events.on('fixture.resolveRefresh', () => {
                    unsubscribe();
                    resolve();
                  });
                });
              }
              policy.set(catalog);
            },
          }}
          instance={instance}
          current={() => true}
          toggle={() => instance.set(instance() === null ? ++serial : null)}
          close={(expected) => {
            if (instance() !== expected) return false;
            instance.set(null);
            return true;
          }}
          select={async (_expected, next) => {
            if (holdSaves) {
              await new Promise<void>((resolve) => {
                releaseSave = resolve;
              });
            }
            backend.set(next);
            if (events.available()) await events.call('fixture.outcome', { backend: next });
          }}
          manage={({ instance: expected }) => {
            if (instance() !== expected) return;
            instance.set(null);
            managed.set(managed() + 1);
          }}
        />
      </View>
    </HostProvider>
  );
});
