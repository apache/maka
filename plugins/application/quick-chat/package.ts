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

import { contracts } from '../../../packages/plugin-sdk/src/index.js';
import { empty, localizePackage, one } from '../../shared/package.js';

export default localizePackage({
  schemaVersion: 1,
  id: 'maka.quick-chat',
  displayName: 'Quick Chat',
  icon: 'maka',
  description:
    'Chat with Maka Bot, resume recent sessions, or start a new conversation with a role from the quick launcher.',
  application: {
    ui: {
      module: 'ui/index.js',
      configuration: empty,
      imports: {
        agent: one(contracts.agent),
      },
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
      },
    },
  },
});
