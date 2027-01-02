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

// The quick tools as one model, which the launcher and Settings › Quick tools both show: the same
// commands and the same pages, so a change in one is the change in the other.

import {
  batch,
  cleanup,
  computed,
  effect,
  keymap,
  platform,
  signal,
  Storage,
  Scroll,
  Text,
  untracked,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import type {
  ManagedInstance,
  ManagementResultForDeploymentRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import { sameValue } from '../../../../plugins/shared/value';
import type { Host } from './host';
import { createSettingsOperations, readManagedInstances } from './settingsOperations';
import type {
  UiContributionRef,
  UiRuntime,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolHandle,
  type SettingsPageInput,
  type SettingsPageNavigation,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { SettingsAnchor } from './SettingsAnchor';
import { settingsItems } from './settingsSearchCatalog';
import type { SettingsSearchItem } from '../../../../packages/plugin-sdk/src/workbench.js';
import { createSettingsList } from './settingsList';
import {
  FONT_SIZES,
  IconButton,
  resolveFocusRingStyle,
  resolveMenuDetailTextStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { PluginIcon } from './PluginIcon';
import type { PluginEntryGroup } from './pluginGrouping';
import { displayText, localizedPresentation, searchLabels, tr } from './locale';
import { contributionTitle } from './plugins/context';
import {
  CommandSettings,
  createCommands,
  entryKey,
  LauncherShortcutRow,
  toolStoragePath,
  type Commands,
  type ToolEntry,
} from './QuickCommands';
import {
  collectFallbacks,
  DEFAULT_FALLBACK_PREFS,
  FALLBACK_DISCOVERY_QUERY,
  FALLBACK_PREFS_STORAGE_KEY,
  FALLBACK_PREFS_VERSION,
  hasCustomFallbackOrder,
  orderFallbackEntries,
  parseFallbackPrefs,
  reorderVisibleFallbackKeys,
  resetFallbackOrder,
  sameFallbackPrefs,
  serializeFallbackPrefs,
  setFallbackEnabled,
  type FallbackMoveDirection,
  type FallbackPrefs,
  type FallbackSource,
  type ResolvedFallback,
} from './quick-fallbacks';
import {
  collectSharedSwitchFootnotes,
  disabledQuickToolPrefixes,
  formatQuickToolSummary,
  groupQuickTools,
  isQuickToolInstance,
  migrateLegacyDisabledPlugins,
  quickToolGroupEnabled,
  quickToolGroups,
  quickToolToggleTargets,
  resolveQuickToolPage,
  sameStringArray,
  standaloneQuickTools,
  toolsStandAlone,
  type QuickToolsDeployment,
  type QuickToolsInventory,
} from './quick-tools-state';
import {
  RowLine,
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
  SettingsSwitchControl,
  settingsColumnStyle,
  settingsHeaderInset,
  settingsInset,
} from './SettingsPage';
import { ActionPending, errorText, renderText, UiError } from './text';
import { inputSourceChoices, inputSourcePreferences } from './inputSourcePreferences';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from './quickToolsSettingsBus';

export type { QuickToolsDeployment, QuickToolsInventory };

export function createHostQuickToolsDeployment(host: Host): QuickToolsDeployment | undefined {
  if (!host.hasService('management')) return undefined;
  const operations = createSettingsOperations(host);
  const recoveredListeners = new Set<() => void>();
  const recoveryErrorListeners = new Set<(reason: unknown) => void>();
  operations.onRecovered((original) => {
    if (original.endpoint !== 'management') return;
    for (const listener of [...recoveredListeners]) listener();
  });
  operations.onRecoveryError((reason, original) => {
    if (original && original.endpoint !== 'management') return;
    for (const listener of [...recoveryErrorListeners]) listener(reason);
  });
  operations.startPendingRecovery();
  return {
    instances: () => readManagedInstances(host),
    async setEnabled(input) {
      await operations.ready();
      if (!operations.pendingKnown() || operations.pending().length > 0 || operations.busy()) {
        throw new ActionPending();
      }
      let outcome: ManagementResultForDeploymentRef | undefined;
      let mutationError: unknown = null;
      let ran = false;
      await operations.run(async () => {
        ran = true;
        try {
          outcome = (await operations.mutate(
            'management',
            'setEnabled',
            input,
          )) as ManagementResultForDeploymentRef;
        } catch (reason) {
          mutationError = reason;
          throw reason;
        }
      });
      if (mutationError !== null) throw mutationError;
      if (!ran || outcome === undefined) throw new ActionPending();
      return outcome;
    },
    watch: (source) => host.subscribe('management', 'watch', { source }),
    busy: () => operations.busy() || !operations.pendingKnown() || operations.pending().length > 0,
    whenIdle: () => operations.whenIdle(),
    onRecovered(listener) {
      recoveredListeners.add(listener);
      return () => recoveredListeners.delete(listener);
    },
    onRecoveryError(listener) {
      recoveryErrorListeners.add(listener);
      return () => recoveryErrorListeners.delete(listener);
    },
  };
}
export type Attached = { tool: UiContributionRef; handle: QuickToolHandle };

const ENABLED_KEY = 'maka.quick-launcher.tools-enabled';
const MAX_TOGGLE_ATTEMPTS = 2;
const WATCH_RETRY_DELAYS_MS = [500, 1500, 5000] as const;

export function quickPluginName(tool: UiContributionRef): string {
  const { presentation, package: owner } = tool.instance;
  return (presentation && localizedPresentation(presentation).displayName) || owner.id;
}

function managedPluginName(instance: ManagedInstance): string {
  return (
    (instance.presentation && localizedPresentation(instance.presentation).displayName) ||
    instance.package.id
  );
}

export type QuickToolPlugin = {
  readonly key: string;
  readonly group: PluginEntryGroup | null;
  readonly uiMember: ManagedInstance | null;
  readonly tools: readonly UiContributionRef[];
  readonly title: string;
  readonly icon: string | null | undefined;
  readonly enabled: boolean;
  readonly canToggle: boolean;
  /** Titles of the plugin's other rows, which turn on and off together with this one. */
  readonly sharesSwitchWith: readonly string[];
};

export type QuickFallbackPrefs = {
  current(): FallbackPrefs;
  failure(): unknown;
  setEnabled(key: string, enabled: boolean): void;
  move(defaultKeys: readonly string[], key: string, direction: FallbackMoveDirection): void;
  resetOrder(): void;
};

export type QuickTools = {
  runtime: UiRuntime<JSX.Element>;
  /** Whether the launcher offers the tools at all; off until the user turns them on. */
  enabled(): boolean;
  setEnabled(enabled: boolean): void;
  /** Why a switch or deployment update could not be read or saved. */
  failure(): unknown;
  ready(): boolean;
  refresh(): Promise<void>;
  ensureStarted(): Promise<void>;
  whenIdle(): Promise<void>;
  plugins(): readonly QuickToolPlugin[];
  toolEnabled(tool: UiContributionRef): boolean;
  togglePlugin(plugin: QuickToolPlugin): void;
  toggleTool(tool: UiContributionRef): void;
  tools(): UiContributionRef[];
  /** What each tool attached, while the launcher's tools are mounted. */
  handles: Signal<ReadonlyMap<string, QuickToolHandle>>;
  attached(): Attached[];
  entries(): ToolEntry[];
  commands: Commands;
  fallbacks: QuickFallbackPrefs;
  /** The settings page the tool's plugin contributes, if any. */
  page(tool: UiContributionRef): UiContributionRef | undefined;
  /** Whether the tool has anything to set: commands, or a page. */
  configurable(tool: UiContributionRef): boolean;
  title(tool: UiContributionRef): string;
};

export function createQuickTools(
  runtime: UiRuntime<JSX.Element>,
  deployment?: QuickToolsDeployment,
): QuickTools {
  let alive = true;
  const enabled = signal(false);
  const failure = signal<unknown>(null);
  let failureRevision = 0;
  const setFailure = (reason: unknown) => {
    failureRevision += 1;
    failure.set(reason);
  };
  const inventory = signal<QuickToolsInventory | null>(null);
  const ready = signal(deployment === undefined);
  const mutating = signal(false);

  // A choice made before the stored one arrives wins over it.
  let chosen = false;
  Storage.getItem(ENABLED_KEY).then(
    (stored) => {
      if (alive && !chosen) enabled.set(stored === 'true');
    },
    (reason) => {
      if (alive) setFailure(reason);
    },
  );

  const fallbackPrefs = signal<FallbackPrefs>(DEFAULT_FALLBACK_PREFS);
  const fallbackFailure = signal<unknown>(null);
  let fallbackHydrated = false;
  let fallbackLoading: Promise<void> | null = null;
  let fallbackSaving: Promise<void> = Promise.resolve();
  let fallbackWriteToken = 0;
  const pendingFallbackOps: Array<(base: FallbackPrefs) => FallbackPrefs> = [];

  const enqueueFallbackWrite = (next: FallbackPrefs) => {
    const token = ++fallbackWriteToken;
    const serialized = serializeFallbackPrefs(next);
    fallbackSaving = fallbackSaving.then(async () => {
      try {
        await Storage.setItem(FALLBACK_PREFS_STORAGE_KEY, serialized);
        if (alive && token === fallbackWriteToken && fallbackFailure() !== null) {
          fallbackFailure.set(null);
        }
      } catch (reason) {
        if (alive && token === fallbackWriteToken) {
          fallbackFailure.set(reason);
        }
      }
    });
  };

  const hydrateFallbackPrefs = (): Promise<void> => {
    if (fallbackHydrated) return Promise.resolve();
    if (fallbackLoading) return fallbackLoading;
    const run = Storage.getItem(FALLBACK_PREFS_STORAGE_KEY)
      .then((stored) => {
        if (!alive) return;
        const diskPrefs = parseFallbackPrefs(stored);
        const queued = pendingFallbackOps.splice(0);
        let next = diskPrefs;
        for (const op of queued) next = op(next);
        fallbackHydrated = true;
        batch(() => {
          fallbackPrefs.set(next);
          fallbackFailure.set(null);
        });
        if (!sameFallbackPrefs(diskPrefs, next)) {
          enqueueFallbackWrite(next);
        }
      })
      .catch((reason) => {
        if (!alive) return;
        pendingFallbackOps.length = 0;
        fallbackFailure.set(reason);
      })
      .finally(() => {
        if (fallbackLoading === run) fallbackLoading = null;
      });
    fallbackLoading = run;
    return run;
  };
  void hydrateFallbackPrefs();

  const updateFallbackPrefs = (op: (base: FallbackPrefs) => FallbackPrefs) => {
    if (!fallbackHydrated) {
      pendingFallbackOps.push(op);
      void hydrateFallbackPrefs();
      return;
    }
    const current = fallbackPrefs();
    const next = op(current);
    if (sameFallbackPrefs(current, next)) return;
    fallbackPrefs.set(next);
    enqueueFallbackWrite(next);
  };

  const fallbacks: QuickFallbackPrefs = {
    current: fallbackPrefs,
    failure: fallbackFailure,
    setEnabled(key, nextEnabled) {
      updateFallbackPrefs((current) => ({
        version: FALLBACK_PREFS_VERSION,
        order: current.order,
        disabled: setFallbackEnabled(current.disabled, key, nextEnabled),
      }));
    },
    move(defaultKeys, key, direction) {
      const defaultsSnapshot = [...defaultKeys];
      updateFallbackPrefs((current) => {
        const visibleKeys = orderFallbackEntries(
          defaultsSnapshot.map((prefKey) => ({ prefKey })),
          current.order,
        ).map((entry) => entry.prefKey);
        return {
          version: FALLBACK_PREFS_VERSION,
          order: reorderVisibleFallbackKeys(
            current.order,
            visibleKeys,
            defaultsSnapshot,
            key,
            direction,
          ),
          disabled: current.disabled,
        };
      });
    },
    resetOrder() {
      updateFallbackPrefs((current) => resetFallbackOrder(current));
    },
  };

  let pendingWork: Promise<void> = Promise.resolve();
  const track = (work: () => Promise<void>) => {
    const next = pendingWork.then(work, work);
    pendingWork = next.then(
      () => {},
      () => {},
    );
    return next;
  };

  const activeTimers = new Set<() => void>();
  const waitMs = (ms: number): Promise<boolean> =>
    new Promise((resolve) => {
      if (!alive) {
        resolve(false);
        return;
      }
      const finish = (completed: boolean) => {
        clearTimeout(id);
        activeTimers.delete(cancel);
        resolve(completed);
      };
      const cancel = () => finish(false);
      const id = setTimeout(() => finish(true), ms);
      activeTimers.add(cancel);
    });

  let migrationDone = deployment === undefined;
  let watchRunning = false;
  let watchSubscription: { close(): Promise<void> } | null = null;
  let watchGeneration = 0;
  const deploymentBusy = () => deployment?.busy?.() ?? false;

  const applyInventory = (latest: QuickToolsInventory) => {
    if (!sameValue(untracked(inventory), latest)) inventory.set(latest);
  };

  const refreshInventory = async (): Promise<QuickToolsInventory | null> => {
    if (!deployment || !alive) return null;
    const latest = await deployment.instances();
    if (alive) applyInventory(latest);
    return latest;
  };

  const startWatch = (initialSource: QuickToolsInventory['source']) => {
    if (!deployment?.watch || !alive) return;
    const ticket = ++watchGeneration;
    const isCurrent = () => alive && ticket === watchGeneration;
    watchRunning = true;
    void (async () => {
      let source = initialSource;
      let stalledAttempts = 0;
      try {
        while (isCurrent()) {
          const startSource = source;
          let advanced = false;
          let stream: { next(): Promise<typeof source | null>; close(): Promise<void> } | undefined;
          try {
            stream = await deployment.watch!(source);
            if (!isCurrent()) {
              await stream.close();
              return;
            }
            watchSubscription = stream;
            for (;;) {
              const nextSource = await stream.next();
              if (!isCurrent()) return;
              if (nextSource === null) break;
              if (!sameValue(nextSource, source)) {
                advanced = true;
                stalledAttempts = 0;
              }
              source = nextSource;
              await refreshInventory();
            }
          } catch {
            if (!isCurrent()) return;
          } finally {
            if (stream) {
              if (watchSubscription === stream) watchSubscription = null;
              await stream.close().catch(() => {});
            }
          }
          if (!isCurrent()) return;
          const refreshed = await refreshInventory().catch(() => null);
          if (!isCurrent()) return;
          if (refreshed && !sameValue(refreshed.source, startSource)) {
            source = refreshed.source;
            stalledAttempts = 0;
            continue;
          }
          if (advanced) {
            stalledAttempts = 0;
            continue;
          }
          stalledAttempts += 1;
          if (stalledAttempts > WATCH_RETRY_DELAYS_MS.length) return;
          const delay = WATCH_RETRY_DELAYS_MS[stalledAttempts - 1]!;
          if (!(await waitMs(delay)) || !isCurrent()) return;
        }
      } finally {
        if (ticket === watchGeneration) watchRunning = false;
      }
    })();
  };

  const loadOrMigrate = async (preserveFailure = false) => {
    if (!deployment || !alive) return;
    const seenFailure = failureRevision;
    try {
      if (!migrationDone) {
        const result = await migrateLegacyDisabledPlugins(Storage, deployment);
        if (!alive) return;
        migrationDone = true;
        batch(() => {
          applyInventory(result.inventory);
          if (!preserveFailure && failureRevision === seenFailure) setFailure(null);
          ready.set(true);
        });
        if (!watchRunning) startWatch(result.inventory.source);
        return;
      }
      const latest = await deployment.instances();
      if (!alive) return;
      batch(() => {
        applyInventory(latest);
        if (!preserveFailure && failureRevision === seenFailure) setFailure(null);
        ready.set(true);
      });
      if (!watchRunning) startWatch(latest.source);
    } catch (reason) {
      if (!alive) return;
      const fallback = await deployment.instances().catch(() => null);
      if (!alive) return;
      batch(() => {
        if (fallback) applyInventory(fallback);
        setFailure(reason);
        ready.set(fallback !== null);
      });
      if (fallback && !watchRunning) startWatch(fallback.source);
    }
  };

  let refreshing: Promise<void> | null = null;
  const refresh = () => {
    if (!deployment || !alive) return Promise.resolve();
    if (refreshing) return refreshing;
    const next = track(() => loadOrMigrate(false)).finally(() => {
      if (refreshing === next) refreshing = null;
    });
    refreshing = next;
    return next;
  };

  const ensureStarted = () => {
    if (!deployment || !alive) return Promise.resolve();
    if (ready() && inventory() !== null && migrationDone && (watchRunning || !deployment.watch)) {
      return Promise.resolve();
    }
    return refresh();
  };

  if (deployment) {
    void refresh();
    const stopRecovered = deployment.onRecovered?.(() => {
      void refresh();
    });
    if (stopRecovered) cleanup(stopRecovered);
    const stopRecoveryError = deployment.onRecoveryError?.((reason) => {
      if (!alive) return;
      setFailure(reason);
      void track(() => loadOrMigrate(true));
    });
    if (stopRecoveryError) cleanup(stopRecoveryError);
  }

  const stopExternalApply = subscribeQuickToolsExternalApply((next) => {
    if (!alive) return;
    chosen = true;
    enabled.set(next.toolsEnabled);
  });

  cleanup(() => {
    alive = false;
    stopExternalApply();
    watchGeneration += 1;
    for (const cancel of [...activeTimers]) cancel();
    const current = watchSubscription;
    watchSubscription = null;
    void current?.close().catch(() => {});
  });

  const handles = signal<ReadonlyMap<string, QuickToolHandle>>(new Map());
  const tools = () =>
    runtime
      .contributions()
      .filter(
        (item) =>
          item.declaration.kind === 'view' && item.declaration.contract === quickToolView.id,
      );

  const toolEnabled = (tool: UiContributionRef) => {
    if (!deployment) return true;
    const current = inventory();
    if (!ready() || !current) return false;
    const member = current.instances.find((item) =>
      sameStringArray(item.instance, tool.instance.instance),
    );
    return member !== undefined && !member.disabled && !member.parentDisabled;
  };

  const attached = () =>
    tools()
      .filter(toolEnabled)
      .flatMap((tool) => {
        const handle = handles().get(tool.key);
        return handle === undefined ? [] : [{ tool, handle }];
      });
  const entries = () =>
    attached().flatMap(({ tool, handle }) =>
      handle.entries().map((entry) => ({ key: entryKey(tool, entry), tool, entry })),
    );
  const page = (tool: UiContributionRef) => resolveQuickToolPage(tool, tools(), runtime.settings());
  const ownEntries = (tool: UiContributionRef) =>
    entries().filter((item) => item.tool.key === tool.key);
  const title = (tool: UiContributionRef) => {
    const own = page(tool);
    if (own) return contributionTitle(own);
    const names = ownEntries(tool).map((item) => item.entry.title);
    if (names.length === 1) return names[0]!;
    if (tool.instance.presentation) return quickPluginName(tool);
    return names.length > 0 ? names.join(' · ') : tool.instance.path.join(' / ');
  };

  const plugins = computed((): QuickToolPlugin[] => {
    const activeTools = tools();
    const current = inventory();
    if (deployment) {
      if (!current) return [];
      return quickToolGroups(current.instances).flatMap((group): QuickToolPlugin[] => {
        const uiMember =
          group.members.find((member) => isQuickToolInstance(member)) ?? group.primary;
        const memberTools = activeTools.filter((item) =>
          sameStringArray(item.instance.instance, uiMember.instance),
        );
        const isEnabled = quickToolGroupEnabled(group);
        const shared = {
          group,
          uiMember,
          icon: uiMember.presentation?.icon,
          enabled: isEnabled,
          canToggle:
            ready() &&
            !mutating() &&
            !deploymentBusy() &&
            quickToolToggleTargets(group, !isEnabled).length > 0,
        };
        const standalone = standaloneQuickTools(uiMember).map((item) => ({
          id: item.id,
          title: displayText(item.title),
        }));
        if (standalone.length > 0)
          return standalone.map((item) => ({
            ...shared,
            key: `${group.id}/${item.id}`,
            tools: memberTools.filter((member) => member.id === item.id),
            title: item.title,
            sharesSwitchWith: standalone
              .filter((other) => other.id !== item.id)
              .map((other) => other.title),
          }));
        return [
          {
            ...shared,
            key: group.id,
            tools: memberTools,
            title: memberTools.length === 1 ? title(memberTools[0]!) : managedPluginName(uiMember),
            sharesSwitchWith: [],
          },
        ];
      });
    }
    return groupQuickTools(activeTools).flatMap((group): QuickToolPlugin[] => {
      const shared = {
        group: null,
        uiMember: null,
        icon: group.primary.instance.presentation?.icon,
        enabled: true,
        canToggle: false,
        sharesSwitchWith: [],
      };
      const settingsIds = runtime
        .settings()
        .filter((item) => sameStringArray(item.instance.instance, group.primary.instance.instance))
        .map((item) => item.id);
      if (
        toolsStandAlone(
          group.tools.map((tool) => tool.id),
          settingsIds,
        )
      )
        return group.tools.map((tool) => ({
          ...shared,
          key: tool.key,
          tools: [tool],
          title: title(tool),
        }));
      return [
        {
          ...shared,
          key: group.key,
          tools: group.tools,
          title: group.tools.length > 1 ? quickPluginName(group.primary) : title(group.primary),
        },
      ];
    });
  });

  const disabledPrefixes = computed(() => disabledQuickToolPrefixes(inventory()?.instances ?? []));

  const toggleGroupById = (groupId: string, desiredEnabled: boolean) => {
    if (!deployment || !ready() || mutating() || deploymentBusy()) return;
    mutating.set(true);
    void track(async () => {
      try {
        if (!alive) return;
        setFailure(null);
        let current = inventory() ?? (await deployment.instances());
        for (let attempt = 0; attempt < MAX_TOGGLE_ATTEMPTS; attempt += 1) {
          const group = quickToolGroups(current.instances).find((item) => item.id === groupId);
          if (!group) {
            if (alive) inventory.set(current);
            return;
          }
          const targets = quickToolToggleTargets(group, desiredEnabled);
          if (targets.length === 0) {
            if (alive) inventory.set(current);
            return;
          }
          const [primary, ...rest] = targets;
          const result = await deployment.setEnabled({
            expectedRevision: current.source.revision,
            instance: primary!.instance,
            enabled: desiredEnabled,
            ...(rest.length > 0 ? { related: rest.map((member) => member.instance) } : {}),
          });
          if (result.status === 'conflict') {
            current = await deployment.instances();
            continue;
          }
          if (result.status === 'rejected') {
            throw new UiError('Plugin change rejected: {reason}', {
              reason: result.diagnostic ?? result.reason,
            });
          }
          await refreshInventory();
          return;
        }
        throw new UiError(
          'Plugin configuration changed elsewhere. Discard this edit and refresh before trying again.',
        );
      } catch (reason) {
        if (alive) setFailure(reason);
      } finally {
        if (alive) mutating.set(false);
      }
    });
  };

  const togglePlugin = (plugin: QuickToolPlugin) => {
    if (!plugin.group || !plugin.canToggle) return;
    toggleGroupById(plugin.group.id, !plugin.enabled);
  };

  const toggleTool = (tool: UiContributionRef) => {
    const owner = plugins().find(
      (item) =>
        item.tools.some((member) => member.key === tool.key) ||
        (item.uiMember !== null && sameStringArray(item.uiMember.instance, tool.instance.instance)),
    );
    if (owner) togglePlugin(owner);
  };

  return {
    runtime,
    enabled,
    setEnabled(next) {
      chosen = true;
      enabled.set(next);
      const value = String(next);
      void track(async () => {
        try {
          await Storage.setItem(ENABLED_KEY, value);
          notifyQuickToolsLocalChange('toolsEnabled');
        } catch (reason) {
          if (alive) setFailure(reason);
        }
      });
    },
    failure,
    tools,
    plugins,
    ready: () => ready() && !mutating() && !deploymentBusy(),
    refresh,
    ensureStarted,
    whenIdle: async () => {
      await pendingWork;
      for (;;) {
        const pendingLoad = fallbackLoading;
        const pendingSave = fallbackSaving;
        if (pendingLoad) await pendingLoad;
        await pendingSave;
        if (fallbackLoading === null && fallbackSaving === pendingSave) break;
      }
      await deployment?.whenIdle?.();
    },
    toolEnabled,
    togglePlugin,
    toggleTool,
    handles,
    attached,
    entries,
    commands: createCommands((key) => disabledPrefixes().some((prefix) => key.startsWith(prefix))),
    fallbacks,
    page,
    configurable: (tool) => page(tool) !== undefined || ownEntries(tool).length > 0,
    title,
  };
}

type AttachedQuickTool = { tool: UiContributionRef; handle: QuickToolHandle };

function collectAttachedRowFallbacks(
  attached: readonly AttachedQuickTool[],
): readonly ResolvedFallback<AttachedQuickTool>[] {
  const sources: FallbackSource<AttachedQuickTool>[] = [];
  for (const item of attached) {
    const getFallbacks = item.handle.fallbacks;
    if (!getFallbacks) continue;
    sources.push({
      toolPath: toolStoragePath(item.tool),
      packageId: item.tool.instance.package.id,
      toolId: item.tool.id,
      tool: item,
      fallbacks: (value) => getFallbacks.call(item.handle, value),
    });
  }
  return collectFallbacks(sources, FALLBACK_DISCOVERY_QUERY).row;
}

export function quickSettingsItems(quick: QuickTools): SettingsSearchItem[] {
  const fallbackTitles = collectAttachedRowFallbacks(quick.attached()).map(
    (entry) => entry.fallback.title,
  );
  const rows: SettingsSearchItem[] = [
    {
      id: 'enabled',
      title: tr('Turn on quick tools'),
      keywords: [...searchLabels('Turn on quick tools'), 'quick tools', '快捷工具'],
    },
    {
      id: 'shortcut',
      title: tr('Quick launcher'),
      keywords: [...searchLabels('Quick launcher'), 'shortcut', 'hotkey', '启动快捷键', '快捷键'],
    },
    ...(inputSourcePreferences.supported
      ? [
          {
            id: 'default-input-method',
            title: tr('Default input method'),
            keywords: [
              ...searchLabels('Default input method'),
              'input method',
              'ime',
              'keyboard',
              '输入法',
              '默认输入法',
            ],
          },
        ]
      : []),
    {
      id: 'fallbacks',
      title: tr('Fallback commands'),
      keywords: [
        ...searchLabels('Fallback commands'),
        'fallback',
        'fallbacks',
        '回退命令',
        ...fallbackTitles,
      ],
    },
  ];
  const entries = quick.entries();
  for (const plugin of quick.plugins()) {
    const presentation = plugin.uiMember?.presentation ?? plugin.tools[0]?.instance.presentation;
    const packageId = plugin.uiMember?.package.id ?? plugin.tools[0]?.instance.package.id ?? '';
    const pluginNames = [
      plugin.title,
      packageId,
      presentation?.displayName ?? '',
      ...Object.values(presentation?.localizations ?? {}).map(
        (locale) => locale?.displayName ?? '',
      ),
    ];
    if (plugin.tools.length !== 1) {
      rows.push({
        id: JSON.stringify([plugin.key, null]),
        title: plugin.title,
        keywords: [...pluginNames, ...plugin.tools.map((tool) => quick.title(tool))],
      });
    }
    for (const tool of plugin.tools) {
      const title = quick.title(tool);
      const child = (anchor: string | null) => JSON.stringify([tool.key, anchor]);
      const names = [...pluginNames, tool.id];
      rows.push({
        id: child(null),
        title,
        ...(plugin.tools.length > 1 ? { group: plugin.title } : {}),
        keywords: names,
      });
      const page = quick.page(tool);
      const pluginItems = page && quick.runtime.settingsSearch?.(page);
      for (const item of pluginItems?.length
        ? pluginItems
        : settingsItems(tool.instance.package.id.replace(/^maka\./, ''))) {
        rows.push({
          ...item,
          id: child(item.id),
          group: title,
          keywords: [...item.keywords, ...names],
        });
      }
      for (const item of entries.filter((entry) => entry.tool.key === tool.key)) {
        rows.push({
          id: child(item.key),
          title: item.entry.title,
          group: title,
          keywords: [
            ...names,
            ...item.entry.keywords,
            'shortcut',
            'alias',
            '快捷键',
            '别名',
            quick.commands.choice(item.key)?.alias ?? '',
          ],
        });
      }
    }
  }
  return rows;
}

export function QuickToolSettings(props: {
  quick: QuickTools;
  tool: UiContributionRef;
  recording: Signal<string | null>;
  /** Where the plugin's page registers its own navigation. */
  attach(navigation: SettingsPageNavigation): () => void;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const { quick } = props;
  const terminal = () => theme().terminal;
  const entries = () => quick.entries().filter((item) => item.tool.key === props.tool.key);
  const page = () => quick.page(props.tool);
  const sharedSwitchNames = () =>
    quick.plugins().find((plugin) => plugin.tools.some((item) => item.key === props.tool.key))
      ?.sharesSwitchWith ?? [];
  const commandProblem = () => {
    const reason = quick.commands.failure();
    return reason === null
      ? ''
      : renderText(errorText(reason, 'Could not load or save quick tool settings.'));
  };
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <If when={sharedSwitchNames().length > 0}>
        <View
          style={{
            ...settingsColumnStyle(),
            paddingTop: terminal() ? 0 : 12,
            paddingBottom: terminal() ? 0 : 4,
          }}
        >
          <Text
            style={{
              ...(terminal()
                ? { fontSize: FONT_SIZES.secondary, lineHeight: 16 }
                : resolveMenuDetailTextStyle(theme())),
              color: theme().colors.muted,
              paddingHorizontal: settingsHeaderInset,
            }}
          >
            {tr('Shares one switch with {names}', { names: sharedSwitchNames().join(' · ') })}
          </Text>
        </View>
      </If>
      <If when={entries().length > 0}>
        <Scroll
          style={{ maxHeight: page() ? '50%' : '100%', flexShrink: 1 }}
          contentStyle={{
            paddingTop: terminal() ? 0 : 12,
            paddingBottom: terminal() ? 0 : page() ? 12 : 40,
          }}
        >
          <View style={settingsColumnStyle()}>
            <CommandSettings
              entries={entries()}
              all={quick.entries()}
              commands={quick.commands}
              recording={props.recording}
            />
          </View>
        </Scroll>
      </If>
      <If when={commandProblem() !== ''}>
        <View
          style={{
            ...settingsColumnStyle(),
            paddingTop: terminal() ? 0 : 12,
            paddingBottom: terminal() ? 0 : 12,
          }}
        >
          <SettingsProblem message={commandProblem()} />
        </View>
      </If>
      <If when={page() !== undefined}>
        <View style={{ flex: 1, minHeight: 0 }}>
          {quick.runtime.render(page()!, {
            sessionId: null,
            input: { settings: { attach: props.attach } } satisfies SettingsPageInput,
          })}
        </View>
      </If>
    </View>
  );
}

/** A place where a page's own navigation, and a shortcut being recorded, are held. */
export function createToolNavigation() {
  const theme = () => useResolvedTheme();
  const inner = signal<SettingsPageNavigation | null>(null);
  const recording = signal<string | null>(null);
  return {
    inner,
    recording,
    attach(value: SettingsPageNavigation) {
      inner.set(value);
      return () => {
        if (inner() === value) inner.set(null);
      };
    },
    /** Escape or back: stops recording, then lets the page go back; true when nothing did. */
    back(): boolean {
      if (recording() !== null) {
        recording.set(null);
        return false;
      }
      return inner()?.back() ?? true;
    },
    leave(next: () => void) {
      const page = inner();
      if (page?.leave) page.leave(next);
      else next();
    },
  };
}

function QuickToolGroupList(props: {
  quick: QuickTools;
  plugin: () => QuickToolPlugin | null;
  active: () => boolean;
  open(tool: UiContributionRef): void;
  mark(tool: UiContributionRef): JSX.Element;
  summary(tool: UiContributionRef): string;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const { quick } = props;
  const subList = createSettingsList(
    () => props.plugin()?.tools.map((item) => item.key) ?? [],
    props.active,
  );
  return (
    <SettingsBody>
      <SettingsSection>
        <View ref={subList.root} {...subList.focusProps} focusable>
          <Each of={props.plugin()?.tools ?? []} key={(item: UiContributionRef) => item.key}>
            {(item) => (
              <SettingsAnchor id={item().key} onReveal={() => subList.focus(item().key, true)}>
                <View
                  ref={(node) =>
                    subList.row(item().key, node, () => {
                      if (quick.configurable(item())) props.open(item());
                    })
                  }
                  focusable
                  focusVisibleStyle={resolveFocusRingStyle(theme())}
                  onFocus={() => subList.onRowFocus(item().key)}
                  style={{
                    backgroundColor:
                      subList.active() === item().key
                        ? theme().surfaces.panel.states.selected
                        : undefined,
                  }}
                >
                  <SettingsRow
                    label={quick.title(item())}
                    leading={props.mark(item())}
                    description={props.summary(item()) || undefined}
                    opens={quick.configurable(item())}
                    onPress={quick.configurable(item()) ? () => props.open(item()) : undefined}
                  />
                </View>
              </SettingsAnchor>
            )}
          </Each>
        </View>
      </SettingsSection>
    </SettingsBody>
  );
}

function FallbackCommandsSection(props: { quick: QuickTools }): JSX.Element {
  const { quick } = props;
  const defaultFallbacks = computed(() => collectAttachedRowFallbacks(quick.attached()));
  const defaultKeys = computed(() => defaultFallbacks().map((entry) => entry.prefKey));
  const orderedFallbacks = computed(() =>
    orderFallbackEntries(defaultFallbacks(), quick.fallbacks.current().order),
  );
  const disabledSet = computed(() => new Set(quick.fallbacks.current().disabled));
  const canResetOrder = computed(() =>
    hasCustomFallbackOrder(quick.fallbacks.current(), defaultKeys()),
  );

  return (
    <SettingsAnchor id="fallbacks">
      <SettingsSection
        title={tr('Fallback commands')}
        trailing={
          <If when={canResetOrder()}>
            <SettingsButton
              label={tr('Reset default order')}
              tone="quiet"
              onPress={() => quick.fallbacks.resetOrder()}
            />
          </If>
        }
      >
        <Each
          of={orderedFallbacks()}
          key={(entry: ResolvedFallback<AttachedQuickTool>) => entry.key}
        >
          {(entry, index) => {
            const enabled = () => !disabledSet().has(entry().prefKey);
            const sourceName = () => quickPluginName(entry().tool.tool);
            return (
              <SettingsRow
                label={entry().fallback.title}
                description={
                  sourceName() && sourceName() !== entry().fallback.title ? sourceName() : undefined
                }
                tone={enabled() ? undefined : 'muted'}
                leading={
                  <PluginIcon
                    icon={entry().fallback.icon ?? entry().tool.handle.entries()[0]?.icon}
                    muted={!enabled()}
                  />
                }
                trailing={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                    <IconButton
                      size="sm"
                      icon="up"
                      label={tr('Move {name} up', { name: entry().fallback.title })}
                      tooltip={tr('Move up')}
                      disabled={index() === 0}
                      onPress={() => quick.fallbacks.move(defaultKeys(), entry().prefKey, 'up')}
                    />
                    <IconButton
                      size="sm"
                      icon="down"
                      label={tr('Move {name} down', { name: entry().fallback.title })}
                      tooltip={tr('Move down')}
                      disabled={index() === orderedFallbacks().length - 1}
                      onPress={() => quick.fallbacks.move(defaultKeys(), entry().prefKey, 'down')}
                    />
                    <View style={{ marginLeft: 6 }}>
                      <SettingsSwitchControl
                        accessibilityLabel={entry().fallback.title}
                        checked={enabled()}
                        onChange={() => quick.fallbacks.setEnabled(entry().prefKey, !enabled())}
                      />
                    </View>
                  </View>
                }
              />
            );
          }}
        </Each>
        <If when={orderedFallbacks().length === 0}>
          <SettingsRow label={tr('No fallback commands.')} tone="muted" />
        </If>
      </SettingsSection>
    </SettingsAnchor>
  );
}

/** Settings › Quick tools: every tool with something to set, each opening its settings. */
export function QuickToolsSettings(props: {
  quick: QuickTools;
  input: SettingsPageInput | undefined;
  initialTool?: UiContributionRef | null;
  exitTool?: (() => void) | undefined;
}): JSX.Element {
  const theme = () => useResolvedTheme();
  const { quick } = props;
  void quick.refresh();
  const toolIdentity = (item: UiContributionRef) =>
    JSON.stringify([item.instance.instance, item.id]);
  const plugins = quick.plugins;
  const selectedGroup = signal<string | null>(null);
  const selectedId = signal<string | null>(
    props.initialTool ? toolIdentity(props.initialTool) : null,
  );
  const selected = computed((): UiContributionRef | null => {
    const id = selectedId();
    if (id === null) return null;
    return quick.tools().find((item) => toolIdentity(item) === id) ?? null;
  });
  const activeGroup = computed((): QuickToolPlugin | null => {
    const key = selectedGroup();
    if (key === null) return null;
    return (
      plugins().find((plugin) => plugin.key === key && plugin.enabled && plugin.tools.length > 1) ??
      null
    );
  });
  // Drop open sub-pages if their plugin was disabled from Settings › Plugins or reloaded away.
  effect(() => {
    if (selectedId() !== null) {
      const current = selected();
      if (current === null || !quick.toolEnabled(current)) {
        selectedId.set(null);
      }
    }
    if (selectedGroup() !== null && activeGroup() === null) {
      selectedGroup.set(null);
    }
  });
  const tool = createToolNavigation();
  const list = createSettingsList(
    () => plugins().map((item) => item.key),
    () => !selected() && !activeGroup() && quick.enabled() && !tool.recording(),
  );
  const open = (item: UiContributionRef) => {
    if (!activeGroup()) {
      const owner = plugins().find((plugin) =>
        plugin.tools.some((t) => toolIdentity(t) === toolIdentity(item)),
      );
      if (owner) list.select(owner.key);
    }
    selectedId.set(toolIdentity(item));
  };
  const openGroup = (plugin: QuickToolPlugin) => {
    list.select(plugin.key);
    selectedGroup.set(plugin.key);
  };
  const toggle = (plugin: QuickToolPlugin) => {
    list.focus(plugin.key);
    quick.togglePlugin(plugin);
  };
  const pluginConfigurable = (plugin: QuickToolPlugin) =>
    plugin.enabled &&
    (plugin.tools.length > 1
      ? plugin.tools.some((item) => quick.configurable(item))
      : plugin.tools.length === 1 && quick.configurable(plugin.tools[0]!));
  const close = () => tool.leave(props.exitTool ?? (() => selectedId.set(null)));
  const parent = props.input?.settings;
  if (parent)
    cleanup(
      parent.attach({
        title: () =>
          selected() !== null
            ? (tool.inner()?.title() ?? quick.title(selected()!))
            : activeGroup() !== null
              ? activeGroup()!.title
              : tr('Quick tools'),
        recording: () => tool.recording() !== null,
        returnToRoot: () =>
          batch(() => {
            selectedId.set(null);
            selectedGroup.set(null);
          }),
        revealTarget(id) {
          tool.recording.set(null);
          if (
            id === 'enabled' ||
            id === 'shortcut' ||
            id === 'default-input-method' ||
            id === 'fallbacks' ||
            !quick.enabled()
          ) {
            batch(() => {
              selectedId.set(null);
              selectedGroup.set(null);
            });
            return !quick.enabled() ? 'enabled' : id;
          }
          const [key, anchor] = JSON.parse(id) as [string, string | null];
          const matchedPlugin = plugins().find((plugin) => plugin.key === key);
          if (matchedPlugin) {
            if (!pluginConfigurable(matchedPlugin)) {
              batch(() => {
                selectedId.set(null);
                selectedGroup.set(null);
              });
              return matchedPlugin.key;
            }
            if (matchedPlugin.tools.length > 1) {
              batch(() => {
                selectedId.set(null);
                openGroup(matchedPlugin);
              });
              return anchor;
            }
            batch(() => {
              selectedGroup.set(null);
              open(matchedPlugin.tools[0]!);
            });
            return anchor;
          }
          const ownerPlugin = plugins().find((plugin) =>
            plugin.tools.some((item) => item.key === key),
          );
          const next = ownerPlugin?.tools.find((item) => item.key === key);
          if (!ownerPlugin || !next || !ownerPlugin.enabled || !quick.configurable(next)) {
            batch(() => {
              selectedId.set(null);
              selectedGroup.set(null);
            });
            return ownerPlugin?.key ?? key;
          }
          batch(() => {
            if (ownerPlugin.tools.length > 1) selectedGroup.set(ownerPlugin.key);
            else selectedGroup.set(null);
            open(next);
          });
          return anchor;
        },
        nested: () => selected() !== null || activeGroup() !== null,
        navigation: () =>
          selected() !== null
            ? `${selected()!.key}/${tool.inner()?.navigation() ?? ''}`
            : activeGroup() !== null
              ? `group:${activeGroup()!.key}`
              : '',
        back() {
          // At the list, Escape first stops recording the launcher shortcut.
          if (selected() !== null) {
            if (tool.back()) close();
            return false;
          }
          if (activeGroup() !== null) {
            selectedGroup.set(null);
            return false;
          }
          return tool.back();
        },
        leave: (next) => tool.leave(next),
        busy: () => tool.inner()?.busy?.() ?? false,
        action: () => (selected() === null ? null : (tool.inner()?.action?.() ?? null)),
      }),
    );
  const mark = (item: UiContributionRef) => (
    <PluginIcon
      icon={item.instance.presentation?.icon}
      entry={quick.handles().get(item.key)?.entries()[0]}
      muted={!quick.toolEnabled(item)}
    />
  );
  const pluginMark = (plugin: QuickToolPlugin) => (
    <PluginIcon
      icon={plugin.icon}
      entry={
        plugin.tools.length === 1
          ? quick.handles().get(plugin.tools[0]!.key)?.entries()[0]
          : undefined
      }
      muted={!plugin.enabled}
    />
  );
  const summary = (item: UiContributionRef) => {
    const toolEntries = quick.entries().filter((entry) => entry.tool.key === item.key);
    const shortcuts: string[] = [];
    const aliases: string[] = [];
    for (const entry of toolEntries) {
      const choice = quick.commands.choice(entry.key);
      if (choice?.shortcut) shortcuts.push(keymap.label(choice.shortcut));
      if (choice?.alias) aliases.push(choice.alias);
    }
    return (
      formatQuickToolSummary({
        enabled: quick.toolEnabled(item),
        commandCount: toolEntries.length,
        shortcuts,
        aliases,
        commandsLabel: (count) => tr('{count} commands', { count }),
      }) ?? ''
    );
  };
  const pluginSummary = (plugin: QuickToolPlugin) => {
    const toolKeys = new Set(plugin.tools.map((item) => item.key));
    const pluginEntries = quick.entries().filter((entry) => toolKeys.has(entry.tool.key));
    const shortcuts: string[] = [];
    const aliases: string[] = [];
    for (const entry of pluginEntries) {
      const choice = quick.commands.choice(entry.key);
      if (choice?.shortcut) shortcuts.push(keymap.label(choice.shortcut));
      if (choice?.alias) aliases.push(choice.alias);
    }
    return formatQuickToolSummary({
      enabled: plugin.enabled,
      commandCount: Math.max(plugin.tools.length, pluginEntries.length),
      shortcuts,
      aliases,
      commandsLabel: (count) => tr('{count} commands', { count }),
    });
  };
  const sharedSwitchFootnotes = () => collectSharedSwitchFootnotes(plugins());
  const sectionNote = () =>
    [
      tr('In the quick launcher, {shortcut} on a selected tool opens these same settings.', {
        shortcut: keymap.label('mod+,'),
      }),
      ...sharedSwitchFootnotes().map((entry) =>
        tr('{names} share one switch.', { names: entry.names.join(' · ') }),
      ),
    ].join('\n');
  const terminal = platform.idiom === 'terminal';
  const problemMessage = () => {
    const reason = quick.failure() ?? quick.commands.failure() ?? quick.fallbacks.failure();
    return reason === null
      ? ''
      : renderText(errorText(reason, 'Could not load or save quick tool settings.'));
  };
  return (
    <If
      when={selected() === null && activeGroup() === null}
      else={
        <If
          when={selected() !== null}
          else={
            <QuickToolGroupList
              quick={quick}
              plugin={activeGroup}
              active={() =>
                activeGroup() !== null && !selected() && quick.enabled() && !tool.recording()
              }
              open={open}
              mark={mark}
              summary={summary}
            />
          }
        >
          <Each of={selected() ? [selected()!] : []} key={(item) => item.key}>
            {(item) => (
              <QuickToolSettings
                quick={quick}
                tool={item()}
                recording={tool.recording}
                attach={tool.attach}
              />
            )}
          </Each>
        </If>
      }
    >
      <SettingsBody>
        <SettingsSection>
          <SettingsAnchor id="enabled">
            <SettingsSwitch
              label={tr('Turn on quick tools')}
              description={tr(
                'Press {shortcut} anywhere to open the quick launcher, with its tools, commands and Baka. Still being refined.',
                { shortcut: keymap.label(quick.commands.launcher()) },
              )}
              checked={quick.enabled()}
              onPress={() => quick.setEnabled(!quick.enabled())}
            />
          </SettingsAnchor>
          <If when={quick.enabled()}>
            <SettingsAnchor id="shortcut">
              <LauncherShortcutRow
                all={quick.entries()}
                commands={quick.commands}
                recording={tool.recording}
              />
            </SettingsAnchor>
            <If when={inputSourcePreferences.supported}>
              <SettingsAnchor id="default-input-method">
                <SettingsSelect
                  label={tr('Default input method')}
                  description={tr(
                    'Switch input method when opening the quick launcher, and restore the previous one on close.',
                  )}
                  value={inputSourcePreferences.quickLauncher() ?? ''}
                  choices={inputSourceChoices(inputSourcePreferences.quickLauncher())}
                  onOpen={() => {
                    void inputSourcePreferences.refreshSources();
                  }}
                  change={(value) => {
                    void inputSourcePreferences.setQuickLauncher(value || null);
                  }}
                />
              </SettingsAnchor>
            </If>
          </If>
        </SettingsSection>
        <If when={problemMessage() !== ''}>
          <SettingsProblem message={problemMessage()} />
        </If>
        <If when={quick.enabled()}>
          <SettingsSection note={sectionNote()}>
            <View ref={list.root} {...list.focusProps} focusable>
              <Each of={plugins()} key={(item: QuickToolPlugin) => item.key}>
                {(item) => (
                  <SettingsAnchor id={item().key} onReveal={() => list.focus(item().key, true)}>
                    <View
                      ref={(node) =>
                        list.row(item().key, node, () => {
                          if (pluginConfigurable(item())) {
                            if (item().tools.length > 1) openGroup(item());
                            else open(item().tools[0]!);
                          } else if (item().canToggle) {
                            quick.togglePlugin(item());
                          }
                        })
                      }
                      focusable
                      focusVisibleStyle={resolveFocusRingStyle(theme())}
                      onFocus={() => list.onRowFocus(item().key)}
                      style={{
                        backgroundColor:
                          list.active() === item().key
                            ? theme().surfaces.panel.states.selected
                            : undefined,
                      }}
                    >
                      <If
                        when={pluginConfigurable(item())}
                        else={
                          <SettingsSwitch
                            label={item().title}
                            description={pluginSummary(item()) || undefined}
                            leading={pluginMark(item())}
                            checked={item().enabled}
                            disabled={!item().canToggle}
                            onPress={() => toggle(item())}
                          />
                        }
                      >
                        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                          <RowLine />
                          <View style={{ flex: 1, minWidth: 0 }}>
                            <SettingsRow
                              label={item().title}
                              leading={pluginMark(item())}
                              description={pluginSummary(item())}
                              opens
                              line={false}
                              onPress={() => {
                                if (item().tools.length > 1) openGroup(item());
                                else open(item().tools[0]!);
                              }}
                            />
                          </View>
                          <If when={!terminal}>
                            <View
                              accessibilityElementsHidden
                              style={{
                                width: 1,
                                height: 18,
                                backgroundColor: theme().colors.line,
                                flexShrink: 0,
                                pointerEvents: 'none',
                              }}
                            />
                          </If>
                          <View
                            style={{
                              paddingHorizontal: settingsInset,
                              alignSelf: 'stretch',
                              alignItems: 'center',
                              justifyContent: 'center',
                            }}
                          >
                            <SettingsSwitchControl
                              accessibilityLabel={item().title}
                              checked={item().enabled}
                              disabled={!item().canToggle}
                              onChange={() => toggle(item())}
                            />
                          </View>
                        </View>
                      </If>
                    </View>
                  </SettingsAnchor>
                )}
              </Each>
            </View>
            <If when={plugins().length === 0}>
              <SettingsRow label={tr('No quick tools to set up.')} tone="muted" />
            </If>
          </SettingsSection>
        </If>
        <If when={quick.enabled()}>
          <FallbackCommandsSection quick={quick} />
        </If>
      </SettingsBody>
    </If>
  );
}
