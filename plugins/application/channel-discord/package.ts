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

import * as sdk from '../../../packages/plugin-sdk/src/index.js';
import { empty, localizePackage, localizedTitle, one, required } from '../../shared/package.js';
import { DISCORD_CONTROL_CONTRACT, DISCORD_PACKAGE_ID } from './contract.js';

export default localizePackage({
  schemaVersion: 1,
  id: DISCORD_PACKAGE_ID,
  displayName: 'Discord',
  icon: 'conversation',
  description:
    'Connect Discord bots via Gateway v10 WebSocket for direct messages, server @mentions, and sender pairing.',
  application: {
    host: {
      implementation: {
        kind: 'javascript',
        module: 'host.js',
        realm: 'dedicated',
      },
      configuration: empty,
      imports: {
        channelRuntime: one(sdk.contracts.channelRuntime),
      },
      exports: {
        discord: required(DISCORD_CONTROL_CONTRACT),
      },
    },
    ui: {
      module: 'ui/index.js',
      configuration: empty,
      imports: {
        settings: one(sdk.contracts.settings),
        discord: one(DISCORD_CONTROL_CONTRACT),
      },
      contributions: {
        settings: {
          kind: 'settings',
          title: localizedTitle('Discord'),
          section: 'channels',
        },
      },
    },
  },
});
