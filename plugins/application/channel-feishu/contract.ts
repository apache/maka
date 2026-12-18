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

export const FEISHU_PACKAGE_ID = 'maka.channel.feishu' as const;
export const FEISHU_CHANNEL_KIND = 'feishu' as const;
export const FEISHU_DEFAULT_BASE_URL = 'https://open.feishu.cn' as const;
export const LARK_DEFAULT_BASE_URL = 'https://open.larksuite.com' as const;
export const FEISHU_CONTROL_CONTRACT_NAME = 'maka.channel.feishu.Control' as const;

export type FeishuDomain = 'feishu' | 'lark' | 'custom';
export type FeishuChatScope = 'p2p' | 'p2p_and_group_mentions';

export interface TestConnectionInput {
  accountId?: string | null;
  generation?: number | null;
  appId?: string | null;
  appSecret?: string | null;
  domain?: FeishuDomain | null;
  baseUrl?: string | null;
}

export interface TestConnectionOutput {
  ok: boolean;
  botName?: string;
  botOpenId?: string;
  baseUrl?: string;
  errorCode?: string;
  message?: string;
}

export interface ReconcileNowOutput {
  activeAccounts: number;
}

export interface FeishuAccountProfile {
  accountId: string;
  botName?: string;
  botOpenId?: string;
}

export interface AccountProfilesOutput {
  profiles: FeishuAccountProfile[];
}

const emptyInputSchema = {
  type: 'object',
  properties: {},
  required: [],
  additionalProperties: false,
};

export const FEISHU_CONTROL_CONTRACT: Contract = {
  name: FEISHU_CONTROL_CONTRACT_NAME,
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
            appId: { type: ['string', 'null'] },
            appSecret: { type: ['string', 'null'] },
            domain: {
              type: ['string', 'null'],
              enum: ['feishu', 'lark', 'custom', null],
            },
            baseUrl: { type: ['string', 'null'] },
          },
          required: [],
          additionalProperties: false,
        },
        output: {
          type: 'object',
          properties: {
            ok: { type: 'boolean' },
            botName: { type: 'string' },
            botOpenId: { type: 'string' },
            baseUrl: { type: 'string' },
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
      accountProfiles: {
        mode: 'query',
        input: emptyInputSchema,
        output: {
          type: 'object',
          properties: {
            profiles: {
              type: 'array',
              items: {
                type: 'object',
                properties: {
                  accountId: { type: 'string' },
                  botName: { type: 'string' },
                  botOpenId: { type: 'string' },
                },
                required: ['accountId'],
                additionalProperties: false,
              },
            },
          },
          required: ['profiles'],
          additionalProperties: false,
        },
        resources: {},
      },
    },
  },
};
