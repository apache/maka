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
import { sameValue } from '../../../../plugins/shared/value';

export type SettingsPageRef = Pick<UiContributionRef, 'id' | 'instance'>;

/** Contribution ids of the Settings package, in the order the sidebar lists them. */
export const DEFAULT_SETTINGS_PAGE_ORDER: readonly string[] = [
  'general',
  'connections',
  'roles',
  'memory',
  'skills',
  'mcp',
  'plugins',
  'web-search',
  'channels',
  'dictation',
  'remote-access',
  'network',
  'imports',
  'storage',
  'system-permissions',
];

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
