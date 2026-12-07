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

import { batch, cleanup, computed, signal } from 'nsh';
import { host as nativeHost } from 'maka/host';
import type { Host } from './host';
import { localizedPresentation, tr } from './locale';
import { message, UiError } from './text';
import { sameValue as same } from '../../../../plugins/shared/value';
import type {
  CompositionChange,
  DeploymentRef,
  InstanceId,
  InstanceSettingsPage,
  InstanceSettingsRead,
  ManagedInstance,
  PackageRef,
  PackageUse,
  SettingField,
  SettingValue,
  Target,
  ManagementResultForDeploymentRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { SettingsOperations } from './settingsOperations';
import { createRootUiSettings } from './rootUiSettingsState';
import { createSettingsDiscard } from './settingsDiscard';
import type { UiContext, UiRuntime } from '../../../../packages/plugin-sdk/src/workbench.js';

type Path = InstanceSettingsRead['path'];
type Inventory = { source: DeploymentRef; instances: ManagedInstance[] };
type Editor = { field: SettingField; value: SettingValue | null };
type Fields = Pick<InstanceSettingsPage, 'source' | 'instance' | 'path' | 'next'> & {
  fields: SettingField[];
};
export type PluginAction = {
  view: number;
  revision: number | null;
  instance: InstanceId | null;
  path: string[];
  field: string | null;
};
export const pluginTitle = (instance: ManagedInstance) =>
  (instance.presentation && localizedPresentation(instance.presentation).displayName) ||
  instance.path.join(' / ');
export const pluginDescription = (instance: ManagedInstance) =>
  instance.presentation && localizedPresentation(instance.presentation).description;
export const settingCaption = (value: SettingValue | null | undefined) =>
  value?.kind === 'text' || value?.kind === 'number'
    ? value.text
    : value?.kind === 'boolean'
      ? String(value.value)
      : value?.kind === 'null'
        ? 'null'
        : tr('Not set');
const initialValue = (field: SettingField): SettingValue =>
  field.value ??
  (field.kind === 'boolean'
    ? { kind: 'boolean', value: false }
    : field.kind === 'number'
      ? { kind: 'number', text: '' }
      : field.kind === 'null'
        ? { kind: 'null' }
        : { kind: 'text', text: '' });

export type PluginSettingsTab = 'installed' | 'marketplace';
export type CommunityPluginCategory = 'all' | 'quick' | 'other';
export type CommunityPluginRepo = {
  name: string;
  id?: string | null;
  description: string;
  installable: boolean;
  category: string;
  title: string;
};
type CommunityPluginCacheEntry = {
  rows: CommunityPluginRepo[];
  page: number;
  more: boolean;
};
const communityCacheLimit = 30;
const communityCacheKey = (term: string, locale: string) => JSON.stringify([term, locale]);

// This is a read projection and an unsaved field, never another deployment
// manager. The original Host source and Settings journal own every change.
export type PluginSettingsSnapshot = {
  inventory: Inventory | null;
  selected: ManagedInstance | null;
  fields: Fields | null;
  editor: Editor | null;
  query: string;
  interfaceQuery: string;
  communityQuery?: string;
  tab?: PluginSettingsTab;
  communityCategory?: CommunityPluginCategory;
};
export function createPluginSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  runtime: UiRuntime,
  context: UiContext,
  restored?: PluginSettingsSnapshot,
) {
  const inventory = signal<Inventory | null>(restored?.inventory ?? null);
  const selected = signal<ManagedInstance | null>(restored?.selected ?? null);
  const fields = signal<Fields | null>(restored?.fields ?? null);
  const editor = signal<Editor | null>(restored?.editor ?? null);
  const query = signal(restored?.query ?? '');
  const tab = signal<PluginSettingsTab>(restored?.tab ?? 'installed');
  const installingCommunity = signal<string | null>(null);
  const installedCommunityIds = signal<Record<string, string>>({});
  const communityQuery = signal(restored?.communityQuery ?? '');
  const communityCategory = signal<CommunityPluginCategory>(restored?.communityCategory ?? 'all');
  const communityRows = signal<CommunityPluginRepo[]>([]);
  const communityBusy = signal(false);
  const communityMore = signal(false);
  const communityError = signal('');
  const communityCache = new Map<string, CommunityPluginCacheEntry>();
  let communityGeneration = 0,
    communityPage = 0,
    communityKey: string | null = null,
    communityInFlightKey: string | null = null,
    communityTimer: ReturnType<typeof setTimeout> | null = null;
  const clearCommunityTimer = () => {
    if (communityTimer !== null) {
      clearTimeout(communityTimer);
      communityTimer = null;
    }
  };
  const setCommunityCache = (key: string, entry: CommunityPluginCacheEntry) => {
    communityCache.delete(key);
    communityCache.set(key, entry);
    if (communityCache.size > communityCacheLimit) {
      const oldest = communityCache.keys().next().value;
      if (oldest !== undefined) communityCache.delete(oldest);
    }
  };
  async function loadCommunity(term: string, next: number, locale: string) {
    const key = communityCacheKey(term, locale);
    clearCommunityTimer();
    const ticket = ++communityGeneration;
    communityKey = key;
    communityInFlightKey = key;
    batch(() => {
      communityBusy.set(true);
      communityError.set('');
    });
    try {
      const found = await nativeHost.communityPlugins(term, next, locale);
      if (!alive || ticket !== communityGeneration) return;
      const combined = new Map((next === 1 ? [] : communityRows()).map((r) => [r.name, r]));
      for (const repo of found.repositories) combined.set(repo.name, repo);
      const nextRows = [...combined.values()];
      communityPage = next;
      setCommunityCache(key, { rows: nextRows, page: next, more: found.more });
      batch(() => {
        communityRows.set(nextRows);
        communityMore.set(found.more);
      });
    } catch (e) {
      if (alive && ticket === communityGeneration) {
        communityError.set(
          String(e).includes('GitHub rate limit')
            ? tr('GitHub rate limit reached. Try again later.')
            : String(e),
        );
      }
    } finally {
      if (ticket === communityGeneration) {
        communityInFlightKey = null;
        if (alive) communityBusy.set(false);
      }
    }
  }
  const syncCommunity = (rawTerm: string, locale: string) => {
    const term = rawTerm.trim();
    const key = communityCacheKey(term, locale);
    if (communityKey === key) {
      if (communityInFlightKey === key || communityTimer !== null) return;
      if (communityCache.has(key) || communityError() !== '') return;
    }
    clearCommunityTimer();
    const cached = communityCache.get(key);
    if (cached) {
      communityGeneration++;
      communityInFlightKey = null;
      communityKey = key;
      communityPage = cached.page;
      setCommunityCache(key, cached);
      batch(() => {
        communityRows.set(cached.rows);
        communityMore.set(cached.more);
        communityError.set('');
        communityBusy.set(false);
      });
      return;
    }
    const ticket = ++communityGeneration;
    communityInFlightKey = null;
    communityKey = key;
    communityPage = 0;
    batch(() => {
      communityRows.set([]);
      communityMore.set(false);
      communityError.set('');
      communityBusy.set(true);
    });
    const run = () => {
      communityTimer = null;
      if (!alive || ticket !== communityGeneration) return;
      void loadCommunity(term, 1, locale);
    };
    if (term) communityTimer = setTimeout(run, 450);
    else run();
  };
  const loading = signal(false);
  const view = signal(0);
  const enabled = signal(false);
  let alive = true,
    generation = 0;
  // Continuation failures stop automatic reads until navigation or refresh,
  // while the loaded fields and separately owned editor remain usable.
  let paging: 'ready' | 'loading' | 'failed' = 'ready';
  const visible = () => alive && enabled() && active();
  const rootUi = createRootUiSettings(runtime, context, visible);
  rootUi.query.set(restored?.interfaceQuery ?? '');
  const action = (): PluginAction => ({
    view: view(),
    revision: fields()?.source.revision ?? inventory()?.source.revision ?? null,
    instance: selected()?.instance ?? null,
    path: fields()?.path ?? [],
    field: editor()?.field.key ?? null,
  });
  const current = (request: PluginAction) => visible() && same(request, action());
  const disabled = () =>
    !visible() ||
    loading() ||
    operations.busy() ||
    !operations.pendingKnown() ||
    operations.pending().length > 0 ||
    inventory() === null;
  const cancelRead = () => {
    generation += 1;
    view.set(view() + 1);
    loading.set(false);
    paging = 'ready';
  };
  const readFields = async (instance: ManagedInstance, source: DeploymentRef, path: Path) => {
    const reading = ++generation;
    fields.set(null);
    loading.set(true);
    try {
      const result = await host.query('management', 'readSettings', {
        source,
        instance: instance.instance,
        path,
        after: null,
      });
      if (!visible() || reading !== generation) return;
      if (
        !same(result.source, source) ||
        !same(result.instance, instance.instance) ||
        !same(result.path, path)
      )
        throw new UiError('Plugin settings returned a different target.');
      batch(() => {
        loading.set(false);
        fields.set(result);
      });
    } catch (reason) {
      if (visible() && reading === generation) operations.report(reason);
    } finally {
      if (alive && reading === generation) loading.set(false);
    }
  };
  const load = async (keep: InstanceId | null = selected()?.instance ?? null) => {
    if (!visible()) return;
    const reading = ++generation;
    batch(() => {
      inventory.set(null);
      fields.set(null);
      loading.set(true);
    });
    try {
      const first = await host.query('management', 'instances', {
        kind: 'start',
      });
      if (!visible() || reading !== generation) return;
      const instances = [...first.instances];
      let after = first.next ?? null;
      while (after !== null) {
        const next = await host.query('management', 'instances', {
          kind: 'continue',
          source: first.source,
          after,
        });
        if (!visible() || reading !== generation) return;
        if (!same(next.source, first.source))
          throw new UiError('Plugin inventory changed its source while reading.');
        if (same(next.next, after)) throw new UiError('Plugin inventory paging did not advance.');
        instances.push(...next.instances);
        after = next.next ?? null;
      }
      if (!visible() || reading !== generation) return;
      const retained = keep
        ? (instances.find((instance) => same(instance.instance, keep)) ?? null)
        : null;
      batch(() => {
        inventory.set({ source: first.source, instances });
        selected.set(retained);
        loading.set(false);
      });
      if (retained && !retained.structural) await readFields(retained, first.source, []);
    } catch (reason) {
      if (visible() && reading === generation) operations.report(reason);
    } finally {
      if (alive && reading === generation) loading.set(false);
    }
  };
  const settle = async (result: ManagementResultForDeploymentRef) => {
    if (result.status === 'conflict')
      throw new UiError(
        'Plugin configuration changed elsewhere. Discard this edit and refresh before trying again.',
      );
    if (result.status === 'rejected')
      throw new UiError('Plugin change rejected: {reason}', {
        reason: result.diagnostic ?? result.reason,
      });
    // Retire the original editor before IO. Read failure cannot expose an
    // already committed value as another new save.
    const keep = selected()?.instance ?? null;
    batch(() => {
      cancelRead();
      editor.set(null);
      inventory.set(null);
      fields.set(null);
    });
    operations.notice.set(
      message(
        'Plugin configuration saved. Enabled is the desired state; services may still be reconciling.',
      ),
    );
    if (visible()) await load(keep);
  };
  const closeEditor = () => {
    batch(() => {
      editor.set(null);
      view.set(view() + 1);
    });
  };
  const discarding = createSettingsDiscard(() => {
    const form = editor();
    return !!form && !same(form.value, initialValue(form.field));
  }, closeEditor);
  const back = () => {
    if (operations.navigationBusy() || discarding.back()) return false;
    if (editor()) {
      closeEditor();
      return false;
    }
    const instance = selected();
    if (!instance) return true;
    const page = fields();
    cancelRead();
    if (page?.path.length && inventory()) {
      void readFields(instance, inventory()!.source, page.path.slice(0, -1) as Path);
    } else {
      selected.set(null);
      fields.set(null);
    }
    return false;
  };
  cleanup(() => {
    alive = false;
    enabled.set(false);
    cancelRead();
    clearCommunityTimer();
    communityGeneration++;
    communityInFlightKey = null;
  });
  return {
    rootUi,
    tab,
    setTab(next: PluginSettingsTab) {
      tab.set(next);
    },
    communityQuery,
    communityCategory,
    communityRows,
    communityBusy,
    communityMore,
    communityError,
    syncCommunity,
    reloadCommunity(locale: string) {
      void loadCommunity(communityQuery().trim(), 1, locale);
    },
    loadMoreCommunity(locale: string) {
      const term = communityQuery().trim();
      const key = communityCacheKey(term, locale);
      if (communityBusy() || !communityMore() || communityKey !== key || communityPage < 1) return;
      void loadCommunity(term, communityPage + 1, locale);
    },
    snapshot(): PluginSettingsSnapshot {
      return {
        inventory: inventory(),
        selected: selected(),
        fields: fields(),
        editor: editor(),
        query: query(),
        interfaceQuery: rootUi.query(),
        communityQuery: communityQuery(),
        tab: tab(),
        communityCategory: communityCategory(),
      };
    },
    inventory,
    selected,
    fields,
    editor,
    query,
    loading,
    busy: operations.busy,
    disabled,
    action,
    navigation: () => JSON.stringify(action()),
    title: () =>
      editor() ? tr('Plugin setting') : selected() ? pluginTitle(selected()!) : tr('Plugins'),
    installingCommunity,
    communityInstance(repo: string, packageId?: string | null) {
      const resolvedId = packageId || installedCommunityIds()[repo];
      if (resolvedId) return inventory()?.instances.find((item) => item.package.id === resolvedId);
      return undefined;
    },
    installCommunity(repo: string) {
      const current = inventory();
      if (!current || disabled() || !/^[\w.-]+\/[\w.-]+$/.test(repo)) return;
      const resolveEntryBindings = async (
        source: DeploymentRef,
        pkg: PackageRef,
        usePackage: PackageUse,
        localHosts?: Map<string | null, string>,
        selfHostKey?: string | null,
      ) => {
        const page = await host.query('management', 'packageSettings', {
          source,
          package: pkg,
          usePackage,
          path: [],
          changes: [],
        });
        const hasPeerLocalHost =
          localHosts !== undefined &&
          (selfHostKey === undefined ? localHosts.size > 0 : localHosts.size > 1);
        const bindings: Record<string, Target[]> = {};
        for (const imp of page.imports) {
          const localTargets: Target[] = [];
          const boundTargets: Target[] = [];
          let after: string | undefined;
          for (;;) {
            const candidates = await host.query('management', 'bindingCandidates', {
              source,
              consumer: { kind: 'package', package: pkg, usePackage },
              import: imp.name,
              includePackages: hasPeerLocalHost,
              ...(after ? { after } : {}),
            });
            for (const candidate of candidates.candidates) {
              if (
                hasPeerLocalHost &&
                localHosts &&
                candidate.kind === 'package' &&
                same(candidate.package, pkg)
              ) {
                const candidateKey = candidate.hostEntry ?? null;
                if (selfHostKey !== undefined && candidateKey === selfHostKey) continue;
                const targetInstance = localHosts.get(candidateKey);
                if (!targetInstance) continue;
                const target: Target = {
                  kind: 'instance',
                  path: [targetInstance],
                  export: candidate.export,
                };
                if (!localTargets.some((existing) => same(existing, target))) {
                  localTargets.push(target);
                }
              } else if (
                candidate.kind === 'bound' &&
                !boundTargets.some((existing) => same(existing, candidate.target))
              ) {
                boundTargets.push(candidate.target);
              }
            }
            if (
              !candidates.next ||
              (imp.cardinality.kind !== 'many' &&
                (localTargets.length > 0 || (!hasPeerLocalHost && boundTargets.length > 0)))
            ) {
              break;
            }
            after = candidates.next;
          }
          const targets = [...localTargets];
          for (const target of boundTargets) {
            if (!targets.some((existing) => same(existing, target))) {
              targets.push(target);
            }
          }
          if (imp.cardinality.kind === 'one' || imp.cardinality.kind === 'optional') {
            if (targets.length > 0) bindings[imp.name] = [targets[0]];
          } else if (imp.cardinality.kind === 'many') {
            const limited =
              imp.cardinality.max != null ? targets.slice(0, imp.cardinality.max) : targets;
            if (limited.length > 0) bindings[imp.name] = limited;
          }
        }
        return bindings;
      };
      return operations.run(
        async () => {
          installingCommunity.set(repo);
          try {
            const downloaded = await operations.mutate('management', 'installUrl', {
              expectedRevision: current.source.revision,
              url: 'https://github.com/' + repo + '/releases/latest/download/plugin.maka-plugin',
            });
            if (downloaded.status !== 'committed')
              throw new Error(
                downloaded.diagnostic ?? downloaded.reason ?? tr('Refresh and try again.'),
              );
            installedCommunityIds.set({
              ...installedCommunityIds(),
              [repo]: downloaded.value.package.id,
            });
            if (
              !current.instances.some((item) => item.package.id === downloaded.value.package.id)
            ) {
              const baseName = 'community-' + repo.toLowerCase().replace('/', '--');
              const taken = new Set(
                current.instances
                  .filter((item) => item.path.length === 1)
                  .map((item) => item.path[0]),
              );
              const allocateName = (preferred: string) => {
                let candidate = preferred;
                let suffix = 2;
                while (taken.has(candidate)) {
                  candidate = preferred + '-' + String(suffix++);
                }
                taken.add(candidate);
                return candidate;
              };
              const source = downloaded.value.source;
              const pkg = downloaded.value.package;
              const entries = downloaded.value.entries;
              const hasComposition = Boolean(entries?.composition);
              const hasHost = Boolean(entries?.host);
              const namedHosts = entries?.hosts ?? [];
              const hasUi = entries ? Boolean(entries.ui) : true;
              const edits: CompositionChange[] = [];
              const localHosts = new Map<string | null, string>();

              if (hasComposition) {
                const bindings = await resolveEntryBindings(source, pkg, 'composition');
                edits.push({
                  kind: 'insert',
                  name: allocateName(baseName),
                  package: pkg,
                  usePackage: 'composition',
                  settings: [],
                  bindings,
                });
              } else {
                const hostSpecs: {
                  entryKey: string | null;
                  instanceName: string;
                  usePackage: PackageUse;
                }[] = [];
                if (hasHost) {
                  hostSpecs.push({
                    entryKey: null,
                    instanceName: allocateName(baseName),
                    usePackage: 'host',
                  });
                }
                for (const entryName of namedHosts) {
                  hostSpecs.push({
                    entryKey: entryName,
                    instanceName: allocateName(baseName + '-' + entryName),
                    usePackage: { hostEntry: entryName },
                  });
                }
                for (const spec of hostSpecs) {
                  localHosts.set(spec.entryKey, spec.instanceName);
                }
                for (const spec of hostSpecs) {
                  const bindings = await resolveEntryBindings(
                    source,
                    pkg,
                    spec.usePackage,
                    localHosts,
                    spec.entryKey,
                  );
                  edits.push({
                    kind: 'insert',
                    name: spec.instanceName,
                    package: pkg,
                    usePackage: spec.usePackage,
                    settings: [],
                    bindings,
                  });
                }
                if (hasUi) {
                  const uiName = allocateName(localHosts.size > 0 ? baseName + '-ui' : baseName);
                  const bindings = await resolveEntryBindings(
                    source,
                    pkg,
                    'ui',
                    localHosts.size > 0 ? localHosts : undefined,
                  );
                  edits.push({
                    kind: 'insert',
                    name: uiName,
                    package: pkg,
                    usePackage: 'ui',
                    settings: [],
                    bindings,
                  });
                }
              }
              if (edits.length === 0) {
                throw new Error('Plugin package declares no host, UI, or composition entry.');
              }

              const agentInstance = current.instances.find(
                (item) => item.path.length === 1 && item.path[0] === 'agent',
              );
              if (localHosts.size > 0 && agentInstance) {
                const agentSettings = await host.query('management', 'packageSettings', {
                  source,
                  package: agentInstance.package,
                  usePackage: agentInstance.usePackage ?? 'host',
                  path: [],
                  changes: [],
                });
                const tpImport = agentSettings.imports.find((imp) => imp.name === 'toolProviders');
                if (tpImport) {
                  let currentTargets: Target[] | null = null;
                  const matchedTargets: Target[] = [];
                  let after: string | undefined;
                  for (;;) {
                    const page = await host.query('management', 'bindingCandidates', {
                      source,
                      consumer: { kind: 'root', name: 'agent' },
                      import: 'toolProviders',
                      includePackages: true,
                      ...(after ? { after } : {}),
                    });
                    if (currentTargets === null) currentTargets = [...page.current];
                    for (const candidate of page.candidates) {
                      if (candidate.kind === 'package' && same(candidate.package, pkg)) {
                        const targetInstance = localHosts.get(candidate.hostEntry ?? null);
                        if (!targetInstance) continue;
                        const target: Target = {
                          kind: 'instance',
                          path: [targetInstance],
                          export: candidate.export,
                        };
                        if (!matchedTargets.some((existing) => same(existing, target))) {
                          matchedTargets.push(target);
                        }
                      }
                    }
                    if (!page.next) break;
                    after = page.next;
                  }
                  if (matchedTargets.length > 0 && currentTargets !== null) {
                    const maxTargets =
                      tpImport.cardinality.kind === 'many' ? (tpImport.cardinality.max ?? null) : 1;
                    const nextTargets: Target[] = [...currentTargets];
                    for (const target of matchedTargets) {
                      if (maxTargets !== null && nextTargets.length >= maxTargets) break;
                      if (!nextTargets.some((existing) => same(existing, target))) {
                        nextTargets.push(target);
                      }
                    }
                    if (nextTargets.length > currentTargets.length) {
                      edits.push({
                        kind: 'update',
                        name: 'agent',
                        configuration: {},
                        bindings: { toolProviders: nextTargets },
                      });
                    }
                  }
                }
              }

              const inserted = await operations.mutate('management', 'editComposition', {
                expectedRevision: source.revision,
                edits,
              });
              if (inserted.status !== 'committed')
                throw new Error(
                  inserted.diagnostic ?? inserted.reason ?? tr('Refresh and try again.'),
                );
            }
            await host.refresh();
          } finally {
            try {
              if (visible()) await load();
              else inventory.set(null);
            } finally {
              installingCommunity.set(null);
            }
          }
        },
        { background: true },
      );
    },
    filtered: computed(
      () =>
        inventory()?.instances.filter((instance) =>
          `${pluginTitle(instance)} ${instance.path.join('/')} ${instance.package.id}`
            .toLowerCase()
            .includes(query().toLowerCase()),
        ) ?? [],
    ),
    activate() {
      if (!alive || enabled()) return;
      enabled.set(true);
      rootUi.activate();
      cancelRead();
      if (!inventory()) void load();
      else if (selected() && !selected()!.structural && !fields() && !editor())
        void readFields(selected()!, inventory()!.source, []);
    },
    deactivate() {
      enabled.set(false);
      cancelRead();
      if (communityTimer !== null) {
        clearCommunityTimer();
        if (communityInFlightKey === null) communityBusy.set(false);
      }
      discarding.clear();
    },
    reset() {
      cancelRead();
      discarding.clear();
      editor.set(null);
      if (visible()) void load();
      else {
        inventory.set(null);
        fields.set(null);
      }
    },
    back,
    returnToRoot() {
      cancelRead();
      closeEditor();
      selected.set(null);
      fields.set(null);
    },
    cancel() {
      if (!operations.busy()) closeEditor();
    },
    discarding,
    leave: discarding.leave,
    refresh() {
      if (visible() && !editor() && !selected() && !operations.busy() && !loading()) void load();
    },
    reload(request: PluginAction) {
      if (!current(request) || operations.busy() || loading()) return;
      cancelRead();
      editor.set(null);
      operations.error.set('');
      void load();
    },
    async loadMore(request: PluginAction) {
      const page = fields();
      if (!current(request) || loading() || paging !== 'ready' || page?.next == null) return;
      const reading = generation;
      const after = page.next;
      paging = 'loading';
      try {
        const next = await host.query('management', 'readSettings', {
          source: page.source,
          instance: page.instance,
          path: page.path,
          after,
        });
        if (!visible() || reading !== generation) return;
        if (
          !same(next.source, page.source) ||
          !same(next.instance, page.instance) ||
          !same(next.path, page.path)
        )
          throw new UiError(
            'Plugin settings changed their source while reading. Refresh to continue.',
          );
        if (next.next === after) throw new UiError('Plugin settings paging did not advance.');
        paging = 'ready';
        fields.set({ ...next, fields: [...page.fields, ...next.fields] });
      } catch (reason) {
        if (visible() && reading === generation) {
          paging = 'failed';
          operations.report(reason);
        }
      }
    },
    open({ request, instance }: { request: PluginAction; instance: InstanceId }) {
      if (!current(request) || disabled() || selected()) return;
      const target = inventory()!.instances.find((item) => same(item.instance, instance));
      if (!target) return;
      cancelRead();
      selected.set(target);
      fields.set(null);
      if (!target.structural) void readFields(target, inventory()!.source, []);
    },
    group({ request, key }: { request: PluginAction; key: string }) {
      const field = fields()?.fields.find((field) => field.key === key);
      if (
        !current(request) ||
        disabled() ||
        editor() ||
        !field?.editable ||
        !['object', 'array'].includes(field.kind)
      )
        return;
      cancelRead();
      void readFields(selected()!, inventory()!.source, [...request.path, key] as Path);
    },
    edit({ request, key }: { request: PluginAction; key: string }) {
      const field = fields()?.fields.find((field) => field.key === key);
      if (
        !current(request) ||
        disabled() ||
        editor() ||
        !field?.editable ||
        ['object', 'array', 'unsupported'].includes(field.kind)
      )
        return;
      batch(() => {
        view.set(view() + 1);
        editor.set({ field, value: initialValue(field) });
      });
    },
    change({ request, value }: { request: PluginAction; value: SettingValue | null }) {
      const form = editor();
      if (current(request) && !disabled() && form) editor.set({ ...form, value });
    },
    save({ request, value }: { request: PluginAction; value: SettingValue | null }) {
      const form = editor();
      if (
        !current(request) ||
        disabled() ||
        !form ||
        !same(form.value, value) ||
        request.revision === null
      )
        return;
      return operations.run(async () => {
        if (!current(request)) return;
        await settle(
          await operations.mutate('management', 'configure', {
            expectedRevision: request.revision,
            instance: request.instance,
            changes: [{ path: [...request.path, form.field.key], value }],
          }),
        );
      });
    },
    toggle({ request, enabled: next }: { request: PluginAction; enabled: boolean }) {
      const instance = selected();
      if (
        !current(request) ||
        disabled() ||
        editor() ||
        !instance ||
        request.revision === null ||
        (next && instance.parentDisabled) ||
        next === !instance.disabled
      )
        return;
      return operations.run(async () => {
        if (!current(request)) return;
        const all = inventory()?.instances ?? [];
        let related: InstanceId[] | undefined;
        if (instance.path.length === 1) {
          const name = instance.path[0];
          const isUi = instance.usePackage === 'ui';
          if (name.startsWith('community-')) {
            const siblings = all.filter(
              (item) =>
                item.path.length === 1 &&
                item.path[0].startsWith('community-') &&
                item.package.id === instance.package.id &&
                !same(item.instance, instance.instance),
            );
            const linked = !next
              ? isUi
                ? []
                : siblings.filter((item) => !item.disabled).map((item) => item.instance)
              : isUi
                ? siblings
                    .filter((item) => item.disabled && item.usePackage !== 'ui')
                    .map((item) => item.instance)
                : siblings.filter((item) => item.disabled).map((item) => item.instance);
            if (linked.length > 0) related = linked;
          } else {
            const pair = !next
              ? !isUi
                ? all.find(
                    (item) =>
                      item.path.length === 1 &&
                      item.path[0] === name + '-ui' &&
                      item.usePackage === 'ui' &&
                      item.package.id === instance.package.id &&
                      !item.disabled,
                  )
                : undefined
              : isUi && name.endsWith('-ui')
                ? all.find(
                    (item) =>
                      item.path.length === 1 &&
                      item.path[0] === name.slice(0, -3) &&
                      item.usePackage !== 'ui' &&
                      item.package.id === instance.package.id &&
                      item.disabled,
                  )
                : undefined;
            if (pair) related = [pair.instance];
          }
        }
        await settle(
          await operations.mutate('management', 'setEnabled', {
            expectedRevision: request.revision,
            instance: instance.instance,
            enabled: next,
            ...(related ? { related } : {}),
          }),
        );
      });
    },
  };
}
export type PluginSettingsOwner = ReturnType<typeof createPluginSettings>;
