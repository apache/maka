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

import { localizedTitle } from '../../shared/manifest-i18n.js';

export const managementCommands = {
  memory: {
    kind: 'command',
    title: localizedTitle('Memory'),
    description: localizedTitle('Review and manage saved memories'),
    order: 51,
    trigger: 'memory',
  },
  skills: {
    kind: 'command',
    title: localizedTitle('Skills'),
    description: localizedTitle('Manage installed skills'),
    order: 52,
    trigger: 'skills',
  },
  mcp: {
    kind: 'command',
    title: localizedTitle('MCP servers'),
    description: localizedTitle('Configure MCP servers'),
    order: 53,
    trigger: 'mcp',
  },
  roles: {
    kind: 'command',
    title: localizedTitle('Roles'),
    description: localizedTitle('Manage agent roles'),
    order: 54,
    trigger: 'agents',
  },
} as const;
