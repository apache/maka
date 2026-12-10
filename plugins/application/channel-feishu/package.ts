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
import { FEISHU_CONTROL_CONTRACT, FEISHU_PACKAGE_ID } from './contract.js';

export default localizePackage({
  schemaVersion: 1,
  id: FEISHU_PACKAGE_ID,
  displayName: 'Feishu / Lark',
  icon: 'conversation',
  description: 'Connect Feishu / Lark bots via long connection for messaging and sender pairing.',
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
        feishu: required(FEISHU_CONTROL_CONTRACT),
      },
    },
    ui: {
      module: 'ui/index.js',
      configuration: empty,
      imports: {
        settings: one(sdk.contracts.settings),
        feishu: one(FEISHU_CONTROL_CONTRACT),
      },
      contributions: {
        settings: {
          kind: 'settings',
          title: localizedTitle('Feishu / Lark'),
          section: 'channels',
        },
      },
    },
  },
});
