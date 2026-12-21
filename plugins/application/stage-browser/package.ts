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
import { empty, localizePackage, localizedTitle, required } from '../../shared/package.js';
import {
  STAGE_BROWSER_CONTROL_CONTRACT,
  STAGE_BROWSER_OPEN_PRESENTATION,
  STAGE_BROWSER_PACKAGE_ID,
} from './contract.js';

export default localizePackage({
  schemaVersion: 1,
  id: STAGE_BROWSER_PACKAGE_ID,
  displayName: 'Stage Browser',
  icon: 'globe',
  description:
    'Optional lightweight built-in web browser in the right Stage with multi-tab browsing, strict URL validation, and Agent preview opening.',
  application: {
    host: {
      implementation: {
        kind: 'javascript',
        module: 'host.js',
        realm: 'dedicated',
      },
      configuration: empty,
      imports: {},
      exports: {
        tools: required(sdk.contracts.toolProvider),
        control: required(STAGE_BROWSER_CONTROL_CONTRACT),
      },
    },
    ui: {
      module: 'ui/index.js',
      configuration: empty,
      imports: {
        control: {
          contract: STAGE_BROWSER_CONTROL_CONTRACT,
          cardinality: { kind: 'optional' },
        },
      },
      contributions: {
        browser: {
          kind: 'stage',
          title: localizedTitle('Browser'),
          icon: 'globe',
          shortcut: 'shift+mod+b',
          order: 25,
          singleton: true,
          launchpad: true,
        },
        'open-browser': {
          kind: 'command',
          title: localizedTitle('Open Browser'),
          description: localizedTitle('Open the built-in Stage web browser'),
          order: 25,
        },
        'browser-open': {
          kind: 'tool_renderer',
          presentation: STAGE_BROWSER_OPEN_PRESENTATION,
          title: localizedTitle('Open in Browser'),
        },
      },
    },
  },
});
