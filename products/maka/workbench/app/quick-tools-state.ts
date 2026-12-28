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

import type {
  DeploymentRef,
  InstanceId,
  InstanceSetEnabled,
  ManagedInstance,
  ManagementResultForDeploymentRef,
  UiContribution,
  UiText,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  groupEnabledState,
  groupManagedInstances,
  type PluginEntryGroup,
} from './pluginGrouping.ts';

export const QUICK_TOOL_VIEW_CONTRACT = 'maka.quick-launcher.tool';
export const QUICK_PANEL_VIEW_CONTRACT = 'maka.quick-launcher.panel';
export const LEGACY_DISABLED_PLUGINS_KEY = 'maka.quick-launcher.disabled-plugins';

const LEGACY_CONVERSATIONS_PLUGIN_KEY = JSON.stringify(['conversations-ui']);
const CURRENT_QUICK_CHAT_PLUGIN_KEY = JSON.stringify(['quick-chat-ui']);
const CURRENT_QUICK_NOTES_PLUGIN_KEY = JSON.stringify(['quick-notes-ui']);
const LEGACY_LIBRARY_INSTANCE_KEY = JSON.stringify(['quick-library-ui']);
const LEGACY_LIBRARY_NOTES_SUB_KEY = JSON.stringify(['quick-library-ui', 'notes']);
const LEGACY_LIBRARY_SUB_KEYS = [
  JSON.stringify(['quick-library-ui', 'links']),
  JSON.stringify(['quick-library-ui', 'snippets']),
] as const;

export function migrateDisabledPlugins(keys: readonly string[]): {
  value: string[];
  migrated: boolean;
} {
  const next = new Set(keys);
  let migrated = false;
  if (next.delete(LEGACY_CONVERSATIONS_PLUGIN_KEY)) {
    next.add(CURRENT_QUICK_CHAT_PLUGIN_KEY);
    migrated = true;
  }
  if (next.delete(LEGACY_LIBRARY_NOTES_SUB_KEY)) {
    next.add(CURRENT_QUICK_NOTES_PLUGIN_KEY);
    migrated = true;
  }
  const matchedSubKeys = LEGACY_LIBRARY_SUB_KEYS.filter((key) => next.has(key));
  if (matchedSubKeys.length > 0) {
    for (const key of matchedSubKeys) next.delete(key);
    if (matchedSubKeys.length === LEGACY_LIBRARY_SUB_KEYS.length) {
      next.add(LEGACY_LIBRARY_INSTANCE_KEY);
    }
    migrated = true;
  }
  return { value: [...next], migrated };
}

export interface QuickContributionLike {
  readonly id: string;
  readonly instance: {
    readonly instance?: readonly string[] | undefined;
    readonly path: readonly string[];
  };
}

export function sameStringArray(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((value, index) => value === right[index]);
}

function instanceIdentity(item: QuickContributionLike): readonly string[] {
  return item.instance.instance ?? item.instance.path;
}

export function resolveQuickToolPage<
  T extends QuickContributionLike,
  S extends QuickContributionLike,
>(tool: T, allTools: readonly T[], allSettings: readonly S[]): S | undefined {
  const target = instanceIdentity(tool);
  const siblingSettings = allSettings.filter((item) =>
    sameStringArray(instanceIdentity(item), target),
  );
  const matched = siblingSettings.find((item) => item.id === `${tool.id}Settings`);
  if (matched) return matched;
  const siblingTools = allTools.filter((item) => sameStringArray(instanceIdentity(item), target));
  return siblingTools.length === 1 ? siblingSettings[0] : undefined;
}

/** Tools that each bring a titled settings page stand alone in the list instead of under their plugin. */
export function toolsStandAlone(toolIds: readonly string[], settingsIds: readonly string[]) {
  return toolIds.length > 1 && toolIds.every((id) => settingsIds.includes(`${id}Settings`));
}

export interface StandaloneQuickTool {
  readonly id: string;
  readonly title: UiText;
}

/** Read from the declaration, so the tools keep their titles while their plugin is off. */
export function standaloneQuickTools(
  instance: Pick<ManagedInstance, 'contributions'>,
): StandaloneQuickTool[] {
  const declared = instance.contributions ?? {};
  const toolIds = Object.keys(declared).filter((id) => {
    const item = declared[id];
    return item?.kind === 'view' && item.contract === QUICK_TOOL_VIEW_CONTRACT;
  });
  const settingsIds = Object.keys(declared).filter((id) => declared[id]?.kind === 'settings');
  if (!toolsStandAlone(toolIds, settingsIds)) return [];
  return toolIds.flatMap((id) => {
    const page = declared[`${id}Settings`];
    return page?.kind === 'settings' ? [{ id, title: page.title }] : [];
  });
}

export interface QuickToolGroup<T> {
  readonly key: string;
  readonly pathKey: string;
  readonly primary: T;
  readonly tools: readonly T[];
}

export function groupQuickTools<
  T extends { readonly key: string; readonly instance: { readonly path: readonly string[] } },
>(tools: readonly T[]): QuickToolGroup<T>[] {
  const groups: { pathKey: string; tools: T[] }[] = [];
  const byPath = new Map<string, { pathKey: string; tools: T[] }>();
  for (const tool of tools) {
    const pathKey = JSON.stringify(tool.instance.path);
    let group = byPath.get(pathKey);
    if (!group) {
      group = { pathKey, tools: [] };
      byPath.set(pathKey, group);
      groups.push(group);
    }
    group.tools.push(tool);
  }
  return groups.map(({ pathKey, tools: members }) => ({
    key: members.length === 1 ? members[0]!.key : pathKey,
    pathKey,
    primary: members[0]!,
    tools: members,
  }));
}

function contributionValues(
  contributions: Readonly<Record<string, UiContribution | undefined>> | undefined,
): UiContribution[] {
  if (!contributions) return [];
  return Object.values(contributions).filter((item): item is UiContribution => item !== undefined);
}

export function isQuickToolInstance(instance: Pick<ManagedInstance, 'contributions'>): boolean {
  return contributionValues(instance.contributions).some(
    (item) => item.kind === 'view' && item.contract === QUICK_TOOL_VIEW_CONTRACT,
  );
}

function hasRootContribution(instance: Pick<ManagedInstance, 'contributions'>): boolean {
  return contributionValues(instance.contributions).some((item) => item.kind === 'root');
}

function isQuickToolOnlyContribution(item: UiContribution): boolean {
  if (item.kind === 'settings') return true;
  return (
    item.kind === 'view' &&
    (item.contract === QUICK_TOOL_VIEW_CONTRACT || item.contract === QUICK_PANEL_VIEW_CONTRACT)
  );
}

export function isPureQuickToolUiInstance(instance: {
  readonly contributions?: Readonly<Record<string, UiContribution | undefined>> | undefined;
}): boolean {
  const items = contributionValues(instance.contributions);
  return (
    items.some((item) => item.kind === 'view' && item.contract === QUICK_TOOL_VIEW_CONTRACT) &&
    items.every(isQuickToolOnlyContribution)
  );
}

export function quickToolGroups(instances: readonly ManagedInstance[]): PluginEntryGroup[] {
  return groupManagedInstances(instances).filter((group) =>
    group.members.some((member) => isQuickToolInstance(member)),
  );
}

export function quickToolToggleTargets(
  group: PluginEntryGroup,
  nextEnabled: boolean,
): ManagedInstance[] {
  const uiMembers = group.members.filter((member) => member.usePackage === 'ui');
  const dedicatedQuickPlugin =
    uiMembers.length > 0 && uiMembers.every((member) => isPureQuickToolUiInstance(member));
  const eligible = dedicatedQuickPlugin
    ? group.members.filter((member) => !hasRootContribution(member))
    : group.members.filter((member) => isPureQuickToolUiInstance(member));
  return nextEnabled
    ? eligible.filter((member) => member.disabled && !member.parentDisabled)
    : eligible.filter((member) => !member.disabled);
}

export function quickToolGroupEnabled(group: PluginEntryGroup): boolean {
  const uiMember = group.members.find((member) => isQuickToolInstance(member));
  if (uiMember) return !uiMember.disabled && !uiMember.parentDisabled;
  const state = groupEnabledState(group.members);
  return !state.allDisabled && !state.allParentDisabled;
}

export function disabledQuickToolPrefixes(instances: readonly ManagedInstance[]): string[] {
  const prefixes: string[] = [];
  for (const instance of instances) {
    if (!instance.disabled && !instance.parentDisabled) continue;
    const basePath = instance.path.join('/');
    for (const [id, declaration] of Object.entries(instance.contributions ?? {})) {
      if (declaration?.kind === 'view' && declaration.contract === QUICK_TOOL_VIEW_CONTRACT) {
        prefixes.push(`${basePath}/${id}/`);
      }
    }
  }
  return prefixes;
}

export function planLegacyDisabledMigration(
  rawKeys: readonly string[],
  instances: readonly ManagedInstance[],
): { targetsToDisable: InstanceId[] } {
  const hadLegacyWholeLibrary = rawKeys.includes(LEGACY_LIBRARY_INSTANCE_KEY);
  const { value: normalized } = migrateDisabledPlugins(rawKeys);
  const effective =
    hadLegacyWholeLibrary && !normalized.includes(CURRENT_QUICK_NOTES_PLUGIN_KEY)
      ? [...normalized, CURRENT_QUICK_NOTES_PLUGIN_KEY]
      : normalized;
  const paths: string[][] = [];
  for (const entry of effective) {
    try {
      const parsed: unknown = JSON.parse(entry);
      if (
        Array.isArray(parsed) &&
        parsed.every((part): part is string => typeof part === 'string')
      ) {
        paths.push(parsed);
      }
    } catch {
      // Ignore malformed individual entries; structural array validation happens at load boundary.
    }
  }
  if (paths.length === 0) return { targetsToDisable: [] };

  const seen = new Set<string>();
  const targetsToDisable: InstanceId[] = [];
  for (const group of quickToolGroups(instances)) {
    const matched = group.members.some((member) =>
      paths.some((path) => sameStringArray(member.path, path)),
    );
    if (!matched) continue;
    for (const target of quickToolToggleTargets(group, false)) {
      const key = JSON.stringify(target.instance);
      if (seen.has(key)) continue;
      seen.add(key);
      targetsToDisable.push(target.instance);
    }
  }
  return { targetsToDisable };
}

export interface QuickToolsInventory {
  readonly source: DeploymentRef;
  readonly instances: readonly ManagedInstance[];
}

export interface QuickToolsDeployment {
  instances(): Promise<QuickToolsInventory>;
  setEnabled(input: InstanceSetEnabled): Promise<ManagementResultForDeploymentRef>;
  watch?(
    source: DeploymentRef,
  ): Promise<{ next(): Promise<DeploymentRef | null>; close(): Promise<void> }>;
  busy?(): boolean;
  whenIdle?(): Promise<void>;
  onRecovered?(listener: () => void): () => void;
  onRecoveryError?(listener: (reason: unknown) => void): () => void;
}

export interface LegacyDisabledStorage {
  getItem(key: string): Promise<string | null>;
  removeItem(key: string): Promise<void>;
}

const MAX_MIGRATION_ATTEMPTS = 3;

function parseLegacyDisabledKeys(raw: string): string[] | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (
      !Array.isArray(parsed) ||
      !parsed.every((item): item is string => typeof item === 'string')
    ) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

export async function migrateLegacyDisabledPlugins(
  storage: LegacyDisabledStorage,
  deployment: QuickToolsDeployment,
): Promise<{ inventory: QuickToolsInventory; migrated: boolean }> {
  let inventory = await deployment.instances();
  const raw = await storage.getItem(LEGACY_DISABLED_PLUGINS_KEY);
  if (raw === null) return { inventory, migrated: false };
  const parsed = parseLegacyDisabledKeys(raw);
  if (parsed === null) {
    // Drop corrupted legacy JSON so startup converges instead of wedging every launch.
    await storage.removeItem(LEGACY_DISABLED_PLUGINS_KEY);
    return { inventory, migrated: true };
  }
  for (let attempt = 0; attempt < MAX_MIGRATION_ATTEMPTS; attempt += 1) {
    const { targetsToDisable } = planLegacyDisabledMigration(parsed, inventory.instances);
    if (targetsToDisable.length === 0) {
      await storage.removeItem(LEGACY_DISABLED_PLUGINS_KEY);
      return { inventory, migrated: true };
    }
    const [primary, ...related] = targetsToDisable;
    const result = await deployment.setEnabled({
      expectedRevision: inventory.source.revision,
      instance: primary!,
      enabled: false,
      ...(related.length > 0 ? { related } : {}),
    });
    if (result.status === 'conflict') {
      inventory = await deployment.instances();
      continue;
    }
    if (result.status === 'rejected') {
      throw new Error(result.diagnostic ?? result.reason ?? 'rejected');
    }
    await storage.removeItem(LEGACY_DISABLED_PLUGINS_KEY);
    return { inventory: await deployment.instances(), migrated: true };
  }
  throw new Error('Plugin configuration changed elsewhere.');
}

export function formatQuickToolSummary(options: {
  readonly enabled: boolean;
  readonly commandCount: number;
  readonly shortcuts: readonly string[];
  readonly aliases: readonly string[];
  readonly commandsLabel: (count: number) => string;
}): string | undefined {
  if (!options.enabled) return undefined;
  const shortcut = options.shortcuts.find((value) => value.trim().length > 0)?.trim();
  if (shortcut) return shortcut;
  const alias = options.aliases.find((value) => value.trim().length > 0)?.trim();
  if (alias) return alias;
  if (options.commandCount > 1) return options.commandsLabel(options.commandCount);
  return undefined;
}

export interface SharedSwitchFootnote {
  readonly key: string;
  readonly names: readonly string[];
}

export function collectSharedSwitchFootnotes(
  plugins: readonly {
    readonly key: string;
    readonly title: string;
    readonly group?: { readonly id: string } | null;
    readonly sharesSwitchWith: readonly string[];
  }[],
): readonly SharedSwitchFootnote[] {
  const byGroup = new Map<string, { key: string; names: string[] }>();
  for (const plugin of plugins) {
    if (plugin.sharesSwitchWith.length === 0) continue;
    const allNames = [plugin.title, ...plugin.sharesSwitchWith];
    const groupKey =
      plugin.group?.id ??
      `members:${[...new Set(allNames)].sort((left, right) => left.localeCompare(right)).join('\0')}`;
    let entry = byGroup.get(groupKey);
    if (!entry) {
      entry = { key: groupKey, names: [] };
      byGroup.set(groupKey, entry);
    }
    for (const name of allNames) {
      if (!entry.names.includes(name)) entry.names.push(name);
    }
  }
  return [...byGroup.values()];
}
