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
import { createText, errorText, message, renderText, UiError } from './text';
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
import { readManagedInstances, type SettingsOperations } from './settingsOperations';
import { installCommunityRoomPlugin, latestRoomPackages } from './roomSpacesCore';
import { createRootUiSettings } from './rootUiSettingsState';
import { createSettingsDiscard } from './settingsDiscard';
import { allocateGroupBase, groupManagedInstances, type PluginEntryGroup } from './pluginGrouping';
import {
  buildRemovePluginEdits,
  buildUpgradeCompositionEdits,
  findCommunityGroup,
  findInstalledGroupForCommunityRepo,
  formatVersionLabel,
  formatVersionTransition,
  groupInstalledVersion,
  hasAvailableUpdate,
  isGroupAtRevision,
  isGroupFromCommunityRepo,
  isRemovablePluginGroup,
  matchCommunityRepo,
  planInPlaceUpgrade,
  reconcileAgentToolProviders,
  reconcileExistingImportTargets,
  resolveCommunityRepoSlug,
  targetReferencesAnyRoot,
} from './pluginLifecycle';
import type { UiContext, UiRuntime } from '../../../../packages/plugin-sdk/src/workbench.js';

type Path = InstanceSettingsRead['path'];
type Inventory = { source: DeploymentRef; instances: ManagedInstance[] };
type Editor = {
  instance: ManagedInstance;
  path: Path;
  field: SettingField;
  value: SettingValue | null;
};
type Fields = Pick<InstanceSettingsPage, 'source' | 'instance' | 'path' | 'next'> & {
  fields: SettingField[];
};
export type MemberFields = {
  instance: ManagedInstance;
  page: Fields;
};
export type DetailFields =
  | { kind: 'group'; pages: MemberFields[] }
  | { kind: 'nested'; instance: ManagedInstance; page: Fields };
export type { PluginEntryGroup };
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
      : value?.kind === 'json'
        ? JSON.stringify(value.value)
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
export type CommunityPluginCategory = 'all' | 'room' | 'quick' | 'other';
export type CommunityRoomSpaceInfo = {
  id: string;
  displayName: string;
  description: string;
  defaultCompanionSpaces: string[];
  capabilities: string[];
};
export type CommunityPluginRepo = {
  name: string;
  id?: string | null;
  description: string;
  installable: boolean;
  category: string;
  title: string;
  version?: string | null;
  roomSpaces?: CommunityRoomSpaceInfo[];
};
export type PluginUpdateFeedback = {
  groupId: string;
  kind: 'up_to_date' | 'unavailable' | 'available' | 'verify' | 'error';
  text: string;
};
type CommunityPluginCacheEntry = {
  rows: CommunityPluginRepo[];
  page: number;
  more: boolean;
};
const communityCacheLimit = 30;
type CommunitySearchScope = 'default' | 'room';
const communityScopeForCategory = (cat: CommunityPluginCategory): CommunitySearchScope =>
  cat === 'room' ? 'room' : 'default';
const communityCacheKey = (term: string, locale: string, scope: CommunitySearchScope) =>
  JSON.stringify([scope, term, locale]);

// This is a read projection and an unsaved field, never another deployment
// manager. The original Host source and Settings journal own every change.
export type PluginSettingsSnapshot = {
  inventory: Inventory | null;
  selected: ManagedInstance | null;
  detailFields: DetailFields | null;
  editor: Editor | null;
  query: string;
  interfaceQuery: string;
  communityQuery?: string;
  tab?: PluginSettingsTab;
  communityCategory?: CommunityPluginCategory;
};
// Hot-reloading Settings hands off the previous bundle's snapshot by
// (instance, packageId); normalize pre-grouping { fields, editor } once at this boundary.
export function normalizeRestoredSnapshot(restored?: PluginSettingsSnapshot) {
  const raw = restored as
    | (PluginSettingsSnapshot & {
        fields?: Fields | null;
        editor?: Editor | { field: SettingField; value: SettingValue | null } | null;
      })
    | undefined;
  const inventory = raw?.inventory ?? null;
  const selected = raw?.selected ?? null;
  const legacyFields = raw?.fields ?? null;
  let detailFields: DetailFields | null = raw?.detailFields ?? null;
  if (
    !detailFields &&
    selected &&
    legacyFields &&
    same(selected.instance, legacyFields.instance) &&
    legacyFields.path.length > 0
  ) {
    detailFields = { kind: 'nested', instance: selected, page: legacyFields };
  }
  let editor: Editor | null = null;
  if (raw?.editor) {
    if ('instance' in raw.editor && raw.editor.instance) {
      editor = raw.editor;
    } else if (selected && (!legacyFields || same(selected.instance, legacyFields.instance))) {
      const path =
        detailFields?.kind === 'nested' ? detailFields.page.path : (legacyFields?.path ?? []);
      editor = {
        instance: selected,
        path,
        field: raw.editor.field,
        value: raw.editor.value,
      };
    }
  }
  return { inventory, selected, detailFields, editor };
}
export function createPluginSettings(
  host: Host,
  operations: SettingsOperations,
  active: () => boolean,
  runtime: UiRuntime,
  context: UiContext,
  restored?: PluginSettingsSnapshot,
) {
  const normalized = normalizeRestoredSnapshot(restored);
  const inventory = signal<Inventory | null>(normalized.inventory);
  const selected = signal<ManagedInstance | null>(normalized.selected);
  const detailFields = signal<DetailFields | null>(normalized.detailFields);
  const editor = signal<Editor | null>(normalized.editor);
  const query = signal(restored?.query ?? '');
  const tab = signal<PluginSettingsTab>(restored?.tab ?? 'installed');
  const installingCommunity = signal<string | null>(null);
  const updatingCommunity = signal<string | null>(null);
  const checkingUpdate = signal<string | null>(null);
  const removingGroup = signal<string | null>(null);
  const confirmingRemove = signal<PluginEntryGroup | null>(null);
  const removeError = createText();
  const inspectedRepos = signal<Record<string, CommunityPluginRepo>>({});
  const updateFeedback = signal<PluginUpdateFeedback | null>(null);
  const installedCommunityIds = signal<Record<string, string>>({});
  const installedRoomPackages = signal<ReturnType<typeof latestRoomPackages>>(new Map());
  const refreshRoomPackages = async () => {
    const current = inventory();
    const res = await host.query('management', 'roomSpaces', {});
    if (alive && current === inventory()) installedRoomPackages.set(latestRoomPackages(res));
  };
  const communityQuery = signal(restored?.communityQuery ?? '');
  const communityCategory = signal<CommunityPluginCategory>(restored?.communityCategory ?? 'all');
  const communityRows = signal<CommunityPluginRepo[]>([]);
  const communityBusy = signal(false);
  const communityMore = signal(false);
  const communityError = signal('');
  const communityCache = new Map<string, CommunityPluginCacheEntry>();
  let communityGeneration = 0,
    updateCheckGeneration = 0,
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
  async function loadCommunity(
    term: string,
    next: number,
    locale: string,
    scope: CommunitySearchScope,
  ) {
    const key = communityCacheKey(term, locale, scope);
    clearCommunityTimer();
    const ticket = ++communityGeneration;
    communityKey = key;
    communityInFlightKey = key;
    batch(() => {
      communityBusy.set(true);
      communityError.set('');
    });
    try {
      const found =
        scope === 'room'
          ? await nativeHost.communityRoomPlugins(term, next, locale)
          : await nativeHost.communityPlugins(term, next, locale);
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
  const syncCommunity = (
    rawTerm: string,
    locale: string,
    cat: CommunityPluginCategory = communityCategory(),
  ) => {
    const term = rawTerm.trim();
    const scope = communityScopeForCategory(cat);
    const key = communityCacheKey(term, locale, scope);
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
      void loadCommunity(term, 1, locale, scope);
    };
    if (term) communityTimer = setTimeout(run, 450);
    else run();
  };
  const loading = signal(false);
  const view = signal(0);
  const enabled = signal(false);
  let alive = true,
    generation = 0;
  // Continuation failures stop automatic reads per member page until navigation or refresh,
  // while the loaded fields and separately owned editor remain usable.
  const paging = new Map<string, 'loading' | 'failed'>();
  const visible = () => alive && enabled() && active();
  const rootUi = createRootUiSettings(runtime, context, visible);
  rootUi.query.set(restored?.interfaceQuery ?? '');
  const currentRevision = () => {
    const detail = detailFields();
    if (detail?.kind === 'nested') return detail.page.source.revision;
    if (detail?.kind === 'group' && detail.pages.length > 0) {
      return detail.pages[0].page.source.revision;
    }
    return inventory()?.source.revision ?? null;
  };
  const action = (): PluginAction => {
    const detail = detailFields();
    const activeEditor = editor();
    return {
      view: view(),
      revision: currentRevision(),
      instance: activeEditor?.instance.instance ?? selected()?.instance ?? null,
      path: activeEditor?.path ?? (detail?.kind === 'nested' ? detail.page.path : []),
      field: activeEditor?.field.key ?? null,
    };
  };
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
    paging.clear();
  };
  const allGroups = computed<PluginEntryGroup[]>(() =>
    groupManagedInstances(inventory()?.instances ?? []),
  );
  const groupFor = (
    instance: ManagedInstance | null,
    groups: readonly PluginEntryGroup[] = allGroups(),
  ): PluginEntryGroup | null => {
    if (!instance) return null;
    const found = groups.find((group) =>
      group.members.some((member) => same(member.instance, instance.instance)),
    );
    if (found) return found;
    return {
      id: JSON.stringify(instance.instance),
      baseName: instance.path.join(' / '),
      primary: instance,
      members: [instance],
    };
  };
  const selectedGroup = computed<PluginEntryGroup | null>(() => groupFor(selected()));
  const queryFieldsPage = async (instance: ManagedInstance, source: DeploymentRef, path: Path) => {
    const result = await host.query('management', 'readSettings', {
      source,
      instance: instance.instance,
      path,
      after: null,
    });
    if (
      !same(result.source, source) ||
      !same(result.instance, instance.instance) ||
      !same(result.path, path)
    ) {
      throw new UiError('Plugin settings returned a different target.');
    }
    return result;
  };
  const readNestedFields = async (instance: ManagedInstance, source: DeploymentRef, path: Path) => {
    const reading = ++generation;
    batch(() => {
      detailFields.set(null);
      loading.set(true);
    });
    try {
      const result = await queryFieldsPage(instance, source, path);
      if (!visible() || reading !== generation) return;
      batch(() => {
        loading.set(false);
        detailFields.set({ kind: 'nested', instance, page: result });
      });
    } catch (reason) {
      if (visible() && reading === generation) operations.report(reason);
    } finally {
      if (alive && reading === generation) loading.set(false);
    }
  };
  const readGroupFields = async (group: PluginEntryGroup, source: DeploymentRef) => {
    const configurable = group.members.filter((member) => !member.structural);
    if (configurable.length === 0) {
      batch(() => {
        detailFields.set(null);
        loading.set(false);
      });
      return;
    }
    const reading = ++generation;
    batch(() => {
      detailFields.set(null);
      loading.set(true);
    });
    try {
      const pages = await Promise.all(
        configurable.map(async (member) => ({
          instance: member,
          page: await queryFieldsPage(member, source, []),
        })),
      );
      if (!visible() || reading !== generation) return;
      batch(() => {
        loading.set(false);
        detailFields.set({ kind: 'group', pages });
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
    loading.set(true);
    try {
      const result = await readManagedInstances(host, () => visible() && reading === generation);
      if (!result || !visible() || reading !== generation) return;
      const { source, instances } = result;
      const retained = keep
        ? (instances.find((instance) => same(instance.instance, keep)) ?? null)
        : null;
      const groups = groupManagedInstances(instances);
      const retainedGroup = groupFor(retained, groups);
      batch(() => {
        inventory.set({ source, instances });
        selected.set(retainedGroup?.primary ?? retained);
        loading.set(false);
      });
      const roomPackages = refreshRoomPackages().catch((reason) => {
        if (visible() && reading === generation) operations.report(reason);
      });
      if (retainedGroup) await readGroupFields(retainedGroup, source);
      else detailFields.set(null);
      await roomPackages;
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
      detailFields.set(null);
    });
    operations.notice.set(message('Plugin settings saved'));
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
    if (confirmingRemove()) {
      if (!removingGroup()) {
        confirmingRemove.set(null);
        removeError.set('');
      }
      return false;
    }
    if (operations.navigationBusy() || discarding.back()) return false;
    if (editor()) {
      closeEditor();
      return false;
    }
    const instance = selected();
    if (!instance) return true;
    const detail = detailFields();
    cancelRead();
    if (detail?.kind === 'nested' && detail.page.path.length && inventory()) {
      const parentPath = detail.page.path.slice(0, -1) as Path;
      if (parentPath.length === 0) {
        const group = selectedGroup();
        if (group) void readGroupFields(group, inventory()!.source);
      } else {
        void readNestedFields(detail.instance, inventory()!.source, parentPath);
      }
    } else {
      selected.set(null);
      detailFields.set(null);
    }
    return false;
  };
  const syncSourceRevision = (nextSource: DeploymentRef) => {
    batch(() => {
      const inv = inventory();
      if (
        inv &&
        inv.source.stateDomain === nextSource.stateDomain &&
        inv.source.deployment === nextSource.deployment
      ) {
        inventory.set({ ...inv, source: nextSource });
      }
      const detail = detailFields();
      if (detail?.kind === 'nested') {
        if (
          detail.page.source.stateDomain === nextSource.stateDomain &&
          detail.page.source.deployment === nextSource.deployment
        ) {
          detailFields.set({
            ...detail,
            page: { ...detail.page, source: nextSource },
          });
        }
      } else if (detail?.kind === 'group') {
        detailFields.set({
          kind: 'group',
          pages: detail.pages.map((entry) =>
            entry.page.source.stateDomain === nextSource.stateDomain &&
            entry.page.source.deployment === nextSource.deployment
              ? { ...entry, page: { ...entry.page, source: nextSource } }
              : entry,
          ),
        });
      }
    });
  };
  const resolveEntryBindings = async (
    source: DeploymentRef,
    pkg: PackageRef,
    usePackage: PackageUse,
    localHosts?: Map<string | null, string>,
    selfHostKey?: string | null,
    onlyImports?: ReadonlySet<string>,
    excludeRoots?: ReadonlySet<string>,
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
      if (onlyImports && !onlyImports.has(imp.name)) continue;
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
            !(excludeRoots && targetReferencesAnyRoot(candidate.target, excludeRoots)) &&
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
      const scope = communityScopeForCategory(communityCategory());
      void loadCommunity(communityQuery().trim(), 1, locale, scope);
    },
    loadMoreCommunity(locale: string) {
      const term = communityQuery().trim();
      const scope = communityScopeForCategory(communityCategory());
      const key = communityCacheKey(term, locale, scope);
      if (communityBusy() || !communityMore() || communityKey !== key || communityPage < 1) return;
      void loadCommunity(term, communityPage + 1, locale, scope);
    },
    snapshot(): PluginSettingsSnapshot {
      return {
        inventory: inventory(),
        selected: selected(),
        detailFields: detailFields(),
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
    selectedGroup,
    detailFields,
    editor,
    query,
    loading,
    busy: operations.busy,
    disabled,
    action,
    navigation: () => JSON.stringify(action()),
    title: () =>
      editor()
        ? tr('Plugin setting')
        : selectedGroup()
          ? pluginTitle(selectedGroup()!.primary)
          : tr('Plugins'),
    installingCommunity,
    updatingCommunity,
    checkingUpdate,
    removingGroup,
    confirmingRemove,
    removeError,
    updateFeedback,
    communityGroup(repo: string, packageId?: string | null) {
      return findCommunityGroup(allGroups(), repo, packageId, installedCommunityIds());
    },
    marketplaceInstalledGroup(repo: string, packageId?: string | null) {
      return findInstalledGroupForCommunityRepo(
        allGroups(),
        repo,
        packageId,
        installedCommunityIds(),
      );
    },
    installedRoomPackage(repo: string, packageId?: string | null) {
      const rooms = installedRoomPackages();
      const ids = installedCommunityIds();
      const candidate = packageId || ids[repo] || null;
      const pkg = candidate && rooms.get(candidate);
      return pkg ? { packageId: pkg.package.id, version: pkg.version ?? null } : null;
    },
    communityInstance(repo: string, packageId?: string | null) {
      return this.communityGroup(repo, packageId)?.primary;
    },
    communityRepoForGroup(group: PluginEntryGroup): CommunityPluginRepo | null {
      const inspected = Object.values(inspectedRepos());
      const ids = installedCommunityIds();
      return (
        matchCommunityRepo(group, inspected, ids) ?? matchCommunityRepo(group, communityRows(), ids)
      );
    },
    communitySlugForGroup(group: PluginEntryGroup): string | null {
      const combined = [...Object.values(inspectedRepos()), ...communityRows()];
      return resolveCommunityRepoSlug(group, combined, installedCommunityIds());
    },
    updateAvailableForGroup(group: PluginEntryGroup) {
      const repo = this.communityRepoForGroup(group);
      if (!repo || !hasAvailableUpdate(group, repo)) return null;
      return {
        repo,
        transition: formatVersionTransition(groupInstalledVersion(group), repo.version),
      };
    },
    async checkGroupUpdate(group: PluginEntryGroup, locale: string) {
      if (!isRemovablePluginGroup(group)) return;
      const slug = this.communitySlugForGroup(group);
      if (
        !slug ||
        disabled() ||
        checkingUpdate() !== null ||
        updatingCommunity() !== null ||
        confirmingRemove() !== null ||
        removingGroup() !== null
      ) {
        return;
      }
      const generation = ++updateCheckGeneration;
      checkingUpdate.set(group.id);
      if (updateFeedback()?.groupId === group.id) updateFeedback.set(null);
      try {
        const found = await nativeHost.communityPlugin(slug, locale);
        if (!alive || generation !== updateCheckGeneration || updatingCommunity() !== null) return;
        const currentGroup = allGroups().find((candidate) => candidate.id === group.id);
        if (!currentGroup || !isRemovablePluginGroup(currentGroup)) return;
        const key = found.name.toLowerCase();
        inspectedRepos.set({ ...inspectedRepos(), [key]: found });
        if (communityRows().some((row) => row.name.toLowerCase() === key)) {
          communityRows.set(
            communityRows().map((row) => (row.name.toLowerCase() === key ? found : row)),
          );
        }
        if (found.id && found.id === currentGroup.primary.package.id) {
          installedCommunityIds.set({ ...installedCommunityIds(), [found.name]: found.id });
        }
        if (generation !== updateCheckGeneration || updatingCommunity() !== null) return;
        if (!found.installable) {
          updateFeedback.set({
            groupId: currentGroup.id,
            kind: 'unavailable',
            text: tr('No published release found for this plugin.'),
          });
        } else if (hasAvailableUpdate(currentGroup, found)) {
          const transition = formatVersionTransition(
            groupInstalledVersion(currentGroup),
            found.version,
          );
          updateFeedback.set({
            groupId: currentGroup.id,
            kind: 'available',
            text: transition ?? tr('Update available'),
          });
        } else if (groupInstalledVersion(currentGroup) && found.version) {
          updateFeedback.set({
            groupId: currentGroup.id,
            kind: 'up_to_date',
            text: tr('Already up to date.'),
          });
        } else {
          const remoteLabel = formatVersionLabel(found.version);
          updateFeedback.set({
            groupId: currentGroup.id,
            kind: 'verify',
            text: remoteLabel
              ? tr('Latest release: {version}', { version: remoteLabel })
              : tr('Release available to verify and install.'),
          });
        }
      } catch (reason) {
        if (
          alive &&
          generation === updateCheckGeneration &&
          updatingCommunity() === null &&
          allGroups().some((candidate) => candidate.id === group.id)
        ) {
          updateFeedback.set({
            groupId: group.id,
            kind: 'error',
            text: renderText(errorText(reason, 'Could not check for plugin updates.')),
          });
        }
      } finally {
        if (alive && generation === updateCheckGeneration && checkingUpdate() === group.id) {
          checkingUpdate.set(null);
        }
      }
    },
    updateCommunityRoom(repo: string) {
      if (disabled() || !/^[\w.-]+\/[\w.-]+$/.test(repo)) return;
      return operations.run(
        async () => {
          updatingCommunity.set(repo);
          try {
            await installCommunityRoomPlugin(host, repo);
            await load();
          } finally {
            updatingCommunity.set(null);
          }
        },
        { background: true },
      );
    },
    updateCommunity(repo: string, targetGroup?: PluginEntryGroup) {
      const current = inventory();
      const group = targetGroup ?? this.communityGroup(repo);
      if (
        !current ||
        !group ||
        !isRemovablePluginGroup(group) ||
        !isGroupFromCommunityRepo(group, repo, installedCommunityIds()) ||
        disabled() ||
        !/^[\w.-]+\/[\w.-]+$/.test(repo)
      ) {
        return;
      }
      return operations.run(
        async () => {
          updateCheckGeneration += 1;
          checkingUpdate.set(null);
          updatingCommunity.set(repo);
          if (updateFeedback()?.groupId === group.id) updateFeedback.set(null);
          const keepSelected = selected()?.instance ?? null;
          let reloadAfter = false;
          try {
            const downloaded = await operations.mutate('management', 'installUrl', {
              expectedRevision: current.source.revision,
              url: 'https://github.com/' + repo + '/releases/latest/download/plugin.maka-plugin',
            });
            if (downloaded.status !== 'committed') {
              if (downloaded.status === 'conflict') reloadAfter = true;
              throw new Error(
                downloaded.diagnostic ?? downloaded.reason ?? tr('Refresh and try again.'),
              );
            }
            const source = downloaded.value.source;
            const pkg = downloaded.value.package;
            const entries = downloaded.value.entries;
            // installUrl commits a new deployment revision; synchronize cached inventory and
            // detailFields immediately so subsequent actions never send a stale revision on
            // same-revision returns or editComposition failures.
            syncSourceRevision(source);
            if (pkg.id === group.primary.package.id) {
              installedCommunityIds.set({
                ...installedCommunityIds(),
                [repo]: pkg.id,
              });
            }

            if (isGroupAtRevision(group, pkg, entries)) {
              const name = pluginTitle(group.primary);
              operations.notice.set(tr('{name} is already up to date.', { name }));
              updateFeedback.set({
                groupId: group.id,
                kind: 'up_to_date',
                text: tr('Already up to date.'),
              });
              return;
            }

            const takenNames = new Set(
              current.instances
                .filter((item) => item.path.length === 1)
                .map((item) => item.path[0]),
            );
            const plan = planInPlaceUpgrade({
              group,
              pkg,
              entries,
              takenNames,
            });

            const insertBindings = new Map<string, Record<string, Target[]>>();
            for (const insert of plan.insertions) {
              const bindings = await resolveEntryBindings(
                source,
                pkg,
                insert.usePackage,
                plan.localHosts.size > 0 ? plan.localHosts : undefined,
                insert.hostKey,
                undefined,
                plan.removedNames.size > 0 ? plan.removedNames : undefined,
              );
              insertBindings.set(insert.name, bindings);
            }

            const updateBindings = new Map<string, Record<string, Target[]>>();
            for (const update of plan.updates) {
              const [oldSettings, newSettings] = await Promise.all([
                host.query('management', 'packageSettings', {
                  source,
                  package: update.member.package,
                  usePackage: update.usePackage,
                  path: [],
                  changes: [],
                }),
                host.query('management', 'packageSettings', {
                  source,
                  package: pkg,
                  usePackage: update.usePackage,
                  path: [],
                  changes: [],
                }),
              ]);
              const oldImportNames = new Set(oldSettings.imports.map((imp) => imp.name));
              const addedImports = new Set(
                newSettings.imports
                  .map((imp) => imp.name)
                  .filter((name) => !oldImportNames.has(name)),
              );
              const staleImports = new Map<
                string,
                {
                  current: Target[];
                  cardinality:
                    | { kind: 'one' }
                    | { kind: 'optional' }
                    | { kind: 'many'; max?: number | null };
                }
              >();
              if (plan.removedNames.size > 0) {
                for (const imp of newSettings.imports) {
                  if (!oldImportNames.has(imp.name)) continue;
                  const existingPage = await host.query('management', 'bindingCandidates', {
                    source,
                    consumer: { kind: 'root', name: update.name },
                    import: imp.name,
                    includePackages: false,
                  });
                  if (
                    existingPage.current.some((target) =>
                      targetReferencesAnyRoot(target, plan.removedNames),
                    )
                  ) {
                    staleImports.set(imp.name, {
                      current: [...existingPage.current],
                      cardinality: imp.cardinality,
                    });
                  }
                }
              }
              const importsToResolve = new Set([...addedImports, ...staleImports.keys()]);
              if (importsToResolve.size > 0) {
                const resolved = await resolveEntryBindings(
                  source,
                  pkg,
                  update.usePackage,
                  plan.localHosts.size > 0 ? plan.localHosts : undefined,
                  update.hostKey,
                  importsToResolve,
                  plan.removedNames.size > 0 ? plan.removedNames : undefined,
                );
                const memberBindings: Record<string, Target[]> = {};
                for (const name of addedImports) {
                  if (resolved[name]) memberBindings[name] = resolved[name];
                }
                for (const [name, stale] of staleImports) {
                  const reconciled = reconcileExistingImportTargets({
                    currentTargets: stale.current,
                    removedNames: plan.removedNames,
                    replacementTargets: resolved[name] ?? [],
                    cardinality: stale.cardinality,
                  });
                  if (reconciled !== null) memberBindings[name] = reconciled;
                }
                if (Object.keys(memberBindings).length > 0) {
                  updateBindings.set(update.name, memberBindings);
                }
              }
            }

            let nextAgentToolProviders: Target[] | null = null;
            const agentInstance = current.instances.find(
              (item) => item.path.length === 1 && item.path[0] === 'agent',
            );
            const managedHostNames = new Set<string>([
              ...plan.localHosts.values(),
              ...plan.removedNames,
            ]);
            if (managedHostNames.size > 0 && agentInstance) {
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
                    includePackages: plan.localHosts.size > 0,
                    ...(after ? { after } : {}),
                  });
                  if (currentTargets === null) currentTargets = [...page.current];
                  for (const candidate of page.candidates) {
                    if (candidate.kind === 'package' && same(candidate.package, pkg)) {
                      const targetInstance = plan.localHosts.get(candidate.hostEntry ?? null);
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
                if (currentTargets !== null) {
                  const maxTargets =
                    tpImport.cardinality.kind === 'many' ? (tpImport.cardinality.max ?? null) : 1;
                  nextAgentToolProviders = reconcileAgentToolProviders({
                    currentTargets,
                    managedHostNames,
                    matchedTargets,
                    maxTargets,
                  });
                }
              }
            }

            const edits = buildUpgradeCompositionEdits({
              plan,
              updateBindings,
              insertBindings,
              nextAgentToolProviders,
            });
            const edited = await operations.mutate('management', 'editComposition', {
              expectedRevision: source.revision,
              edits,
            });
            if (edited.status !== 'committed') {
              if (edited.status === 'conflict') reloadAfter = true;
              throw new Error(edited.diagnostic ?? edited.reason ?? tr('Refresh and try again.'));
            }
            reloadAfter = true;
            await host.refresh();
            operations.notice.set(tr('{name} updated.', { name: pluginTitle(group.primary) }));
          } catch (reason) {
            if (alive && selectedGroup()?.id === group.id) {
              updateFeedback.set({
                groupId: group.id,
                kind: 'error',
                text: renderText(errorText(reason, 'Could not update the plugin.')),
              });
              return;
            }
            if (alive && updateFeedback()?.groupId === group.id) updateFeedback.set(null);
            throw reason;
          } finally {
            try {
              if (reloadAfter) {
                if (visible()) await load(keepSelected);
                else inventory.set(null);
              }
            } finally {
              updatingCommunity.set(null);
            }
          }
        },
        { background: true },
      );
    },
    requestRemove(group: PluginEntryGroup) {
      if (disabled() || editor() || checkingUpdate() !== null || !isRemovablePluginGroup(group)) {
        return;
      }
      removeError.set('');
      confirmingRemove.set(group);
    },
    cancelRemove() {
      if (removingGroup()) return;
      confirmingRemove.set(null);
      removeError.set('');
    },
    confirmRemove() {
      const group = confirmingRemove();
      const current = inventory();
      if (!group || !current || disabled() || !isRemovablePluginGroup(group)) return;
      return operations.run(async () => {
        removingGroup.set(group.id);
        removeError.set('');
        try {
          let currentToolProviders: Target[] | null = null;
          const agentInstance = current.instances.find(
            (item) => item.path.length === 1 && item.path[0] === 'agent',
          );
          if (agentInstance) {
            try {
              const page = await host.query('management', 'bindingCandidates', {
                source: current.source,
                consumer: { kind: 'root', name: 'agent' },
                import: 'toolProviders',
                includePackages: false,
              });
              currentToolProviders = [...page.current];
            } catch {
              currentToolProviders = null;
            }
          }
          const edits = buildRemovePluginEdits(group, currentToolProviders);
          const removed = await operations.mutate('management', 'editComposition', {
            expectedRevision: current.source.revision,
            edits,
          });
          if (removed.status === 'conflict') {
            throw new UiError(
              'Plugin configuration changed elsewhere. Discard this edit and refresh before trying again.',
            );
          }
          if (removed.status === 'rejected') {
            throw new UiError('Plugin change rejected: {reason}', {
              reason: removed.diagnostic ?? removed.reason,
            });
          }
          const name = pluginTitle(group.primary);
          updateCheckGeneration += 1;
          batch(() => {
            cancelRead();
            confirmingRemove.set(null);
            removeError.set('');
            checkingUpdate.set(null);
            updateFeedback.set(null);
            editor.set(null);
            selected.set(null);
            detailFields.set(null);
            inventory.set(null);
          });
          await host.refresh();
          operations.notice.set(tr('{name} removed.', { name }));
          if (visible()) await load();
        } catch (reason) {
          if (alive) {
            removeError.set(errorText(reason, 'Could not remove the plugin.'));
          }
        } finally {
          if (alive) removingGroup.set(null);
        }
      });
    },
    installCommunity(repo: string) {
      const current = inventory();
      if (!current || disabled() || !/^[\w.-]+\/[\w.-]+$/.test(repo)) return;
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
            if (
              !current.instances.some((item) => item.package.id === downloaded.value.package.id)
            ) {
              const baseName = 'community-' + repo.toLowerCase().replace('/', '--');
              const taken = new Set(
                current.instances
                  .filter((item) => item.path.length === 1)
                  .map((item) => item.path[0]),
              );
              const source = downloaded.value.source;
              const pkg = downloaded.value.package;
              const entries = downloaded.value.entries;
              const hasComposition = Boolean(entries?.composition);
              const hasHost = Boolean(entries?.host);
              const namedHosts = entries?.hosts ?? [];
              const hasUi = entries ? Boolean(entries.ui) : true;
              const hasRoomSpaces = (entries?.roomSpaces?.length ?? 0) > 0;
              const edits: CompositionChange[] = [];
              const localHosts = new Map<string | null, string>();

              if (hasComposition) {
                const groupBase = allocateGroupBase(baseName, [''], taken);
                const bindings = await resolveEntryBindings(source, pkg, 'composition');
                edits.push({
                  kind: 'insert',
                  name: groupBase,
                  package: pkg,
                  usePackage: 'composition',
                  settings: [],
                  bindings,
                });
              } else {
                const suffixes: string[] = [];
                if (hasHost) suffixes.push('');
                for (const entryName of namedHosts) suffixes.push(`-${entryName}`);
                const hasHosts = hasHost || namedHosts.length > 0;
                if (hasUi) suffixes.push(hasHosts ? '-ui' : '');
                const groupBase = allocateGroupBase(baseName, suffixes, taken);
                const hostSpecs: {
                  entryKey: string | null;
                  instanceName: string;
                  usePackage: PackageUse;
                }[] = [];
                if (hasHost) {
                  hostSpecs.push({
                    entryKey: null,
                    instanceName: groupBase,
                    usePackage: 'host',
                  });
                }
                for (const entryName of namedHosts) {
                  hostSpecs.push({
                    entryKey: entryName,
                    instanceName: `${groupBase}-${entryName}`,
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
                  const uiName = localHosts.size > 0 ? `${groupBase}-ui` : groupBase;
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
                if (hasRoomSpaces) {
                  installedCommunityIds.set({
                    ...installedCommunityIds(),
                    [repo]: downloaded.value.package.id,
                  });
                  await refreshRoomPackages();
                  await host.refresh();
                  return;
                }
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
              installedCommunityIds.set({
                ...installedCommunityIds(),
                [repo]: downloaded.value.package.id,
              });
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
    filteredGroups: computed(() => {
      const needle = query().toLowerCase();
      if (!needle) return allGroups();
      return allGroups().filter((group) =>
        group.members.some((instance) =>
          `${pluginTitle(instance)} ${instance.path.join('/')} ${instance.package.id}`
            .toLowerCase()
            .includes(needle),
        ),
      );
    }),
    activate() {
      if (!alive || enabled()) return;
      enabled.set(true);
      rootUi.activate();
      cancelRead();
      if (!editor()) void load();
    },
    deactivate() {
      enabled.set(false);
      cancelRead();
      if (communityTimer !== null) {
        clearCommunityTimer();
        if (communityInFlightKey === null) communityBusy.set(false);
      }
      confirmingRemove.set(null);
      removeError.set('');
      discarding.clear();
    },
    reset() {
      updateCheckGeneration += 1;
      cancelRead();
      discarding.clear();
      confirmingRemove.set(null);
      removeError.set('');
      checkingUpdate.set(null);
      updateFeedback.set(null);
      editor.set(null);
      inventory.set(null);
      detailFields.set(null);
      if (visible()) void load();
    },
    back,
    returnToRoot() {
      cancelRead();
      closeEditor();
      confirmingRemove.set(null);
      removeError.set('');
      selected.set(null);
      detailFields.set(null);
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
    async loadMore(request: PluginAction, targetInstance: InstanceId) {
      const detail = detailFields();
      const entry =
        detail?.kind === 'nested'
          ? same(detail.instance.instance, targetInstance)
            ? { instance: detail.instance, page: detail.page }
            : null
          : detail?.kind === 'group'
            ? (detail.pages.find((item) => same(item.instance.instance, targetInstance)) ?? null)
            : null;
      const page = entry?.page;
      const pageKey = page ? JSON.stringify(page.instance) : null;
      if (
        !current(request) ||
        loading() ||
        !page ||
        !pageKey ||
        paging.has(pageKey) ||
        page.next == null
      ) {
        return;
      }
      const reading = generation;
      const after = page.next;
      paging.set(pageKey, 'loading');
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
        paging.delete(pageKey);
        const merged = { ...next, fields: [...page.fields, ...next.fields] };
        const latest = detailFields();
        if (latest?.kind === 'nested' && same(latest.instance.instance, page.instance)) {
          detailFields.set({ kind: 'nested', instance: latest.instance, page: merged });
        } else if (latest?.kind === 'group') {
          detailFields.set({
            kind: 'group',
            pages: latest.pages.map((item) =>
              same(item.instance.instance, page.instance) ? { ...item, page: merged } : item,
            ),
          });
        }
      } catch (reason) {
        if (visible() && reading === generation) {
          paging.set(pageKey, 'failed');
          operations.report(reason);
        }
      }
    },
    open({ request, instance }: { request: PluginAction; instance: InstanceId }) {
      if (!current(request) || disabled() || selected()) return;
      const target = inventory()!.instances.find((item) => same(item.instance, instance));
      if (!target) return;
      const group = groupFor(target)!;
      cancelRead();
      selected.set(group.primary);
      detailFields.set(null);
      void readGroupFields(group, inventory()!.source);
    },
    group({
      request,
      key,
      instance,
    }: {
      request: PluginAction;
      key: string;
      instance: InstanceId;
    }) {
      const detail = detailFields();
      const entry =
        detail?.kind === 'nested'
          ? same(detail.instance.instance, instance)
            ? { instance: detail.instance, page: detail.page }
            : null
          : detail?.kind === 'group'
            ? (detail.pages.find((item) => same(item.instance.instance, instance)) ?? null)
            : null;
      const field = entry?.page.fields.find((item) => item.key === key);
      if (
        !current(request) ||
        disabled() ||
        editor() ||
        !entry ||
        !field?.editable ||
        !['object', 'array'].includes(field.kind)
      )
        return;
      cancelRead();
      void readNestedFields(entry.instance, inventory()!.source, [...entry.page.path, key] as Path);
    },
    edit({ request, key, instance }: { request: PluginAction; key: string; instance: InstanceId }) {
      const detail = detailFields();
      const entry =
        detail?.kind === 'nested'
          ? same(detail.instance.instance, instance)
            ? { instance: detail.instance, page: detail.page }
            : null
          : detail?.kind === 'group'
            ? (detail.pages.find((item) => same(item.instance.instance, instance)) ?? null)
            : null;
      const field = entry?.page.fields.find((item) => item.key === key);
      if (
        !current(request) ||
        disabled() ||
        editor() ||
        !entry ||
        !field?.editable ||
        ['object', 'array', 'unsupported'].includes(field.kind)
      )
        return;
      batch(() => {
        view.set(view() + 1);
        editor.set({
          instance: entry.instance,
          path: entry.page.path,
          field,
          value: initialValue(field),
        });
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
            instance: form.instance.instance,
            changes: [{ path: [...form.path, form.field.key], value }],
          }),
        );
      });
    },
    toggle({ request, enabled: next }: { request: PluginAction; enabled: boolean }) {
      const group = selectedGroup();
      if (!current(request) || disabled() || editor() || !group || request.revision === null) {
        return;
      }
      const targets = next
        ? group.members.filter((member) => member.disabled && !member.parentDisabled)
        : group.members.filter((member) => !member.disabled);
      if (targets.length === 0) return;
      const [primary, ...rest] = targets;
      return operations.run(async () => {
        if (!current(request)) return;
        await settle(
          await operations.mutate('management', 'setEnabled', {
            expectedRevision: request.revision,
            instance: primary.instance,
            enabled: next,
            ...(rest.length > 0 ? { related: rest.map((member) => member.instance) } : {}),
          }),
        );
      });
    },
  };
}
export type PluginSettingsOwner = ReturnType<typeof createPluginSettings>;
