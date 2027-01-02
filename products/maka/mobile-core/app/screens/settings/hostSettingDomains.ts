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

import type { MessageKey } from '../../locale';
import type { IconName } from '../../ui';

interface Row {
  domain: string;
  title: MessageKey;
  icon: IconName;
  badge: string;
  requires: readonly string[];
}

const groups = [
  {
    header: 'Assistant & models',
    rows: [
      {
        domain: 'bakaAppearance',
        title: 'Baka appearance',
        icon: 'baka',
        badge: 'primary',
        requires: ['settings'],
      },
      {
        domain: 'models',
        title: 'Models & Connections',
        icon: 'sparkles',
        badge: 'primary',
        requires: ['settings'],
      },
      {
        domain: 'general',
        title: 'General',
        icon: 'sliders',
        badge: 'offline',
        requires: ['settings', 'agent'],
      },
      {
        domain: 'roles',
        title: 'Roles',
        icon: 'users',
        badge: 'indigo',
        requires: ['agent'],
      },
      {
        domain: 'memory',
        title: 'Memory',
        icon: 'pin',
        badge: 'purple',
        requires: ['settings', 'agent'],
      },
    ],
  },
  {
    header: 'Extensions & channels',
    rows: [
      {
        domain: 'channels',
        title: 'Channels',
        icon: 'chat',
        badge: 'teal',
        requires: ['settings', 'management'],
      },
      {
        domain: 'plugins',
        title: 'Plugins',
        icon: 'puzzle',
        badge: 'purple',
        requires: ['management'],
      },
      {
        domain: 'mcp',
        title: 'MCP',
        icon: 'plug',
        badge: 'teal',
        requires: ['agent'],
      },
      {
        domain: 'skills',
        title: 'Skills',
        icon: 'book',
        badge: 'success',
        requires: ['skills'],
      },
      {
        domain: 'web_search',
        title: 'Web Search',
        icon: 'globe',
        badge: 'primary',
        requires: ['web'],
      },
    ],
  },
  {
    header: 'Computer content',
    rows: [
      { domain: 'notes', title: 'Notes', icon: 'file', badge: 'warning', requires: ['notes'] },
      {
        domain: 'automations',
        title: 'Automations',
        icon: 'clock',
        badge: 'indigo',
        requires: ['agent'],
      },
    ],
  },
  {
    header: 'Network',
    rows: [
      {
        domain: 'network',
        title: 'Network Proxy',
        icon: 'network',
        badge: 'warning',
        requires: ['settings'],
      },
    ],
  },
] as const satisfies readonly { header: MessageKey; rows: readonly Row[] }[];

export type HostSettingDomain = Exclude<
  (typeof groups)[number]['rows'][number]['domain'],
  'notes' | 'automations'
>;

export function hostSettingGroups(
  endpoints: readonly string[],
  showAutomations: boolean,
  showBakaAppearance: boolean,
) {
  return groups
    .map(({ header, rows }) => ({
      header,
      rows: rows.filter(
        (row) =>
          (row.domain !== 'bakaAppearance' || showBakaAppearance) &&
          (row.domain !== 'automations' || showAutomations) &&
          row.requires.every((endpoint) => endpoints.includes(endpoint)),
      ),
    }))
    .filter((group) => group.rows.length);
}
