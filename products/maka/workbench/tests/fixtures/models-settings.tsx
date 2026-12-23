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

import { cleanup, keymap, mount, signal, Text, View, type JSX } from 'nsh';
import type {
  UiContext,
  UiHost,
  UiViewProps,
} from '../../../../../packages/plugin-sdk/src/workbench';
import type { SettingsViewInput } from '../../../../../packages/plugin-sdk/src/workbench-views';
import { activate } from '../../../../../plugins/settings/settings/ui';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');
  const provider = {
    entryId: 'maka.openai',
    name: 'openai',
    packageId: 'maka.openai',
    scope: 'profile',
  };
  const definition = {
    identity: provider,
    descriptor: {
      label: 'OpenAI',
      anonymous: false,
      customEndpoint: true,
      discovery: true,
      configurationDefaults: { baseUrl: 'https://api.openai.com/v1' },
      authentication: [{ id: 'api-key', interactive: false, label: 'API key' }],
    },
  };
  let revision = 1;
  let catalogRevision = 1;
  const discoveredModelIds = ['gpt-4.1', 'gpt-4.1-mini'];
  let enabledModelIds = [...discoveredModelIds];
  let modelOverrides: Record<string, Record<string, unknown>> = {};
  const basis = () => ({ connectionId: 'openai', revision });
  let sourceRevision = 1;
  const sourceRef = () => ({
    stateDomain: 'profile',
    deployment: 'root',
    revision: sourceRevision,
  });
  const externalRuntimes = [
    { id: 'codex' as const, name: 'Codex', enabled: true, usageLimits: false },
    { id: 'claude' as const, name: 'Claude Code', enabled: false, usageLimits: false },
    { id: 'antigravity' as const, name: 'Antigravity', enabled: false, usageLimits: false },
  ];
  const externalStatuses = [
    {
      id: 'codex',
      installation: { kind: 'available' as const, version: '0.42.0' },
      authentication: { kind: 'authenticated' as const, source: 'cli' },
      models: { kind: 'ready' as const, count: 5 },
    },
    {
      id: 'claude',
      installation: { kind: 'available' as const, version: '1.0.0' },
      authentication: { kind: 'authenticated' as const, source: 'cli' },
      models: { kind: 'ready' as const, count: 3 },
    },
  ];
  let holdExternal = true;
  let holdProvider = false;
  let failExternal = false;
  let failConnections = false;
  let failProviders = false;
  let conflictBatch = false;
  let catalogMode = false;
  let releaseExternal: (() => void) | null = null;
  let releaseProvider: (() => void) | null = null;
  const catalogProviders =
    'chatgpt|ChatGPT Subscription|i|maka.codex;anthropic|Anthropic;openai|OpenAI;google|Google Gemini;deepseek|DeepSeek;openrouter|OpenRouter;openai-compatible|Chat Completions|c;openai-responses-compatible|Responses|c;anthropic-compatible|Anthropic Messages|c;ollama|Ollama;ollama-cloud|Ollama Cloud;alibaba|Alibaba;alibaba-cn|Alibaba (China);alibaba-coding-plan|Alibaba Coding Plan;alibaba-coding-plan-cn|Alibaba Coding Plan (China);MiniMax|MiniMax;MiniMax-cn|MiniMax 中国站;mistral|Mistral;acme-sso|Acme SSO|i|acme.plugin;acme-relay|Acme Relay|c|acme.plugin'
      .split(';')
      .map((row) => {
        const [name, label, f = '', pkg = 'maka.providers'] = row.split('|');
        const i = f.includes('i');
        const identity = { packageId: pkg, entryId: pkg, scope: 'profile', name: name! };
        const authentication = [{ label: i ? `Sign in with ${label}` : 'API key', interactive: i }];
        return { identity, label: label!, customEndpoint: f.includes('c'), authentication };
      });

  const application = {
    pendingSettings: async () => [],
    refresh: async () => {},
    settingsMutation: async (endpoint: string, method: string, input: any) => {
      if (endpoint === 'settings' && method === 'update') {
        revision += 1;
        catalogRevision += 1;
        if (Array.isArray(input?.changes?.enabledModelIds)) {
          enabledModelIds = [...input.changes.enabledModelIds];
        }
        if (input?.changes?.modelOverrides && typeof input.changes.modelOverrides === 'object') {
          modelOverrides = { ...input.changes.modelOverrides };
        }
        return {
          operationId: `op-update-${revision}`,
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: { kind: 'committed', connection: basis() },
                },
              },
            },
          },
        };
      }
      if (endpoint !== 'management' || method !== 'configureBatch')
        throw new Error(`Unexpected mutation ${endpoint}.${method}`);
      if (!conflictBatch) {
        for (const edit of input?.edits ?? [])
          for (const ch of edit?.changes ?? []) {
            const rt = externalRuntimes.find((r) => r.id === ch?.path?.at(-1));
            if (rt && ch?.value?.kind === 'boolean') rt.enabled = ch.value.value;
          }
        sourceRevision += 1;
      }
      const status = conflictBatch ? 'conflict' : 'committed';
      const value = { status };
      const reply = {
        receipt: {
          kind: 'recorded',
          outcome: { kind: 'returned', result: { kind: 'success', value } },
        },
      };
      return { operationId: `op-${status}-${sourceRevision}`, reply };
    },
    async query(endpoint: string, method: string, input: any) {
      if (method === 'assistantPreferences') return { revision: 1, language: 'auto' };
      if (endpoint === 'management' && method === 'read')
        return { source: { reference: sourceRef() } };
      if (endpoint === 'agent' && method === 'externalAgents') {
        if (holdExternal) {
          await new Promise<void>((resolve) => {
            releaseExternal = resolve;
          });
        }
        if (failExternal) throw new Error('External runtime probe failed');
        return {
          target: {
            source: { stateDomain: 'profile', deployment: 'root', namespace: ['agent'] },
            path: ['externalAgents'],
          },
          configured: true,
          runtimes: externalRuntimes,
          state: input?.inspect
            ? { kind: 'enabled' as const }
            : { kind: 'ready' as const, runtimes: externalStatuses },
        };
      }
      if (method === 'connections') {
        if (failConnections) throw new Error('Connection catalog unavailable');
        if (catalogMode)
          return {
            kind: 'page',
            revision: catalogRevision,
            next: null,
            defaultTarget: null,
            connections: [],
          };
        return {
          kind: 'page',
          revision: catalogRevision,
          next: null,
          defaultTarget: { connectionId: 'openai', modelId: 'gpt-4.1' },
          connections: [
            {
              basis: basis(),
              name: 'OpenAI',
              slug: 'openai',
              provider,
              enabled: true,
              enabledModelCount: enabledModelIds.length,
              editable: true,
            },
          ],
        };
      }
      if (method === 'models') {
        if (catalogMode)
          return { kind: 'ready', revision: catalogRevision, next: null, choices: [] };
        const choice = (modelId: string) => ({
          selection: { connectionId: 'openai', modelId },
          connectionName: 'OpenAI',
          label: modelId,
          thinkingLevels: ['off', 'medium', 'high'],
          defaultThinkingLevel: 'medium',
          limits: { contextWindow: 128000, maxOutputTokens: 16384 },
        });
        return {
          kind: 'ready',
          revision: catalogRevision,
          next: null,
          choices: enabledModelIds.map(choice),
        };
      }
      if (method === 'providers') {
        if (failProviders) throw new Error('Provider registry unavailable');
        return { providers: catalogProviders, next: null };
      }
      if (method === 'provider') {
        if (holdProvider) await new Promise<void>((r) => (releaseProvider = r));
        const m = catalogProviders.find(
          (i) => i.identity.packageId === input.packageId && i.identity.name === input.name,
        );
        if (!m) return definition;
        const defaults = m.customEndpoint
          ? {}
          : { baseUrl: `https://${m.identity.name}.example.com/v1` };
        const authentication = m.authentication.map((i) => ({
          id: i.interactive ? 'oauth' : 'api-key',
          ...i,
        }));
        return {
          identity: m.identity,
          descriptor: {
            ...definition.descriptor,
            label: m.label,
            customEndpoint: m.customEndpoint,
            configurationDefaults: defaults,
            authentication,
          },
        };
      }
      if (method === 'connection')
        return {
          kind: 'ready',
          name: 'OpenAI',
          enabled: true,
          target: {
            ...basis(),
            slug: 'openai',
            provider,
            configuration: definition.descriptor.configurationDefaults,
          },
          editing: {
            discoveredModelIds,
            enabledModelIds,
            modelOverrides,
            requestBodyOverlay: null,
            lastTest: null,
          },
        };
      if (method === 'credentialStatus')
        return {
          kind: 'status',
          status: {
            locator: { scope: 'connection', connectionId: 'openai', kind: 'provider' },
            configured: true,
            credentialId: 'cred-1',
            revision: 1,
            updatedAt: null,
          },
        };
      if (method === 'resolveModel') {
        const known = discoveredModelIds.includes(input.modelId);
        const contextWindow = input.overrides?.contextWindow ?? (known ? 128000 : null);
        const inputLimit = input.overrides?.inputLimit ?? contextWindow;
        const effectiveInput =
          contextWindow != null && inputLimit != null
            ? Math.min(contextWindow, inputLimit)
            : (contextWindow ?? inputLimit);
        const compactionThreshold =
          effectiveInput != null ? Math.max(1, Math.floor(effectiveInput * 0.85)) : null;
        return {
          kind: 'ready',
          defaults: known
            ? {
                label: 'GPT-4.1',
                contextWindow: 128000,
                inputLimit: contextWindow ?? 128000,
                maxOutputTokens: 16384,
                compactionThreshold,
                thinkingLevels: ['off', 'medium', 'high'],
                defaultThinkingLevel: 'medium',
                codeMode: true,
                applyPatch: true,
                catalogMatched: true,
              }
            : {
                label: input.modelId,
                contextWindow: null,
                inputLimit: contextWindow,
                maxOutputTokens: 8000,
                compactionThreshold,
                thinkingLevels: [],
                defaultThinkingLevel: null,
                codeMode: true,
                applyPatch: false,
                catalogMatched: false,
              },
          choice: {
            selection: { ...basis(), modelId: input.modelId },
            thinkingLevels: known ? ['off', 'medium', 'high'] : [],
            defaultThinkingLevel: known ? 'medium' : null,
            limits: known ? { contextWindow: 128000, maxOutputTokens: 16384 } : null,
          },
        };
      }
      if (method === 'catalogModels') return { models: [], after: null };
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
  } as unknown as UiHost;

  const instance = ['settings'];
  const contribution = {
    key: 'connections',
    id: 'connections',
    instance: { instance, path: instance },
    declaration: {
      kind: 'settings',
      title: { fallback: 'Models', translations: { 'zh-CN': '模型', 'zh-TW': '模型' } },
    },
  };

  let activated: ReturnType<typeof activate>;
  const context = {
    instance,
    application,
    services: { management: [{}] },
    operations: { pending: async () => [] },
    locale: () => 'en' as const,
    restored: {
      route: { instance, id: 'external-agents' },
      connections: {
        page: 'connection',
        connections: [],
        providers: [],
        connectionQuery: 'stale-filter',
        providerQuery: '',
        modelQuery: '',
        revision: null,
        defaultTarget: null,
        next: null,
        providerNext: null,
        editor: null,
        model: null,
        credential: null,
        discovery: 'idle',
        confirmation: null,
        initialModel: null,
      },
    },
    runtime: {
      setLocale: () => {},
      contributions: () => [contribution],
      ready: () => true,
      settings: () => [contribution],
      settingsSearch() {
        const entry = activated.exports?.connections;
        return entry?.kind === 'settings' ? (entry.search?.() ?? []) : [];
      },
      render: (_target: unknown, props: UiViewProps<JSX.Element>) => {
        const entry = activated.exports?.connections;
        if (entry?.kind !== 'settings') throw new Error('Missing connections settings export');
        return entry.render(props);
      },
    },
  } as unknown as UiContext<UiHost, JSX.Element>;

  activated = activate(context);
  const settingsView = activated.exports?.Settings;
  if (settingsView?.kind !== 'view') throw new Error('Missing Settings view contribution');

  const opened = signal(true);
  let targetPage: string | undefined;
  const viewInput: SettingsViewInput = {
    opened,
    get page() {
      return targetPage;
    },
    close() {
      opened.set(false);
    },
  };

  cleanup(
    keymap.bind(
      {
        f5: () => {
          targetPage = undefined;
          opened.set(true);
        },
        f6: () => {
          holdExternal = true;
        },
        f7: () => {
          holdExternal = false;
          const finish = releaseExternal;
          releaseExternal = null;
          finish?.();
        },
        f8: () => {
          opened.set(false);
          targetPage = 'external-agents';
          opened.set(true);
        },
        f9: () => {
          failExternal = !failExternal;
        },
        f10: () => {
          failProviders = !failProviders;
        },
        f11: () => {
          conflictBatch = !conflictBatch;
        },
        f12: () => {
          failConnections = !failConnections;
        },
        f2: () => {
          holdProvider = !holdProvider;
          if (!holdProvider) [releaseProvider?.(), (releaseProvider = null)];
        },
        f3: () => {
          installWorkbenchLocaleCatalog();
          catalogMode = true;
          for (const rt of externalRuntimes) rt.enabled = false;
          holdExternal = false;
          releaseExternal?.();
          opened.set(false);
          setTimeout(() => opened.set(true), 0);
        },
      },
      { when: 'always' },
    ),
  );

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <If when={opened()} else={<Text>Back in app</Text>}>
        {settingsView.render({ context, runtime: context.runtime, input: viewInput })}
      </If>
    </View>
  );
}

mount(() => <Fixture />);
