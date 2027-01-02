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

import {
  cleanup,
  computed,
  effect,
  keymap,
  lifecycle,
  platform,
  signal,
  untracked,
  type JSX,
} from 'nsh';
import type { UiModule, UiViewProps } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type SettingsPageInput,
  type SettingsPageNavigation,
  type SettingsRoute,
  type SettingsViewInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { settingsItems } from '../../../products/maka/workbench/app/settingsSearchCatalog';
import { BrandIcon } from '../../../products/maka/workbench/app/BrandIcon';
import { ModelSettings } from '../../../products/maka/workbench/app/ModelSettings';
import { trayMenuPreferences } from '../../../products/maka/workbench/app/trayMenuPreferences';
import { inputSourcePreferences } from '../../../products/maka/workbench/app/inputSourcePreferences';
import {
  dictationPreferences,
  supportsDictation,
} from '../../../products/maka/workbench/app/dictationPreferences';
import { BUILTIN_LOCAL_MODELS_ANCHOR_ID } from '../../../products/maka/workbench/app/builtinLocalModelsCore';
import {
  createDictationDraft,
  DictationSettings,
} from '../../../products/maka/workbench/app/DictationSettings';
import { useSettingsAnchorHighlight } from '../../../products/maka/workbench/app/SettingsAnchor';
import { ConnectionSettings } from '../../../products/maka/workbench/app/ConnectionSettings';
import { GeneralSettings } from '../../../products/maka/workbench/app/GeneralSettings';
import { MemorySettings } from '../../../products/maka/workbench/app/MemorySettings';
import { createMemorySettings } from '../../../products/maka/workbench/app/memorySettingsState';
import { SystemPermissionSettings } from '../../../products/maka/workbench/app/SystemPermissionSettings';
import { createPermissionSettings } from '../../../products/maka/workbench/app/permissionSettingsState';
import { RemoteAccessSettings } from '../../../products/maka/workbench/app/RemoteAccessSettings';
import type { ApplicationHost } from 'maka/host';
import { createRemoteAccessSettings } from '../../../products/maka/workbench/app/remoteAccessSettingsState';
import { NetworkSettings } from '../../../products/maka/workbench/app/NetworkSettings';
import { StorageSettings } from '../../../products/maka/workbench/app/StorageSettings';
import { createStorageSettings } from '../../../products/maka/workbench/app/storageSettingsState';
import { ImportSettings } from '../../../products/maka/workbench/app/ImportSettings';
import { createImportSettings } from '../../../products/maka/workbench/app/importSettingsState';
import { parseImportSettingsPage } from '../../../products/maka/workbench/app/importConversationCore';
import {
  ChannelsSettings,
  channelsSettingsSearch,
} from '../../../products/maka/workbench/app/ChannelsSettings';
import { WebSearchSettings } from '../../../products/maka/workbench/app/WebSearchSettings';
import { createWebSearchSettings } from '../../../products/maka/workbench/app/webSearchSettingsState';
import { PluginSettings } from '../../../products/maka/workbench/app/PluginSettings';
import { SkillSettings } from '../../../products/maka/workbench/app/SkillSettings';
import { createDecisionModelSettings } from '../../../products/maka/workbench/app/decisionModelSettingsState';
import { createImageGenerationSettings } from '../../../products/maka/workbench/app/imageGenerationSettingsState';
import { createExternalAgentSettings } from '../../../products/maka/workbench/app/externalAgentSettingsState';
import { McpSettings } from '../../../products/maka/workbench/app/McpSettings';
import { createSkillSettings } from '../../../products/maka/workbench/app/skillSettingsState';
import { createMcpSettings } from '../../../products/maka/workbench/app/mcpSettingsState';
import { createConfigurationWorkspace } from '../../../products/maka/workbench/app/ConfigurationScope';
import { createModelShareSettings } from '../../../products/maka/workbench/app/modelShareState';
import {
  createModelSettings,
  type ModelSettingsSnapshot,
} from '../../../products/maka/workbench/app/settings';
import {
  createGeneralSettings,
  type GeneralSettingsSnapshot,
} from '../../../products/maka/workbench/app/generalSettingsState';
import {
  createNetworkSettings,
  type NetworkSettingsSnapshot,
} from '../../../products/maka/workbench/app/networkSettingsState';
import {
  createPluginSettings,
  type PluginSettingsSnapshot,
} from '../../../products/maka/workbench/app/pluginSettingsState';
import { createSettingsOperations } from '../../../products/maka/workbench/app/settingsOperations';
import { tr } from '../../../products/maka/workbench/app/locale';
import { providerVendorTitle } from '../../../products/maka/workbench/app/providerCatalog';
import { providerLabel } from '../../../products/maka/workbench/app/settingsLabels';
import { supportsAppIcon } from '../../../products/maka/workbench/app/appIcons';
import { appearance, initializeAppearance } from '../../../products/maka/workbench/app/appearance';
import {
  composerToolbar,
  initializeComposerToolbar,
} from '../../../products/maka/workbench/app/composerToolbar';
import { promptTemplates } from '../../../products/maka/workbench/app/promptTemplates';
import { collectReservedSlashTriggers } from '../../../products/maka/workbench/app/promptTemplatesCore';
import {
  initializeUiScale,
  uiScale,
  type UiScaleSnapshot,
} from '../../../products/maka/workbench/app/uiScale';
import { sameValue } from '../../shared/value';
import { createHost, HostProvider, uiHost } from '../../../products/maka/workbench/app/host';

import { RoleSettings } from '../../../products/maka/workbench/app/RoleSettings';
import {
  createRoleSettings,
  type RoleSettingsSnapshot,
} from '../../../products/maka/workbench/app/roleSettingsState';

type Snapshot = {
  roles?: RoleSettingsSnapshot;
  route: SettingsRoute | null;
  channels?: { selectedKey: string | null };
  connections: ModelSettingsSnapshot;
  general: GeneralSettingsSnapshot;
  network: NetworkSettingsSnapshot;
  plugins: PluginSettingsSnapshot;
  scale: UiScaleSnapshot;
};
type PageOwner = {
  activate(): void;
  deactivate(): void;
  navigation(): string;
  back(): boolean;
  /** Reads the page's data again unless a draft is open. */
  refresh?(): void;
};

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const restored = context.restored as Snapshot | null;
  const runtime = context.runtime;
  const host = createHost(context.application);
  const localRootId = (uiHost as { rootId?: string } | undefined)?.rootId;
  const isLocalHost =
    platform.os !== 'web' &&
    (context.application === uiHost || !host.rootId || !localRootId || host.rootId === localRootId);
  const localDictation = () => isLocalHost && supportsDictation();
  const operations = createSettingsOperations(host);
  const defaultRoute: SettingsRoute = {
    instance: context.instance,
    id: 'general',
  };
  const connectionsRoute: SettingsRoute = {
    instance: context.instance,
    id: 'connections',
  };
  const dictationRoute: SettingsRoute = {
    instance: context.instance,
    id: 'dictation',
  };
  const pluginsRoute: SettingsRoute = {
    instance: context.instance,
    id: 'plugins',
  };
  const isOwnExternalAgents = (candidate: SettingsRoute | null | undefined) =>
    candidate?.id === 'external-agents' && sameValue(candidate.instance, context.instance);
  const isOwnMarketplace = (candidate: SettingsRoute | null | undefined) =>
    candidate?.id === 'marketplace' && sameValue(candidate.instance, context.instance);
  const isOwnDictation = (candidate: SettingsRoute | null | undefined) =>
    candidate?.id === 'dictation' && sameValue(candidate.instance, context.instance);
  const route = signal<SettingsRoute | null>(
    restored?.route
      ? isOwnExternalAgents(restored.route)
        ? connectionsRoute
        : isOwnMarketplace(restored.route)
          ? pluginsRoute
          : !localDictation() && isOwnDictation(restored.route)
            ? defaultRoute
            : restored.route
      : defaultRoute,
  );
  const selectedChannelKey = signal<string | null>(
    typeof restored?.channels?.selectedKey === 'string' ? restored.channels.selectedKey : null,
  );
  const restoredConnections: ModelSettingsSnapshot | undefined =
    isOwnExternalAgents(restored?.route) && restored?.connections
      ? {
          ...restored.connections,
          page: 'connections',
          connectionQuery: '',
          editor: null,
          model: null,
          credential: null,
          discovery: 'idle',
          confirmation: null,
          selectedExternal: null,
          initialModel: null,
        }
      : restored?.connections;
  const restoredPlugins: PluginSettingsSnapshot | undefined = isOwnMarketplace(restored?.route)
    ? {
        inventory: restored?.plugins?.inventory ?? null,
        selected: null,
        detailFields: null,
        editor: null,
        query: restored?.plugins?.query ?? '',
        interfaceQuery: restored?.plugins?.interfaceQuery ?? '',
        communityQuery: restored?.plugins?.communityQuery ?? '',
        tab: 'marketplace',
        communityCategory: restored?.plugins?.communityCategory ?? 'all',
      }
    : restored?.plugins;
  let closeSettings: (() => void) | null = null;
  let openStageFromSettings: ((uri: string) => boolean) | null = null;
  let openSessionFromSettings: ((sessionId: string) => Promise<boolean>) | null = null;
  const mounted = new Map<string, number>();
  const mountedOwners = new Map<PageOwner, number>();
  const active = (id: string) => () => (mounted.get(id) ?? 0) > 0;
  const openTrayMenu = signal(false);
  const openNewConnection = signal(false);
  const returnToDictation = signal(false);
  const connectionsParent = signal<SettingsPageInput<JSX.Element>['settings'] | null>(null);
  const connections = createModelSettings(
    host,
    operations,
    active('connections'),
    undefined,
    restoredConnections,
    (id, info) => {
      if (localDictation() && returnToDictation()) {
        returnToDictation.set(false);
        route.set(dictationRoute);
        void (async () => {
          try {
            await dictationPreferences.autoSelectConnection(id);
          } catch {
            // dictationPreferences records error state internally.
          }
        })();
        return true;
      }
      const parent = connectionsParent();
      const intent = parent?.connectionsIntent?.();
      if (info.isNew && intent) {
        if (intent.realtimeBackend) {
          const provider = connections
            .providers()
            .find((item) => sameValue(item.identity, info.provider.identity));
          if (provider?.realtime?.includes(intent.realtimeBackend)) {
            return () => {
              parent?.completeConnectionsIntent?.(id);
              connections.reset();
            };
          }
          parent?.clearConnectionsIntent?.();
        } else if (intent.onConnectionSaved) {
          return () => {
            parent?.completeConnectionsIntent?.(id);
            connections.reset();
          };
        }
      }
      return false;
    },
    localDictation() ? dictationPreferences.enableForConnection : undefined,
  );
  const modelShares = createModelShareSettings(host, operations, active('connections'), () => {
    if (connections.page() === 'providers') connections.reset();
  });
  const decisionModel = createDecisionModelSettings(
    host,
    operations,
    active('connections'),
    (revision) => {
      imageGeneration.syncRevision(revision);
      storage.syncPreferencesRevision(revision);
      if (localDictation()) dictationPreferences.syncRevision(revision);
    },
  );
  const general = createGeneralSettings(
    host,
    operations,
    active('general'),
    restored?.general,
    (locale) => runtime.setLocale(locale),
    (observed) => {
      decisionModel.observePreferences(observed);
      if (localDictation()) dictationPreferences.syncRevision(observed.revision);
    },
  );
  const memory = createMemorySettings(host, operations, active('memory'));
  const webSearch = createWebSearchSettings(host, operations, active('web-search'));
  const permissions = createPermissionSettings(host);
  const target = context.host as unknown as ApplicationHost;
  const remoteAccess = createRemoteAccessSettings(target);
  const network = createNetworkSettings(host, operations, active('network'), restored?.network);
  const storage = createStorageSettings(host, operations, active('storage'), (revision) => {
    decisionModel.syncPreferencesRevision(revision);
    imageGeneration.syncRevision(revision);
    if (localDictation()) dictationPreferences.syncRevision(revision);
  });
  const imports = createImportSettings(host, active('imports'), {
    openSession: () => openSessionFromSettings,
  });
  const plugins = createPluginSettings(
    host,
    operations,
    active('plugins'),
    runtime,
    context,
    restoredPlugins,
  );
  const externalAgents = createExternalAgentSettings(
    host,
    operations,
    active('connections'),
    (runtime) => {
      if (connections.page() === 'connection' && connections.selectedExternal() === runtime)
        connections.reset();
    },
  );
  const imageGeneration = createImageGenerationSettings(
    host,
    operations,
    active('connections'),
    (revision) => {
      decisionModel.syncPreferencesRevision(revision);
      storage.syncPreferencesRevision(revision);
      if (localDictation()) dictationPreferences.syncRevision(revision);
    },
  );
  if (localDictation()) {
    cleanup(
      dictationPreferences.subscribeCommittedRevision((revision) => {
        decisionModel.syncPreferencesRevision(revision);
        imageGeneration.syncRevision(revision);
        storage.syncPreferencesRevision(revision);
      }),
    );
  }
  let lastCatalogSignature: string | null = null;
  effect(() => {
    const signature = JSON.stringify([
      connections
        .connections()
        .map((c) => [c.basis.connectionId, c.basis.revision, c.enabled, c.enabledModelCount]),
      connections.defaultModel(),
    ]);
    if (
      lastCatalogSignature !== null &&
      lastCatalogSignature !== signature &&
      active('connections')()
    ) {
      untracked(() => imageGeneration.refresh());
    }
    lastCatalogSignature = signature;
  });
  const modelsOwner: PageOwner = {
    activate() {
      connections.activate();
      externalAgents.activate();
      decisionModel.activate();
      imageGeneration.activate();
      modelShares.activate();
    },
    deactivate() {
      openNewConnection.set(false);
      returnToDictation.set(false);
      connections.deactivate();
      externalAgents.deactivate();
      decisionModel.deactivate();
      imageGeneration.deactivate();
      modelShares.deactivate();
    },
    navigation: () =>
      JSON.stringify([
        connections.navigation(),
        externalAgents.navigation(),
        decisionModel.navigation(),
      ]),
    back() {
      if (decisionModel.editing()) return decisionModel.back();
      if (externalAgents.confirmation() || externalAgents.removeTarget() || externalAgents.editor())
        return externalAgents.back();
      return connections.back();
    },
    refresh() {
      connections.refresh();
      externalAgents.refresh();
      decisionModel.refresh();
      imageGeneration.refresh();
      modelShares.refresh();
    },
  };
  const configurationWorkspace = createConfigurationWorkspace(host, operations);
  const roles = createRoleSettings(host, operations, configurationWorkspace, restored?.roles);
  const skills = createSkillSettings(host, operations, configurationWorkspace);
  const mcp = createMcpSettings(host, operations, configurationWorkspace);
  initializeAppearance();
  initializeComposerToolbar();
  initializeUiScale(restored?.scale);
  void general.initializeLanguage().catch(operations.report);
  const mountPage = (
    id: string,
    owner: PageOwner,
    props: UiViewProps<JSX.Element>,
    navigation: SettingsPageNavigation<JSX.Element>,
    render: () => JSX.Element,
  ) => {
    mounted.set(id, (mounted.get(id) ?? 0) + 1);
    const nextOwners = (mountedOwners.get(owner) ?? 0) + 1;
    mountedOwners.set(owner, nextOwners);
    if (nextOwners === 1) untracked(() => owner.activate());
    const parent = (props.input as SettingsPageInput | undefined)?.settings;
    if (parent) cleanup(untracked(() => parent.attach(navigation)));
    let foreground = untracked(lifecycle) === 'active';
    effect(() => {
      const now = lifecycle() === 'active';
      if (now && !foreground) untracked(() => owner.refresh?.());
      foreground = now;
    });
    cleanup(() => {
      const remaining = (mounted.get(id) ?? 1) - 1;
      if (remaining === 0) mounted.delete(id);
      else mounted.set(id, remaining);
      const remainingOwners = (mountedOwners.get(owner) ?? 1) - 1;
      if (remainingOwners === 0) {
        mountedOwners.delete(owner);
        owner.deactivate();
      } else {
        mountedOwners.set(owner, remainingOwners);
      }
    });
    return <HostProvider value={host}>{render()}</HostProvider>;
  };
  let recoveredRefresh: Promise<boolean> | null = null;
  const refreshRecoveredDeployment = () => {
    const next = externalAgents.refreshDeployment();
    if (recoveredRefresh === next) return;
    recoveredRefresh = next;
    void next.then((ok) => {
      if (recoveredRefresh === next) recoveredRefresh = null;
      if (ok) plugins.reset();
      else if (active('plugins')()) {
        const detail = externalAgents.failure();
        if (detail) operations.report(new Error(detail));
      }
    });
  };
  operations.onRecovered(async (original, value) => {
    if (original.endpoint === 'agent' && original.method === 'updateGlobalInstructions')
      await general.recovered(value);
    else if (original.endpoint === 'agent' && original.method === 'changeMemory')
      await memory.recovered(value);
    else if (original.endpoint === 'agent' && ['saveRole', 'deleteRole'].includes(original.method))
      await roles.recovered(value);
    else if (original.endpoint === 'web') await webSearch.load();
    else if (original.endpoint === 'decisions_api') await decisionModel.load();
    else if (original.endpoint === 'skills') skills.recovered();
    else if (
      original.endpoint === 'agent' &&
      ['manageMcpServer', 'setProjectMcpDecision'].includes(original.method)
    )
      mcp.recovered();
    else if (original.endpoint === 'management') {
      if (original.method === 'configureBatch') refreshRecoveredDeployment();
      else {
        plugins.reset();
        externalAgents.reset();
      }
    } else if (original.method === 'updateAssistantPreferences') {
      general.reset();
      await memory.refresh();
      await decisionModel.loadPreferences();
      await imageGeneration.load();
      if (localDictation() && dictationPreferences.status() !== null) {
        await dictationPreferences.refresh({ force: true }).catch(() => {});
      }
    } else if (original.method === 'updateNetwork') network.reset();
    else if (original.method === 'storageCleanup') storage.reload();
    else if (
      original.endpoint === 'settings' &&
      (original.method === 'voiceAssetInstall' || original.method === 'voiceAssetRemove')
    ) {
      if (localDictation() && dictationPreferences.status() !== null) {
        await dictationPreferences.refresh({ force: true }).catch(() => {});
      }
    } else {
      connections.reset();
      await imageGeneration.load();
      if (localDictation() && dictationPreferences.status() !== null) {
        await dictationPreferences.refresh({ force: true }).catch(() => {});
      }
    }
  });
  operations.startPendingRecovery();
  const reservedSlashTriggers = computed(() =>
    collectReservedSlashTriggers(
      runtime
        .contributions()
        .flatMap((contribution) =>
          contribution.declaration.kind === 'command' && contribution.declaration.trigger
            ? [contribution.declaration.trigger]
            : [],
        ),
    ),
  );
  const invokeOwn = (id: string, argument?: string) => {
    const command = runtime
      .contributions()
      .find((item) => item.id === id && sameValue(item.instance.instance, context.instance));
    if (command)
      void runtime.invoke(command, { sessionId: null, argument }).catch(operations.report);
  };
  cleanup(
    keymap.bind(
      {
        'mod+0': () => invokeOwn('uiScaleReset'),
        'mod+alt+0': () => invokeOwn('uiScaleReset'),
        'mod+shift+plus': () => invokeOwn('appearanceTextSize', '+1'),
      },
      { when: 'always' },
    ),
  );
  return {
    exports: {
      appearanceTextSize: {
        kind: 'command',
        enabled: ({ argument }) =>
          appearance.supported && (argument === '+1' || argument === '-1' || argument === '0'),
        run({ argument }) {
          const step = argument === '+1' ? 1 : argument === '-1' ? -1 : argument === '0' ? 0 : null;
          if (step === null) throw new Error('Invalid text size command argument.');
          appearance.stepTextSize(step);
        },
      },
      uiScaleReset: {
        kind: 'command',
        enabled: () => uiScale.supported && uiScale.ready() && !uiScale.saving(),
        run: () => uiScale.resetAndSave(),
      },
      Settings: {
        kind: 'view',
        contract: 'maka.settings',
        render(props) {
          const input = props.input as SettingsViewInput;
          closeSettings = input.close;
          openStageFromSettings = input.openStageUri ?? null;
          openSessionFromSettings = input.openSession ?? null;
          effect(() => {
            if (!input.opened()) {
              openTrayMenu.set(false);
              return;
            }
            untracked(() => {
              const importTarget = parseImportSettingsPage(input.page);
              if (importTarget) {
                route.set({ instance: context.instance, id: 'imports' });
                imports.applyPageTarget(importTarget);
              } else if (input.page === 'external-agents') {
                route.set(connectionsRoute);
                decisionModel.close();
                if (externalAgents.confirmation()) externalAgents.cancel(externalAgents.action());
                connections.leave(() => {
                  connections.connectionQuery.set('');
                  connections.reset();
                });
              } else if (input.page === 'tray-menu') {
                route.set(defaultRoute);
                openTrayMenu.set(true);
              } else if (input.page) {
                route.set({
                  instance: context.instance,
                  id: input.page.split('#')[0]!,
                });
              } else if (input.model) {
                route.set(connectionsRoute);
                decisionModel.close();
                connections.openModel(input.model);
              }
            });
          });
          return (
            <HostProvider value={host}>
              <If when={input.opened()}>
                <ModelSettings
                  canManageHost={() => target.canManageHost()}
                  context={context}
                  input={input}
                  route={route}
                  defaultRoute={defaultRoute}
                  operations={operations}
                />
              </If>
            </HostProvider>
          );
        },
      },
      general: {
        kind: 'settings',
        search: () => [
          ...settingsItems('general')
            .filter((item) => {
              if (item.id === 'app-icon') return supportsAppIcon;
              if (item.id === 'default-input-method') return inputSourcePreferences.supported;
              if (item.id === 'tray-icon' || item.id === 'tray-menu')
                return trayMenuPreferences.supported;
              if (item.id === 'interface-scale')
                return uiScale.supported || platform.idiom === 'terminal';
              if (item.id === 'bash-tool-shell') return platform.os === 'windows';

              if (
                ['appearance', 'theme', 'text-size', 'text-weight', 'export-image-theme'].includes(
                  item.id,
                )
              )
                return appearance.supported;
              if (['context-usage', 'usage-limits', 'role-picker', 'composer'].includes(item.id))
                return composerToolbar.supported;
              return true;
            })
            .map((item) => {
              if (platform.os === 'macos') return item;
              if (item.id === 'tray-icon') return { ...item, title: tr('System tray icon') };
              if (item.id === 'tray-menu') return { ...item, title: tr('System tray menu') };
              return item;
            }),
          ...promptTemplates.templates(host.rootId).map((template) => ({
            id: `prompt-template:${template.id}`,
            title: template.title ? `/${template.name} · ${template.title}` : `/${template.name}`,
            keywords: [
              template.name,
              template.title,
              'prompt',
              'template',
              'shortcut',
              'slash',
              '快捷提示词',
              '提示词',
              '模板',
            ].filter(Boolean),
          })),
        ],
        render: (props) => {
          const openPromptTemplates = signal(false);
          const createPromptTemplate = signal(0);
          effect(() => {
            if (!openPromptTemplates() || !active('general')()) return;
            const request = general.action();
            untracked(() => {
              if (request.kind === 'promptTemplates') {
                openPromptTemplates.set(false);
                return;
              }
              if (request.kind === 'root') {
                openPromptTemplates.set(false);
                general.openLocalEditor({ request, kind: 'promptTemplates' });
              }
            });
          });
          effect(() => {
            if (!openTrayMenu() || !active('general')()) return;
            const request = general.action();
            untracked(() => {
              if (request.kind === 'trayMenu') {
                openTrayMenu.set(false);
                return;
              }
              if (request.kind === 'root') {
                openTrayMenu.set(false);
                general.openLocalEditor({ request, kind: 'trayMenu' });
              }
            });
          });
          return mountPage(
            'general',
            general,
            props,
            {
              title: () => general.title(),
              action: () =>
                general.editor()?.kind === 'promptTemplates' && general.facts() !== null
                  ? {
                      label: tr('New template'),
                      run: () => createPromptTemplate.set(createPromptTemplate() + 1),
                    }
                  : null,
              nested: () => general.editor() !== null,
              navigation: () => general.navigation(),
              back: () => general.back(),
              leave: (next) => {
                openPromptTemplates.set(false);
                openTrayMenu.set(false);
                return general.leave(next);
              },
              revealTarget(id) {
                openPromptTemplates.set(
                  id === 'prompt-templates' || id.startsWith('prompt-template:'),
                );
                openTrayMenu.set(id === 'tray-menu');
                return id;
              },
              returnToRoot: () => {
                openPromptTemplates.set(false);
                openTrayMenu.set(false);
                if (general.editor() !== null) general.back();
              },
              backLabel: () => tr('Back from general settings'),
              busy: operations.navigationBusy,
            },
            () => (
              <GeneralSettings
                owner={general}
                reservedSlashTriggers={reservedSlashTriggers}
                createPromptTemplate={() => createPromptTemplate()}
              />
            ),
          );
        },
      },
      dictation: {
        kind: 'settings',
        search: () => (localDictation() ? settingsItems('dictation') : []),
        render: (props) => {
          const highlightAnchor = useSettingsAnchorHighlight();
          const draft = createDictationDraft();
          const dictationOwner: PageOwner = {
            activate() {
              void dictationPreferences.refresh().catch(() => {});
            },
            deactivate() {
              draft.confirm.clear();
            },
            navigation: () => (draft.confirm.asking() ? 'discard' : 'dictation'),
            back: () => !draft.confirm.back(),
            refresh() {
              if (!draft.dirty()) {
                void dictationPreferences.refresh({ force: true }).catch(() => {});
              }
            },
          };
          return mountPage(
            'dictation',
            dictationOwner,
            props,
            {
              title: () => tr('Dictation'),
              nested: () => false,
              navigation: dictationOwner.navigation,
              back: dictationOwner.back,
              leave: (next) => draft.confirm.leave(next),
              busy: () => operations.navigationBusy() || dictationPreferences.busy(),
            },
            () => (
              <DictationSettings
                draft={draft}
                operations={operations}
                managedLifecycle
                addConnection={() => {
                  openNewConnection.set(true);
                  returnToDictation.set(true);
                  route.set(connectionsRoute);
                }}
                openBuiltinLocalModels={() => {
                  openNewConnection.set(false);
                  returnToDictation.set(false);
                  decisionModel.close();
                  if (externalAgents.confirmation()) {
                    externalAgents.cancel(externalAgents.action());
                  }
                  connections.leave(() => {
                    connections.connectionQuery.set('');
                    connections.reset();
                  });
                  route.set(connectionsRoute);
                  highlightAnchor(BUILTIN_LOCAL_MODELS_ANCHOR_ID);
                }}
              />
            ),
          );
        },
      },
      connections: {
        kind: 'settings',
        search: () => settingsItems('connections'),
        render: (props) => {
          const openExt = signal(false);
          const parentSettings = (props.input as SettingsPageInput<JSX.Element> | undefined)
            ?.settings;
          connectionsParent.set(parentSettings ?? null);
          let consumedIntentRef: unknown = null;
          effect(() => {
            const intent = parentSettings?.connectionsIntent?.() ?? null;
            if (intent && intent.mode === 'new' && intent !== consumedIntentRef) {
              consumedIntentRef = intent;
              openNewConnection.set(true);
            }
          });
          cleanup(() => {
            if (connectionsParent() === (parentSettings ?? null)) {
              connectionsParent.set(null);
            }
            parentSettings?.clearConnectionsIntent?.();
          });
          effect(() => {
            if (!openExt() || externalAgents.loading() || connections.loading()) return;
            untracked(() => {
              openExt.set(false);
              const anyExt = externalAgents.runtimes().some((r) => r.enabled);
              if (
                !anyExt &&
                connections.connections().length &&
                connections.page() === 'connections'
              )
                connections.newConnection();
            });
          });
          const view = mountPage(
            'connections',
            modelsOwner,
            props,
            {
              titleIcon: () => (
                <If
                  when={
                    connections.editor() &&
                    ['connection', 'advanced', 'model'].includes(connections.page())
                  }
                >
                  <BrandIcon id={connections.editor()!.provider.identity.name} />
                </If>
              ),
              title: () => {
                if (decisionModel.editing()) return tr('Decision model');
                const acpEditor = externalAgents.editor();
                if (acpEditor)
                  return acpEditor.mode === 'add' ? tr('Add ACP agent') : tr('Edit ACP agent');
                const editor = connections.editor();
                const model = connections.model();
                switch (connections.page()) {
                  case 'connections':
                    return tr('Models');
                  case 'providers':
                    return tr('Add connection');
                  case 'connection':
                    return (
                      editor?.baseline?.name ??
                      (editor
                        ? (providerVendorTitle(editor.provider.identity) ??
                          providerLabel(editor.provider.descriptor.label))
                        : '')
                    );
                  case 'advanced':
                    return tr('Advanced');
                  case 'model':
                    return model?.originalId === null
                      ? tr('Add model')
                      : model?.label.trim() || model?.originalId || '';
                }
              },
              secondaryAction: () =>
                !decisionModel.editing() &&
                !externalAgents.editor() &&
                connections.page() === 'connections' &&
                (connections.connections().length > 0 ||
                  externalAgents.runtimes().some((item) => item.enabled))
                  ? {
                      label: tr('Share models'),
                      run: () => modelShares.openCreate(null, connections.connections().length > 0),
                      disabled: connections.loading() || connections.openingProvider() !== null,
                    }
                  : null,
              action: () =>
                !decisionModel.editing() &&
                !externalAgents.editor() &&
                connections.page() === 'connections'
                  ? {
                      label: tr('Add connection'),
                      run: connections.newConnection,
                      disabled: connections.loading() || connections.openingProvider() !== null,
                    }
                  : null,
              nested: () =>
                decisionModel.editing() ||
                !!externalAgents.editor() ||
                connections.page() !== 'connections',
              navigation: modelsOwner.navigation,
              back: () => {
                const handled = modelsOwner.back();
                if (connections.page() === 'connections') {
                  parentSettings?.clearConnectionsIntent?.();
                }
                return handled;
              },
              revealTarget: (id) => (id === 'external-agents' && openExt.set(true), id),
              returnToRoot: () => {
                openExt.set(false);
                decisionModel.close();
                externalAgents.closeEditor();
                connections.reset();
                parentSettings?.clearConnectionsIntent?.();
              },
              leave: (next) => {
                openExt.set(false);
                if (externalAgents.confirmation()) externalAgents.cancel(externalAgents.action());
                decisionModel.leave(() =>
                  connections.leave(() => {
                    parentSettings?.clearConnectionsIntent?.();
                    next();
                  }),
                );
              },
              backLabel: () => tr('Back from connection settings'),
              busy: operations.navigationBusy,
              ownsError: () => connections.page() === 'providers' || !!connections.confirmation(),
            },
            () => (
              <ConnectionSettings
                owner={connections}
                operations={operations}
                externalAgents={externalAgents}
                decisionModel={decisionModel}
                imageGeneration={imageGeneration}
                modelShares={modelShares}
                realtimeBackend={() =>
                  parentSettings?.connectionsIntent?.()?.realtimeBackend ?? null
                }
              />
            ),
          );
          effect(() => {
            if (!openNewConnection() || connections.loading()) return;
            untracked(() => {
              if (connections.revision() === null) {
                if (connections.connectionsFailed()) {
                  openNewConnection.set(false);
                  return;
                }
                void connections.loadConnections();
                return;
              }
              openNewConnection.set(false);
              if (sameValue(route(), connectionsRoute)) {
                connections.newConnection();
              }
            });
          });
          return view;
        },
      },
      memory: {
        kind: 'settings',
        search: () => settingsItems('memory'),
        render: (props) =>
          mountPage(
            'memory',
            memory,
            props,
            {
              title: () => tr('Memory'),
              nested: () => false,
              navigation: memory.navigation,
              back: memory.back,
              leave: memory.leave,
              busy: operations.navigationBusy,
            },
            () => <MemorySettings owner={memory} />,
          ),
      },
      roles: {
        kind: 'settings',
        search: () => [
          ...settingsItems('roles'),
          ...(roles.rows() ?? []).map((role) => ({
            id: `role/${role.location}/${role.slug}`,
            title: role.name,
            keywords: [
              role.slug,
              role.description,
              role.backendDisplay?.label ?? '',
              'role',
              '角色',
            ].filter(Boolean),
          })),
        ],
        render: (props) =>
          mountPage(
            'roles',
            roles,
            props,
            {
              title: () =>
                roles.editor()
                  ? roles.editor()!.original
                    ? roles.editor()!.original!.summary.name
                    : tr('Add role')
                  : tr('Roles'),
              action: () =>
                !roles.editor()
                  ? {
                      label: tr('Add role'),
                      run: () => void roles.open(null),
                      disabled: roles.loading() || roles.busy(),
                    }
                  : null,
              nested: () => !!roles.editor(),
              navigation: roles.navigation,
              back: roles.back,
              returnToRoot: () => roles.cancel(),
              leave: roles.leave,
              busy: roles.busy,
              ownsError: () => !!roles.deleting(),
            },
            () => <RoleSettings owner={roles} />,
          ),
      },
      skills: {
        kind: 'settings',
        search: () => settingsItems('skills'),
        render: (props) =>
          mountPage(
            'skills',
            skills,
            props,
            {
              title: () =>
                skills.screen() === 'add'
                  ? tr('Add skills')
                  : skills.screen() === 'detail'
                    ? (skills.document()?.entry.name ?? tr('Skill details'))
                    : tr('Skills'),
              action: () =>
                skills.screen() === 'library' && skills.page()?.writable
                  ? {
                      label: tr('Add skills'),
                      run: skills.add,
                      disabled: skills.loading(),
                    }
                  : null,
              nested: () => skills.screen() !== 'library',
              navigation: skills.navigation,
              back: skills.back,
              returnToRoot: () => {
                skills.cancelDelete();
                skills.back();
              },
              busy: operations.navigationBusy,
              ownsError: () => !!skills.deleting(),
            },
            () => <SkillSettings owner={skills} />,
          ),
      },
      mcp: {
        kind: 'settings',
        search: () => settingsItems('mcp'),
        render: (props) =>
          mountPage(
            'mcp',
            mcp,
            props,
            {
              title: () =>
                mcp.editor()
                  ? mcp.editor()!.original
                    ? tr('Edit MCP server')
                    : tr('Add MCP server')
                  : tr('MCP servers'),
              action: () =>
                !mcp.editor()
                  ? {
                      label: tr('Add MCP server'),
                      run: () => mcp.open(null),
                      disabled: mcp.loading() || !mcp.inventory()?.locations.length,
                    }
                  : null,
              nested: () => !!mcp.editor(),
              navigation: mcp.navigation,
              back: mcp.back,
              returnToRoot: () => mcp.cancel(),
              leave: mcp.leave,
              busy: operations.navigationBusy,
              ownsError: () => !!mcp.deleting(),
            },
            () => <McpSettings owner={mcp} />,
          ),
      },
      'web-search': {
        kind: 'settings',
        search: () => settingsItems('web-search'),
        render: (props) =>
          mountPage(
            'web-search',
            webSearch,
            props,
            {
              title: webSearch.title,
              nested: () => false,
              navigation: webSearch.navigation,
              back: webSearch.back,
              leave: webSearch.leave,
              busy: operations.navigationBusy,
            },
            () => <WebSearchSettings owner={webSearch} />,
          ),
      },
      channels: {
        kind: 'settings',
        search: () => channelsSettingsSearch(runtime),
        render: (props) => (
          <ChannelsSettings
            runtime={runtime}
            input={props.input as SettingsPageInput<JSX.Element> | undefined}
            selectedKey={selectedChannelKey}
            busy={operations.navigationBusy}
            openPlugins={() => {
              if (operations.navigationBusy()) return;
              plugins.returnToRoot();
              route.set(pluginsRoute);
            }}
          />
        ),
      },
      network: {
        kind: 'settings',
        search: () => settingsItems('network'),
        render: (props) =>
          mountPage(
            'network',
            network,
            props,
            {
              title: network.title,
              nested: () => false,
              navigation: network.navigation,
              back: network.back,
              leave: network.leave,
              busy: operations.navigationBusy,
            },
            () => <NetworkSettings owner={network} />,
          ),
      },
      storage: {
        kind: 'settings',
        search: () => settingsItems('storage'),
        render: (props) =>
          mountPage(
            'storage',
            storage,
            props,
            {
              title: storage.title,
              nested: storage.nested,
              navigation: storage.navigation,
              back: storage.back,
              returnToRoot: storage.returnToRoot,
              backLabel: storage.backLabel,
              busy: operations.navigationBusy,
            },
            () => (
              <StorageSettings
                owner={storage}
                runtime={runtime}
                onOpenStageUri={openStageFromSettings ?? undefined}
              />
            ),
          ),
      },
      imports: {
        kind: 'settings',
        search: () => settingsItems('imports'),
        render: (props) =>
          mountPage(
            'imports',
            imports,
            props,
            {
              title: imports.title,
              nested: imports.nested,
              navigation: imports.navigation,
              back: imports.back,
              returnToRoot: imports.returnToRoot,
              revealTarget: (id) => {
                if (id === 'sources') {
                  imports.openSources();
                  return null;
                }
                const importTarget = parseImportSettingsPage(id);
                if (importTarget) {
                  imports.applyPageTarget(importTarget);
                  return null;
                }
                return id === 'imports' ? null : id;
              },
              backLabel: imports.backLabel,
              busy: imports.busy,
              ownsError: () => true,
              action: imports.headerAction,
            },
            () => <ImportSettings owner={imports} />,
          ),
      },
      'system-permissions': {
        kind: 'settings',
        render: (props) =>
          mountPage(
            'system-permissions',
            permissions,
            props,
            {
              title: () => tr('System permissions'),
              navigation: permissions.navigation,
              nested: () => false,
              back: permissions.back,
              ownsError: () => true,
              action: () => ({
                label: tr('Refresh'),
                run: permissions.refresh,
                disabled: permissions.busy(),
              }),
            },
            () => <SystemPermissionSettings owner={permissions} />,
          ),
      },
      'remote-access': {
        kind: 'settings',
        search: () => settingsItems('remote-access'),
        render: (props) =>
          mountPage(
            'remote-access',
            remoteAccess,
            props,
            {
              title: remoteAccess.title,
              nested: remoteAccess.nested,
              navigation: remoteAccess.navigation,
              back: remoteAccess.back,
              returnToRoot: remoteAccess.returnToRoot,
              revealTarget: remoteAccess.revealTarget,
              leave: remoteAccess.leave,
              busy: remoteAccess.anyBusy,
            },
            () => <RemoteAccessSettings owner={remoteAccess} />,
          ),
      },
      plugins: {
        kind: 'settings',
        search: () => settingsItems('plugins'),
        render: (props) =>
          mountPage(
            'plugins',
            plugins,
            props,
            {
              title: plugins.title,
              nested: () => plugins.selected() !== null,
              navigation: plugins.navigation,
              back: plugins.back,
              returnToRoot: () => plugins.returnToRoot(),
              revealTarget: (id) => {
                if (id === 'marketplace' || id === 'search-plugins') {
                  plugins.setTab('marketplace');
                  return id === 'search-plugins' ? 'search-plugins' : null;
                }
                plugins.setTab('installed');
                return id === 'installed' ? null : id;
              },
              leave: plugins.leave,
              backLabel: () => tr('Back from plugins settings'),
              busy: () => operations.navigationBusy() || plugins.rootUi.busy(),
            },
            () => (
              <PluginSettings
                owner={plugins}
                quickTool={(instance) =>
                  Object.values(instance.contributions ?? {}).some(
                    (item) => item?.kind === 'view' && item.contract === quickToolView.id,
                  )
                }
              />
            ),
          ),
      },
    },
    async prepareReload(): Promise<Snapshot> {
      do {
        await Promise.all([
          operations.whenIdle(),
          plugins.rootUi.whenIdle(),
          uiScale.whenIdle(),
          appearance.whenIdle(),
        ]);
      } while (
        operations.busy() ||
        plugins.rootUi.busy() ||
        uiScale.saving() ||
        appearance.saving()
      );
      return {
        route: route(),
        roles: roles.snapshot(),
        channels: { selectedKey: selectedChannelKey() },
        connections: connections.snapshot(),
        general: general.snapshot(),
        network: network.snapshotState(),
        plugins: plugins.snapshot(),
        scale: uiScale.snapshot(),
      };
    },
  };
};
