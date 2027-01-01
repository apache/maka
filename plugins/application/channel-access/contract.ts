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

import type { Contract } from '../../../packages/plugin-sdk/src/index.js';
export const providers = ['feishu', 'slack', 'dingtalk', 'discord', 'telegram'] as const;
export type SavedAccount = { accountId: string; generation: number };
export const accountProperties = {
  accountId: { type: 'string', format: 'uuid' },
  generation: { type: 'integer', minimum: 1, maximum: Number.MAX_SAFE_INTEGER },
};
export const channelAccess = {
  name: 'maka.channel.Access',
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      testSaved: {
        mode: 'query',
        input: {
          type: 'object',
          properties: { ...accountProperties, provider: { type: 'string', enum: [...providers] } },
          required: ['accountId', 'generation', 'provider'],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: { ok: { type: 'boolean' } },
          required: ['ok'],
          additionalProperties: false,
        },
        resources: {},
      },
    },
  },
} satisfies Contract;
