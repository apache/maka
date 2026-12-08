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

const LEGACY_CONVERSATIONS_PLUGIN_KEY = JSON.stringify(['conversations-ui']);
const CURRENT_QUICK_CHAT_PLUGIN_KEY = JSON.stringify(['quick-chat-ui']);
const LEGACY_LIBRARY_INSTANCE_KEY = JSON.stringify(['quick-library-ui']);
const LEGACY_LIBRARY_SUB_KEYS = [
  JSON.stringify(['quick-library-ui', 'links']),
  JSON.stringify(['quick-library-ui', 'snippets']),
  JSON.stringify(['quick-library-ui', 'notes']),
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

function sameStringArray(left: readonly string[], right: readonly string[]): boolean {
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
