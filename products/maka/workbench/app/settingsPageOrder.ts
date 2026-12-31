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

import type { UiContributionRef } from '../../../../packages/plugin-sdk/src/workbench.js';
import { sameValue } from '../../../../plugins/shared/value.ts';

export type SettingsPageRef = Pick<UiContributionRef, 'id' | 'instance'>;

export type SettingsSectionGroupId = 'application' | 'agent' | 'connections';

/** Built-in Settings package sections grouped semantically for the sidebar. */
export const SETTINGS_SECTION_GROUPS: ReadonlyArray<{
  readonly id: SettingsSectionGroupId;
  readonly ids: readonly string[];
}> = [
  {
    id: 'application',
    ids: ['general', 'dictation', 'imports', 'storage', 'system-permissions'],
  },
  {
    id: 'agent',
    ids: ['connections', 'roles', 'memory', 'skills', 'mcp', 'web-search'],
  },
  {
    id: 'connections',
    ids: ['channels', 'plugins', 'network', 'remote-access'],
  },
];

/** Contribution ids of the Settings package, in the order the sidebar lists them. */
export const DEFAULT_SETTINGS_PAGE_ORDER: readonly string[] = SETTINGS_SECTION_GROUPS.flatMap(
  (group) => group.ids,
);

const compareText = (left: string, right: string) => (left < right ? -1 : left > right ? 1 : 0);

/** Pages outside the default order follow it by id; `owner` is the Settings package's instance. */
export function sortSettingsPages<T extends SettingsPageRef>(
  pages: readonly T[],
  owner: SettingsPageRef['instance']['instance'],
): T[] {
  const rank = (page: T) => {
    // Other plugins may reuse a built-in page id.
    const index = sameValue(page.instance.instance, owner)
      ? DEFAULT_SETTINGS_PAGE_ORDER.indexOf(page.id)
      : -1;
    return index === -1 ? DEFAULT_SETTINGS_PAGE_ORDER.length : index;
  };
  return [...pages].sort(
    (left, right) =>
      rank(left) - rank(right) ||
      compareText(left.id, right.id) ||
      compareText(JSON.stringify(left.instance.instance), JSON.stringify(right.instance.instance)),
  );
}

/**
 * Group sorted Settings pages into Application, Agent, and Connections sections.
 * Built-in pages stay in their assigned group; Quick tools sits right after General
 * in Application; other plugin pages follow in Connections after built-in entries.
 */
export function groupSettingsPages<T extends SettingsPageRef>(
  pages: readonly T[],
  owner: SettingsPageRef['instance']['instance'],
  quickToolsId?: string,
): Array<{ id: SettingsSectionGroupId; items: T[] }> {
  const ordered = sortSettingsPages(pages, owner);
  const buckets = new Map<SettingsSectionGroupId, T[]>(
    SETTINGS_SECTION_GROUPS.map((group) => [group.id, []]),
  );
  const workbenchPages: T[] = [];
  for (const page of ordered) {
    if (quickToolsId !== undefined && (page.id === quickToolsId || page.id === 'bakaRealtime')) {
      workbenchPages.push(page);
      continue;
    }
    const assigned = sameValue(page.instance.instance, owner)
      ? SETTINGS_SECTION_GROUPS.find((group) => group.ids.includes(page.id))?.id
      : undefined;
    buckets.get(assigned ?? 'connections')!.push(page);
  }
  if (workbenchPages.length > 0) {
    const appItems = buckets.get('application')!;
    const generalIndex = appItems.findIndex(
      (item) => item.id === 'general' && sameValue(item.instance.instance, owner),
    );
    workbenchPages.sort((a, b) => Number(b.id === quickToolsId) - Number(a.id === quickToolsId));
    appItems.splice(generalIndex === -1 ? 0 : generalIndex + 1, 0, ...workbenchPages);
  }
  return SETTINGS_SECTION_GROUPS.map((group) => ({
    id: group.id,
    items: buckets.get(group.id)!,
  })).filter((group) => group.items.length > 0);
}
