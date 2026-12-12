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

export const DINGTALK_PACKAGE_ID = 'maka.channel.dingtalk' as const;
export const DINGTALK_CHANNEL_KIND = 'dingtalk' as const;
export const DINGTALK_DEFAULT_API_BASE_URL = 'https://api.dingtalk.com' as const;
export const DINGTALK_CONTROL_CONTRACT_NAME = 'maka.channel.dingtalk.Control' as const;

export type DingTalkChatScope = 'p2p' | 'p2p_and_group_mentions';

export interface TestConnectionInput {
  accountId?: string | null;
  generation?: number | null;
  clientId?: string | null;
  clientSecret?: string | null;
  apiBaseUrl?: string | null;
}

export interface TestConnectionOutput {
  ok: boolean;
  apiBaseUrl?: string;
  streamReady?: boolean;
  errorCode?: string;
  message?: string;
}

export interface ReconcileNowOutput {
  activeAccounts: number;
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

export const DINGTALK_CONTROL_CONTRACT: Contract = {
  name: DINGTALK_CONTROL_CONTRACT_NAME,
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      testConnection: {
        mode: 'query',
        input: {
          type: 'object',
          properties: {
            accountId: { type: ['string', 'null'] },
            generation: { type: ['integer', 'null'], minimum: 1 },
            clientId: { type: ['string', 'null'] },
            clientSecret: { type: ['string', 'null'] },
            apiBaseUrl: { type: ['string', 'null'] },
          },
          required: [],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            ok: { type: 'boolean' },
            apiBaseUrl: { type: 'string' },
            streamReady: { type: 'boolean' },
            errorCode: { type: 'string' },
            message: { type: 'string' },
          },
          required: ['ok'],
          additionalProperties: false,
        },
        resources: {},
      },
      reconcileNow: {
        mode: 'mutation',
        input: emptyInputSchema,
        output: {
          type: 'object',
          properties: {
            activeAccounts: { type: 'integer', minimum: 0 },
          },
          required: ['activeAccounts'],
          additionalProperties: false,
        },
        resources: {},
      },
    },
  },
};
